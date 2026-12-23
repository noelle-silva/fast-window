import { spawn, spawnSync } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'
import {
  attachPageTarget,
  canonicalPath,
  evaluate,
  fetchJson,
  listPageTargets,
  reserveLoopbackPort,
  reserveLoopbackPorts,
  terminateProcessTree,
  waitForCondition,
  waitForPortClosed,
} from '../common/localinst/index.mjs'
import { MARKER_FILE } from '../eucli-testdata/lib/catalog.mjs'
import { resolveBinaryPaths, resolveCargoTargetDir } from '../general-verification-tools/lib/host-binary.mjs'
import { DEFAULT_SCHEMA_SUBDIR, withSchemaGuard } from './schema-guard.mjs'

const APP_NAME = 'fast-window'
const HOST_EXE_NAME = 'fast-window.exe'
const SEARCH_INPUT_ARIA_LABEL = '搜索应用或插件'

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url))
export const REPO_ROOT = path.resolve(SCRIPT_DIR, '..', '..')
const IS_WINDOWS = process.platform === 'win32'

const TESTDATA_CLI_REL = path.join('.dev-tools', 'eucli-testdata', 'cli.mjs')
const FRONTEND_DIST_INDEX = path.join('dist', 'index.html')

const HOST_ENV_BLOCKLIST = new Set([
  'WEBVIEW2_USER_DATA_FOLDER',
  'FAST_WINDOW_INSTANCE',
  'FAST_WINDOW_DATA_DIR',
  'FAST_WINDOW_DEV_CONSOLE_PORT',
  'FAST_WINDOW_CONTROL_PORT',
  'FAST_WINDOW_CDP_PORT',
  'FAST_WINDOW_DEV_CONSOLE_CDP_PORT',
  'FAST_WINDOW_HOST_PROFILE',
])

const PROBE_MAIN_WINDOW_EXPR = `(() => ({
  readyState: document.readyState,
  title: document.title,
  tauriInternals: typeof window.__TAURI_INTERNALS__,
  hasSearchInput: Boolean(document.querySelector('input[aria-label=${JSON.stringify(SEARCH_INPUT_ARIA_LABEL)}]')),
}))()`

function logStderr(message) {
  process.stderr.write(`[dev-preview] ${message}\n`)
}

function errorText(error) {
  return error instanceof Error ? error.message : String(error)
}

function isFile(candidate) {
  try {
    return fs.statSync(candidate).isFile()
  } catch {
    return false
  }
}

export function detectGitBranch(repoRoot = REPO_ROOT) {
  const branchResult = spawnSync('git', ['branch', '--show-current'], {
    cwd: repoRoot,
    encoding: 'utf8',
    windowsHide: true,
  })
  const branch = String(branchResult.stdout || '').trim()
  if (branchResult.status === 0 && branch) return branch

  const headResult = spawnSync('git', ['rev-parse', '--short', 'HEAD'], {
    cwd: repoRoot,
    encoding: 'utf8',
    windowsHide: true,
  })
  const sha = String(headResult.stdout || '').trim()
  return headResult.status === 0 && sha ? sha : 'unknown'
}

export function generateInstanceId() {
  return `dev-${process.pid}-${Date.now().toString(36)}-${crypto.randomBytes(3).toString('hex')}`
}

export function buildCleanLaunchEnv(baseEnv = process.env) {
  const env = {}
  for (const [key, value] of Object.entries(baseEnv)) {
    if (HOST_ENV_BLOCKLIST.has(key.toUpperCase())) continue
    env[key] = value
  }
  env.FAST_WINDOW_HOST_PROFILE = 'dev'
  return env
}

function spawnBuildStep(label, command, args, { cwd, env, signalState }) {
  return new Promise((resolve, reject) => {
    if (signalState.aborted) {
      reject(new Error('构建前收到中断信号'))
      return
    }
    logStderr(`执行 ${label}（日志全部输出至 stderr）`)
    const child = spawn(command, args, {
      cwd,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    })

    signalState.activeBuildPid = child.pid ?? null

    child.stdout?.on('data', (chunk) => {
      process.stderr.write(chunk)
    })
    child.stderr?.on('data', (chunk) => {
      process.stderr.write(chunk)
    })

    child.once('error', (error) => {
      signalState.activeBuildPid = null
      reject(new Error(`无法启动 ${label}：${errorText(error)}`))
    })
    child.once('exit', (code, signal) => {
      signalState.activeBuildPid = null
      if (signalState.aborted) {
        reject(new Error('构建过程被中断信号终止'))
        return
      }
      if (code !== 0) {
        reject(
          new Error(
            `${label} 失败（exit=${code ?? 'null'}${signal ? ` signal=${signal}` : ''}）`,
          ),
        )
        return
      }
      resolve()
    })
  })
}

async function runDevBuild(repoRoot, signalState) {
  const pnpmSpec = IS_WINDOWS
    ? { command: process.env.ComSpec || 'cmd.exe', args: ['/d', '/s', '/c', 'pnpm run build'] }
    : { command: 'pnpm', args: ['run', 'build'] }

  await spawnBuildStep('pnpm run build', pnpmSpec.command, pnpmSpec.args, {
    cwd: repoRoot,
    env: process.env,
    signalState,
  })
  const distIndex = path.join(repoRoot, FRONTEND_DIST_INDEX)
  if (!isFile(distIndex)) {
    throw new Error(`pnpm run build 完成，但缺少前端产物：${distIndex}`)
  }

  const schemaDir = path.join(repoRoot, DEFAULT_SCHEMA_SUBDIR)
  const targetDir = resolveCargoTargetDir(repoRoot, 'src-tauri')
  await withSchemaGuard(
    schemaDir,
    () =>
      spawnBuildStep(
        'cargo build --manifest-path src-tauri/Cargo.toml',
        'cargo',
        ['build', '--manifest-path', path.join('src-tauri', 'Cargo.toml')],
        {
          cwd: repoRoot,
          env: { ...process.env, CARGO_TARGET_DIR: targetDir },
          signalState,
        },
      ),
    { log: logStderr },
  )
}

async function resolveHostExecutable(options, repoRoot, signalState) {
  if (options.exe) {
    if (!isFile(options.exe)) {
      throw new Error(`--exe 指向的宿主可执行文件不存在：${options.exe}`)
    }
    return options.exe
  }

  const { fastWindowExe } = resolveBinaryPaths(repoRoot)
  if (options.noBuild) {
    if (!isFile(fastWindowExe)) {
      throw new Error(
        `已指定 --no-build，但宿主二进制不存在：${fastWindowExe}；请移除 --no-build 自动构建或传入 --exe`,
      )
    }
    return fastWindowExe
  }

  await runDevBuild(repoRoot, signalState)
  if (!isFile(fastWindowExe)) {
    throw new Error(`宿主构建完成，但未找到目标二进制：${fastWindowExe}`)
  }
  return fastWindowExe
}

function seedInstanceDataDir(instRoot, options, repoRoot) {
  if (options.preset === 'none') {
    fs.mkdirSync(instRoot, { recursive: true })
    logStderr(`预设为 none，已准备空实例目录：${instRoot}`)
    return
  }

  const cliPath = path.join(repoRoot, TESTDATA_CLI_REL)
  const hasMarker = isFile(path.join(instRoot, MARKER_FILE))
  const args = [cliPath, 'generate', '--out', instRoot, '--preset', options.preset, '--json']
  if (hasMarker) args.push('--reset')

  const result = spawnSync(process.execPath, args, {
    cwd: repoRoot,
    encoding: 'utf8',
    windowsHide: true,
  })
  if (result.error) {
    throw new Error(`无法启动 eucli-testdata：${errorText(result.error)}`)
  }
  if (result.status !== 0) {
    const detail = String(result.stderr || result.stdout || '').trim()
    throw new Error(`eucli-testdata 生成失败（exit=${result.status}）：${detail}`)
  }
  logStderr(
    `已向 ${instRoot} 注入预设 ${options.preset}${hasMarker ? '（--reset）' : ''}`,
  )
}

async function allocateHostPorts(options) {
  if (options.cdpPort === 0 && options.controlPort === 0) {
    const [cdpPort, controlPort] = await reserveLoopbackPorts(2)
    return { cdpPort, controlPort }
  }
  if (options.cdpPort !== 0 && options.controlPort !== 0) {
    return { cdpPort: options.cdpPort, controlPort: options.controlPort }
  }

  const fixedPort = options.cdpPort !== 0 ? options.cdpPort : options.controlPort
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const allocated = await reserveLoopbackPort()
    if (allocated !== fixedPort) {
      return options.cdpPort === 0
        ? { cdpPort: allocated, controlPort: options.controlPort }
        : { cdpPort: options.cdpPort, controlPort: allocated }
    }
  }
  throw new Error('无法分配不冲突的本地回环端口')
}

function spawnHostApp(targetExe, args, { cwd, env, logFile, headless }) {
  fs.mkdirSync(path.dirname(logFile), { recursive: true })
  const logStream = fs.createWriteStream(logFile, { flags: 'a' })

  const child = spawn(targetExe, args, {
    cwd,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: Boolean(headless),
  })

  let outputTail = ''
  let exitInfo = null
  const appendTail = (chunk) => {
    const next = outputTail + chunk
    outputTail = next.length > 64 * 1024 ? next.slice(next.length - 64 * 1024) : next
  }

  child.stdout?.setEncoding('utf8')
  child.stdout?.on('data', (chunk) => {
    appendTail(chunk)
    logStream.write(chunk)
  })
  child.stderr?.setEncoding('utf8')
  child.stderr?.on('data', (chunk) => {
    appendTail(chunk)
    logStream.write(chunk)
  })

  const exitPromise = new Promise((resolve) => {
    child.once('error', (error) => {
      exitInfo = { code: null, signal: null, error }
      logStream.end()
      resolve(exitInfo)
    })
    child.once('exit', (code, signal) => {
      exitInfo = { code, signal, error: null }
      logStream.end()
      resolve(exitInfo)
    })
  })

  return {
    child,
    pid: child.pid,
    exited: () => exitInfo !== null,
    exitInfo: () => exitInfo,
    outputTail: () => outputTail.trim(),
    exitPromise,
    async stop({ timeoutMs = 10_000 } = {}) {
      if (exitInfo !== null) return exitInfo
      if (child.pid) {
        if (IS_WINDOWS) {
          terminateProcessTree(child.pid)
        } else {
          try {
            child.kill('SIGTERM')
          } catch {
            // Process may have already exited.
          }
          const graceful = await Promise.race([
            exitPromise,
            delay(Math.min(2_000, timeoutMs)).then(() => null),
          ])
          if (graceful !== null) return graceful
          terminateProcessTree(child.pid)
        }
      }
      return await Promise.race([
        exitPromise,
        delay(timeoutMs).then(() => exitInfo ?? { code: null, signal: 'TIMEOUT', error: null }),
      ])
    },
  }
}

function writeFileAtomically(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true })
  const tmpPath = `${filePath}.tmp.${process.pid}.${Date.now().toString(36)}`
  fs.writeFileSync(tmpPath, content, 'utf8')
  fs.renameSync(tmpPath, filePath)
}

async function waitForHostReady(hostProc, { controlPort, cdpPort, signalState }) {
  const controlBaseUrl = `http://127.0.0.1:${controlPort}`
  const cdpBaseUrl = `http://127.0.0.1:${cdpPort}`

  const checkEarlyAbort = () => {
    if (signalState.aborted) {
      return { fatalError: '启动等待期间收到中断信号' }
    }
    if (hostProc.exited()) {
      const info = hostProc.exitInfo()
      const tail = hostProc.outputTail()
      return {
        fatalError: `宿主进程在就绪前退出（code=${info?.code ?? 'null'} signal=${info?.signal ?? 'null'}）${tail ? `\n${tail}` : ''}`,
      }
    }
    return null
  }

  const healthResult = await waitForCondition(
    '宿主控制服务 /health',
    async () => {
      const abort = checkEarlyAbort()
      if (abort) return abort
      try {
        const body = await fetchJson(`${controlBaseUrl}/health`, { timeoutMs: 3_000 })
        if (body?.ok === true && Number(body?.port) === controlPort) {
          return { health: body }
        }
        return null
      } catch {
        return null
      }
    },
    { timeoutMs: 45_000, intervalMs: 200 },
  )
  if (healthResult.fatalError) throw new Error(healthResult.fatalError)

  const cdpVersionResult = await waitForCondition(
    'WebView2 CDP /json/version',
    async () => {
      const abort = checkEarlyAbort()
      if (abort) return abort
      try {
        const payload = await fetchJson(`${cdpBaseUrl}/json/version`, { timeoutMs: 3_000 })
        return { payload }
      } catch {
        return null
      }
    },
    { timeoutMs: 60_000, intervalMs: 250 },
  )
  if (cdpVersionResult.fatalError) throw new Error(cdpVersionResult.fatalError)

  const mainPageResult = await waitForCondition(
    'Fast Window 主界面 WebView2 CDP 就绪',
    async () => {
      const abort = checkEarlyAbort()
      if (abort) return abort
      let targets = []
      try {
        targets = await listPageTargets(cdpPort, { timeoutMs: 3_000 })
      } catch {
        return null
      }
      for (const target of targets) {
        let connection = null
        try {
          connection = await attachPageTarget(target)
          const probe = await evaluate(connection, PROBE_MAIN_WINDOW_EXPR)
          if (
            probe &&
            probe.readyState === 'complete' &&
            probe.tauriInternals === 'object' &&
            probe.title === 'Fast Window' &&
            probe.hasSearchInput
          ) {
            return { target, probe }
          }
        } catch {
          // Non-ready or transient target; keep probing.
        } finally {
          connection?.close()
        }
      }
      return null
    },
    { timeoutMs: 60_000, intervalMs: 250 },
  )
  if (mainPageResult.fatalError) throw new Error(mainPageResult.fatalError)

  return { health: healthResult.health, target: mainPageResult.target }
}

async function revealInteractiveMainWindow(controlBaseUrl, health, instance) {
  if (health?.authRequired) {
    logStderr(`控制服务启用了鉴权，未自动弹出窗口；请通过系统托盘「Fast Window (${instance})」打开主窗口`)
    return
  }
  const response = await fetch(`${controlBaseUrl}/v1/host/window`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ action: 'show' }),
    cache: 'no-store',
    signal: AbortSignal.timeout(5_000),
  })
  if (!response.ok) {
    throw new Error(`显示主窗口失败（HTTP ${response.status}）`)
  }
}

function createShutdownMonitor({ hostProc, stopOnStdinEof, signalState }) {
  let resolved = false
  let resolveShutdown
  const promise = new Promise((resolve) => {
    resolveShutdown = (reason) => {
      if (resolved) return
      resolved = true
      resolve(reason)
    }
  })

  const disposers = []

  const onSignal = (sigName) => {
    signalState.aborted = true
    if (signalState.activeBuildPid) {
      terminateProcessTree(signalState.activeBuildPid)
    }
    resolveShutdown(`signal:${sigName}`)
  }

  for (const sigName of ['SIGINT', 'SIGTERM']) {
    const handler = () => onSignal(sigName)
    process.on(sigName, handler)
    disposers.push(() => process.off(sigName, handler))
  }

  if (hostProc) {
    hostProc.exitPromise.then((info) => {
      resolveShutdown(`host-exit:${info?.code ?? 'null'}`)
    })
  }

  if (stopOnStdinEof) {
    let buffer = ''
    const onData = (chunk) => {
      buffer += String(chunk)
      const lines = buffer.split(/\r?\n/u)
      buffer = lines.pop() ?? ''
      for (const line of lines) {
        if (line.trim() === 'stop') {
          resolveShutdown('stdin:stop')
          return
        }
      }
    }
    const onEnd = () => {
      if (buffer.trim() === 'stop') {
        resolveShutdown('stdin:stop')
        return
      }
      resolveShutdown('stdin:eof')
    }
    const onError = () => {
      resolveShutdown('stdin:error')
    }

    if (process.stdin.readableEnded || process.stdin.destroyed) {
      resolveShutdown('stdin:eof')
    } else {
      process.stdin.setEncoding('utf8')
      process.stdin.on('data', onData)
      process.stdin.on('end', onEnd)
      process.stdin.on('close', onEnd)
      process.stdin.on('error', onError)
      process.stdin.resume()

      disposers.push(() => {
        process.stdin.off('data', onData)
        process.stdin.off('end', onEnd)
        process.stdin.off('close', onEnd)
        process.stdin.off('error', onError)
        process.stdin.pause()
      })
    }
  }

  return {
    promise,
    dispose() {
      for (const dispose of disposers) dispose()
      disposers.length = 0
    },
  }
}

export async function runDevPreview(options, { repoRoot = REPO_ROOT } = {}) {
  if (!IS_WINDOWS) {
    throw new Error('fast-window dev-preview 目前仅支持 Windows 平台')
  }

  const signalState = { aborted: false, activeBuildPid: null }
  const earlySignals = []
  for (const sigName of ['SIGINT', 'SIGTERM']) {
    const handler = () => {
      signalState.aborted = true
      if (signalState.activeBuildPid) {
        terminateProcessTree(signalState.activeBuildPid)
      }
    }
    process.on(sigName, handler)
    earlySignals.push(() => process.off(sigName, handler))
  }

  const instance = options.instance || generateInstanceId()
  const runTempRoot = canonicalPath(
    path.join(canonicalPath(os.tmpdir()), `fast-window-dev-preview-${instance}`),
  )
  const hostAppDir = path.join(runTempRoot, 'host-app')
  const ownsInstRoot = !options.dataDir
  const instRoot = ownsInstRoot ? path.join(runTempRoot, 'inst') : canonicalPath(options.dataDir)

  let hostProc = null
  let cdpPort = 0
  let controlPort = 0
  let monitor = null

  try {
    const sourceExe = await resolveHostExecutable(options, repoRoot, signalState)
    if (signalState.aborted) {
      throw new Error('启动流程已取消')
    }

    fs.mkdirSync(hostAppDir, { recursive: true })
    const targetExe = path.join(hostAppDir, HOST_EXE_NAME)
    fs.copyFileSync(sourceExe, targetExe)
    logStderr(`已复制宿主二进制到隔离目录：${targetExe}`)

    seedInstanceDataDir(instRoot, options, repoRoot)

    const allocated = await allocateHostPorts(options)
    cdpPort = allocated.cdpPort
    controlPort = allocated.controlPort

    const launchArgs = [
      '--instance',
      instance,
      '--data-dir',
      instRoot,
      '--dev-console-port',
      String(controlPort),
      '--cdp-port',
      String(cdpPort),
    ]

    hostProc = spawnHostApp(targetExe, launchArgs, {
      cwd: hostAppDir,
      env: buildCleanLaunchEnv(process.env),
      logFile: path.join(runTempRoot, 'host.log'),
      headless: options.headless,
    })
    logStderr(
      `已启动 ${HOST_EXE_NAME}（pid=${hostProc.pid} instance=${instance} controlPort=${controlPort} cdpPort=${cdpPort} headless=${options.headless}）`,
    )

    const { health } = await waitForHostReady(hostProc, {
      controlPort,
      cdpPort,
      signalState,
    })

    const controlUrl = `http://127.0.0.1:${controlPort}`
    const cdpUrl = `http://127.0.0.1:${cdpPort}`

    if (!options.headless) {
      await revealInteractiveMainWindow(controlUrl, health, instance)
    }

    const readyInfo = {
      app: APP_NAME,
      branch: detectGitBranch(repoRoot),
      instance,
      pid: hostProc.pid,
      dataDir: instRoot,
      controlUrl,
      controlPort,
      cdpUrl,
      cdpPort,
      preset: options.preset,
      headless: options.headless,
    }

    if (options.readyFile) {
      writeFileAtomically(options.readyFile, `${JSON.stringify(readyInfo, null, 2)}\n`)
    }

    for (const off of earlySignals) off()
    earlySignals.length = 0

    monitor = createShutdownMonitor({
      hostProc,
      stopOnStdinEof: options.stopOnStdinEof,
      signalState,
    })

    process.stdout.write(`${JSON.stringify(readyInfo)}\n`)

    const reason = await monitor.promise
    logStderr(`收到退出触发（${reason}），开始清理实例`)
    return 0
  } finally {
    for (const off of earlySignals) off()
    monitor?.dispose()

    if (hostProc) {
      await hostProc.stop()
    }

    if (hostProc) {
      for (const [label, port] of [
        ['CDP', cdpPort],
        ['控制服务', controlPort],
      ]) {
        if (port > 0) {
          const closed = await waitForPortClosed(port, { timeoutMs: 15_000 })
          if (!closed) {
            logStderr(`警告：关闭后 ${label} 端口仍未释放：${port}`)
          }
        }
      }
    }

    if (fs.existsSync(runTempRoot)) {
      if (ownsInstRoot && options.keepData) {
        fs.rmSync(hostAppDir, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
        logStderr(`已保留临时实例目录（--keep-data）：${instRoot}`)
      } else {
        fs.rmSync(runTempRoot, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
      }
    }
  }
}
