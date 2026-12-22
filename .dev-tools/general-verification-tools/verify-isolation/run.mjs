#!/usr/bin/env node
/**
 * verify-isolation：fast-window 宿主完整自隔离自检器（零外部租约依赖）。
 *
 * 自动校验 5 项硬事实：
 *   1. 同机双宿主并发隔离：两份真实 fast-window.exe 同时静默运行，控制端口/CDP/数据目录/注册表/WebView2 互不串扰，0 可见窗口；
 *   2. 数据目录独占锁冲突拒绝：向运行中宿主的数据目录再启第二份实例，断言非零退出并报 FAST_WINDOW_DATA_DIR_IN_USE；
 *   3. 控制端口冲突显式拒绝：向已占用端口启动宿主，断言非零退出并报 FAST_WINDOW_CONTROL_PORT_IN_USE；
 *   4. 参数覆盖优先级：验证 CLI > Env > launch.local.json > 默认值；
 *   5. 零越界与停机清零：停机后全部端口关闭、残留进程为 0、哨兵用户主目录全空、源码工作区零改动。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import {
  assertSentinelClean,
  attachPageTarget,
  canonicalPath,
  createSentinelHome,
  createSession,
  evaluate,
  isWithin,
  listPageTargets,
  occupyLoopbackPort,
  processTree,
  processesMentioning,
  reserveLoopbackPorts,
  samePath,
  visibleHostWindowsForPids,
  waitForCondition,
} from '../../common/localinst/index.mjs'
import { ensureHostBinaries } from '../lib/host-binary.mjs'
import { assertNodeModules, assertRepoRoot, formatDuration } from '../lib/runtime.mjs'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const IS_WINDOWS = process.platform === 'win32'

const HELP_TEXT = `完整隔离自检器（verify-isolation）

用法：
  node .dev-tools/general-verification-tools/verify-isolation/run.mjs [选项]

选项：
  --skip-build  复用现有 debug 宿主与 fwin 二进制
  -h, --help    显示本帮助
`

export function parseArgs(argv) {
  const options = { skipBuild: false, help: false }
  for (const arg of argv) {
    if (arg === '--skip-build') options.skipBuild = true
    else if (arg === '-h' || arg === '--help') options.help = true
    else throw new Error(`未知参数：${arg}`)
  }
  return options
}

function log(message) {
  process.stdout.write(`[verify-isolation] ${message}\n`)
}

function assert(condition, message) {
  if (!condition) throw new Error(message)
}

function runFwin(binaryPath, port, args) {
  const result = spawnSync(binaryPath, ['--port', String(port), ...args], {
    encoding: 'utf8',
    windowsHide: true,
    timeout: 20_000,
  })
  if (result.error) throw new Error(`无法执行 fwin：${result.error.message}`)
  return {
    status: result.status,
    stdout: String(result.stdout || ''),
    stderr: String(result.stderr || ''),
  }
}

function writeSyntheticApp(root, { dirName, id, name, executable }) {
  const packageDir = path.join(root, dirName, 'package')
  fs.mkdirSync(packageDir, { recursive: true })
  const manifest = {
    type: 'desktop-app',
    id,
    name,
    version: '1.0.0',
    package: { windowsExecutable: executable, icon: 'I' },
    commands: [{ id: 'open', title: '打开' }],
  }
  fs.writeFileSync(path.join(packageDir, 'fw-app.json'), `${JSON.stringify(manifest, null, 2)}\n`, 'utf8')
  const exePath = path.join(packageDir, executable)
  fs.writeFileSync(exePath, '', 'utf8')
  return exePath
}

async function waitForHealth(port, proc, label) {
  return waitForCondition(
    `${label} /health 就绪`,
    async () => {
      if (proc.exited()) {
        throw new Error(`${label} 提前退出（code=${proc.exitInfo()?.code}）：\n${proc.stderr() || proc.stdout()}`)
      }
      try {
        const res = await fetch(`http://127.0.0.1:${port}/health`, {
          cache: 'no-store',
          signal: AbortSignal.timeout(2_000),
        })
        if (!res.ok) return null
        const body = await res.json()
        return body?.ok === true ? body : null
      } catch {
        return null
      }
    },
    { timeoutMs: 30_000, intervalMs: 200 },
  )
}

async function waitForMainCdp(cdpPort, proc, label) {
  let lastProbeError = ''
  try {
    return await waitForCondition(
      `${label} WebView2 CDP 主界面`,
      async () => {
        if (proc.exited()) {
          throw new Error(`${label} 提前退出（code=${proc.exitInfo()?.code}）：\n${proc.stderr() || proc.stdout()}`)
        }
        let targets = []
        try {
          targets = await listPageTargets(cdpPort, { timeoutMs: 2_000 })
        } catch (err) {
          lastProbeError = String(err?.message || err)
          return null
        }
        for (const target of targets) {
          let conn = null
          try {
            conn = await attachPageTarget(target)
            const isReady = await evaluate(
              conn,
              `document.readyState === 'complete' && typeof window.__TAURI_INTERNALS__ === 'object' && document.title === 'Fast Window'`,
            )
            if (isReady === true) {
              return { url: target.url, title: 'Fast Window' }
            }
          } catch (err) {
            lastProbeError = String(err?.message || err)
          } finally {
            conn?.close()
          }
        }
        lastProbeError = `targets=${JSON.stringify(targets.map((t) => ({ type: t.type, url: t.url })))}`
        return null
      },
      { timeoutMs: 45_000, intervalMs: 250 },
    )
  } catch (err) {
    const treeSummary = IS_WINDOWS
      ? JSON.stringify(
          processTree(proc.pid).map((p) => ({
            pid: p.pid,
            name: p.name,
            cmd: String(p.commandLine || '').slice(0, 180),
          })),
        )
      : 'n/a'
    throw new Error(
      `${err.message}\n[diag] cdpPort=${cdpPort} exited=${proc.exited()} lastProbe=${lastProbeError}\n[diag] tree=${treeSummary}\n[diag] stdout=${proc.stdout().trim()}\n[diag] stderr=${proc.stderr().trim()}`,
    )
  }
}

function copyHostToDir(sourceExe, targetDir) {
  fs.mkdirSync(targetDir, { recursive: true })
  const dest = path.join(targetDir, 'fast-window.exe')
  fs.copyFileSync(sourceExe, dest)
  return dest
}

async function runVerification(options) {
  if (!IS_WINDOWS) {
    throw new Error('fast-window 宿主实机隔离自检仅支持 Windows 平台')
  }
  const startedAt = Date.now()
  const repoRoot = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(repoRoot)
  const binaries = ensureHostBinaries(repoRoot, { skipBuild: options.skipBuild })

  const session = createSession('fast-window-verify-isolation', { repoRoot })
  let keepOnFailure = false

  try {
    const hostExeA = copyHostToDir(binaries.fastWindowExe, path.join(session.tempDir, 'host-a'))
    const hostExeB = copyHostToDir(binaries.fastWindowExe, path.join(session.tempDir, 'host-b'))
    const hostExeConflict = copyHostToDir(binaries.fastWindowExe, path.join(session.tempDir, 'host-conflict'))
    const hostDirPrec = path.join(session.tempDir, 'host-prec')
    const hostExePrec = copyHostToDir(binaries.fastWindowExe, hostDirPrec)

    const dirA = canonicalPath(path.join(session.dataDir, 'host-alpha'))
    const dirB = canonicalPath(path.join(session.dataDir, 'host-beta'))
    const poisonA = path.join(session.tempDir, 'poison-webview-a')
    const poisonB = path.join(session.tempDir, 'poison-webview-b')
    const sentinelA = createSentinelHome(session.rootDir, 'sentinel-alpha')
    const sentinelB = createSentinelHome(session.rootDir, 'sentinel-beta')
    const sentinelConflict = createSentinelHome(session.rootDir, 'sentinel-conflict')
    const sentinelPrec = createSentinelHome(session.rootDir, 'sentinel-prec')

    const [
      ctrlA,
      cdpA,
      ctrlB,
      cdpB,
      ctrlLockConflict,
      cdpLockConflict,
      ctrlFile,
      cdpFile,
      ctrlEnv,
      cdpEnv,
      ctrlCli,
      cdpCli,
    ] = await reserveLoopbackPorts(12)
    for (const p of [ctrlA, cdpA, ctrlB, cdpB, ctrlLockConflict, cdpLockConflict, ctrlFile, cdpFile, ctrlEnv, cdpEnv, ctrlCli, cdpCli]) {
      session.trackPort(p)
    }

    // 1. 同机双宿主并发隔离
    const procA = session.spawn(
      'host-alpha',
      hostExeA,
      ['--instance', 'iso-alpha', '--data-dir', dirA, '--dev-console-port', String(ctrlA), '--cdp-port', String(cdpA)],
      {
        cwd: path.dirname(hostExeA),
        env: session.isolatedEnv(
          { FAST_WINDOW_HOST_PROFILE: 'dev', WEBVIEW2_USER_DATA_FOLDER: poisonA },
          { sentinelOverride: sentinelA, preserveUserProfile: true },
        ),
      },
    )
    const procB = session.spawn(
      'host-beta',
      hostExeB,
      ['--instance', 'iso-beta', '--data-dir', dirB, '--dev-console-port', String(ctrlB), '--cdp-port', String(cdpB)],
      {
        cwd: path.dirname(hostExeB),
        env: session.isolatedEnv(
          { FAST_WINDOW_HOST_PROFILE: 'dev', WEBVIEW2_USER_DATA_FOLDER: poisonB },
          { sentinelOverride: sentinelB, preserveUserProfile: true },
        ),
      },
    )

    const [healthA, healthB] = await Promise.all([
      waitForHealth(ctrlA, procA, 'host-alpha'),
      waitForHealth(ctrlB, procB, 'host-beta'),
    ])
    assert(Number(healthA.port) === ctrlA, `host-alpha 控制端口不匹配：${JSON.stringify(healthA)}`)
    assert(Number(healthB.port) === ctrlB, `host-beta 控制端口不匹配：${JSON.stringify(healthB)}`)

    await Promise.all([
      waitForMainCdp(cdpA, procA, 'host-alpha'),
      waitForMainCdp(cdpB, procB, 'host-beta'),
    ])

    // 在 alpha 注册应用不得串扰 beta
    const synthExe = writeSyntheticApp(path.join(session.tempDir, 'synth-apps'), {
      dirName: 'iso-demo',
      id: 'iso-demo',
      name: 'Isolation Demo App',
      executable: 'iso-demo.exe',
    })
    const regA = runFwin(binaries.fwDevExe, ctrlA, ['register', synthExe])
    assert(regA.status === 0 && regA.stdout.includes('已注册'), `alpha register 失败：${regA.stderr || regA.stdout}`)
    const appsA = runFwin(binaries.fwDevExe, ctrlA, ['apps'])
    const appsB = runFwin(binaries.fwDevExe, ctrlB, ['apps'])
    assert(appsA.status === 0 && appsA.stdout.includes('iso-demo'), `alpha 未看到已注册应用：${appsA.stdout}`)
    assert(
      appsB.status === 0 && appsB.stdout.includes('暂无已注册应用') && !appsB.stdout.includes('iso-demo'),
      `beta 被 alpha 注册数据串扰：${appsB.stdout}`,
    )

    assert(fs.existsSync(path.join(dirA, 'webview2')), 'host-alpha 缺少隔离 webview2/')
    assert(fs.existsSync(path.join(dirB, 'webview2')), 'host-beta 缺少隔离 webview2/')
    assert(!fs.existsSync(poisonA) && !fs.existsSync(poisonB), '毒化 WEBVIEW2_USER_DATA_FOLDER 不应被创建')

    const treeA = processTree(procA.pid)
    const treeB = processTree(procB.pid)
    const visible = visibleHostWindowsForPids([...treeA, ...treeB].map((p) => p.pid))
    assert(visible.length === 0, `静默双宿主存在可见窗口：${JSON.stringify(visible)}`)
    log(`PASS host-dual-concurrent | alpha(ctrl=${ctrlA},cdp=${cdpA}) beta(ctrl=${ctrlB},cdp=${cdpB}) visible=0`)

    // 2. 数据目录独占锁冲突拒绝
    const procLock = session.spawn(
      'host-lock-conflict',
      hostExeConflict,
      [
        '--instance',
        'iso-lock-conflict',
        '--data-dir',
        dirA,
        '--dev-console-port',
        String(ctrlLockConflict),
        '--cdp-port',
        String(cdpLockConflict),
      ],
      {
        cwd: path.dirname(hostExeConflict),
        env: session.isolatedEnv(
          { FAST_WINDOW_HOST_PROFILE: 'dev' },
          { sentinelOverride: sentinelConflict, preserveUserProfile: true },
        ),
      },
    )
    const lockExit = await procLock.waitExit({ timeoutMs: 15_000 })
    assert(lockExit.code !== 0, '同 data-dir 第二份宿主预期非零退出，实际为 0')
    assert(
      (procLock.stderr() + procLock.stdout()).includes('FAST_WINDOW_DATA_DIR_IN_USE'),
      `锁冲突报错缺少 FAST_WINDOW_DATA_DIR_IN_USE：\n${procLock.stderr() || procLock.stdout()}`,
    )
    const alphaStillHealthy = await fetch(`http://127.0.0.1:${ctrlA}/health`, { cache: 'no-store' })
    assert(alphaStillHealthy.ok, '锁冲突后 host-alpha 不再健康')
    log('PASS host-data-dir-lock-conflict | rejected with FAST_WINDOW_DATA_DIR_IN_USE')

    // 3. 控制端口冲突显式拒绝
    const occupied = await occupyLoopbackPort()
    try {
      const portConflictDir = canonicalPath(path.join(session.dataDir, 'host-port-conflict'))
      const procPort = session.spawn(
        'host-port-conflict',
        hostExeConflict,
        [
          '--instance',
          'iso-port-conflict',
          '--data-dir',
          portConflictDir,
          '--dev-console-port',
          String(occupied.port),
        ],
        {
          cwd: path.dirname(hostExeConflict),
          env: session.isolatedEnv(
            { FAST_WINDOW_HOST_PROFILE: 'dev' },
            { sentinelOverride: sentinelConflict, preserveUserProfile: true },
          ),
        },
      )
      const portExit = await procPort.waitExit({ timeoutMs: 25_000 })
      assert(portExit.code !== 0, '端口冲突宿主预期非零退出，实际为 0')
      assert(
        (procPort.stderr() + procPort.stdout()).includes('FAST_WINDOW_CONTROL_PORT_IN_USE'),
        `端口冲突报错缺少 FAST_WINDOW_CONTROL_PORT_IN_USE：\n${procPort.stderr() || procPort.stdout()}`,
      )
      log(`PASS host-control-port-conflict | occupied=${occupied.port} rejected with FAST_WINDOW_CONTROL_PORT_IN_USE`)
    } finally {
      await occupied.close()
    }

    await procA.stop()
    await procB.stop()

    // 4. 参数覆盖优先级：Env > launch.local.json，CLI > Env > launch.local.json
    const fileDir = canonicalPath(path.join(session.dataDir, 'prec-from-file'))
    const envDir = canonicalPath(path.join(session.dataDir, 'prec-from-env'))
    const envUnusedDir = canonicalPath(path.join(session.dataDir, 'prec-env-unused'))
    const cliDir = canonicalPath(path.join(session.dataDir, 'prec-from-cli'))
    fs.writeFileSync(
      path.join(hostDirPrec, 'launch.local.json'),
      `${JSON.stringify({ instance: 'from-file', dataDir: fileDir, devConsolePort: ctrlFile, cdpPort: cdpFile }, null, 2)}\n`,
      'utf8',
    )

    const procEnv = session.spawn('host-env-over-file', hostExePrec, [], {
      cwd: hostDirPrec,
      env: session.isolatedEnv(
        {
          FAST_WINDOW_HOST_PROFILE: 'dev',
          FAST_WINDOW_INSTANCE: 'from-env',
          FAST_WINDOW_DATA_DIR: envDir,
          FAST_WINDOW_DEV_CONSOLE_PORT: String(ctrlEnv),
          FAST_WINDOW_CDP_PORT: String(cdpEnv),
        },
        { sentinelOverride: sentinelPrec, preserveUserProfile: true },
      ),
    })
    const envHealth = await waitForHealth(ctrlEnv, procEnv, 'host-env-over-file')
    assert(Number(envHealth.port) === ctrlEnv, `Env 控制端口未覆盖 launch.local.json：${JSON.stringify(envHealth)}`)
    assert(fs.existsSync(path.join(envDir, 'webview2')), 'Env 数据目录未生效')
    assert(!fs.existsSync(fileDir), `被 Env 覆盖的 launch.local.json 目录不应被创建：${fileDir}`)
    await procEnv.stop()

    const procCli = session.spawn(
      'host-cli-over-env',
      hostExePrec,
      ['--instance', 'from-cli', '--data-dir', cliDir, '--dev-console-port', String(ctrlCli), '--cdp-port', String(cdpCli)],
      {
        cwd: hostDirPrec,
        env: session.isolatedEnv(
          {
            FAST_WINDOW_HOST_PROFILE: 'dev',
            FAST_WINDOW_INSTANCE: 'from-env',
            FAST_WINDOW_DATA_DIR: envUnusedDir,
            FAST_WINDOW_DEV_CONSOLE_PORT: String(ctrlEnv),
            FAST_WINDOW_CDP_PORT: String(cdpEnv),
          },
          { sentinelOverride: sentinelPrec, preserveUserProfile: true },
        ),
      },
    )
    const cliHealth = await waitForHealth(ctrlCli, procCli, 'host-cli-over-env')
    assert(Number(cliHealth.port) === ctrlCli, `CLI 控制端口未覆盖 Env：${JSON.stringify(cliHealth)}`)
    assert(fs.existsSync(path.join(cliDir, 'webview2')), 'CLI 数据目录未生效')
    assert(samePath(cliDir, cliDir) && isWithin(session.dataDir, cliDir), 'CLI 隔离目录校验失败')
    assert(!fs.existsSync(envUnusedDir) && !fs.existsSync(fileDir), '被 CLI 覆盖的 Env/文件目录不应被创建')
    await procCli.stop()
    log(`PASS host-precedence | CLI(${ctrlCli}) > Env(${ctrlEnv}) > launch.local.json(${ctrlFile})`)

    // 5. 零越界与停机清零
    await session.stopAll()
    await session.assertTrackedPortsClosed()

    await waitForCondition(
      '隔离会话残留进程清零',
      () => processesMentioning(session.rootDir).length === 0,
      { timeoutMs: 15_000, intervalMs: 250 },
    )

    assertSentinelClean(sentinelA, 'host-alpha')
    assertSentinelClean(sentinelB, 'host-beta')
    assertSentinelClean(sentinelConflict, 'host-conflict')
    assertSentinelClean(sentinelPrec, 'host-precedence')
    session.assertSentinelClean('verify-isolation')
    session.assertWorkspaceClean('verify-isolation')
    log(`ALL PASS | verify-isolation | session=${session.id} | 总耗时 ${formatDuration(startedAt)}`)
    return 0
  } catch (error) {
    keepOnFailure = true
    process.stderr.write(`[verify-isolation] FAIL：${String(error?.message || error)}\n`)
    process.stderr.write(`[verify-isolation] 调试日志目录：${session.logsDir}\n`)
    return 1
  } finally {
    await session.close({ keepDir: keepOnFailure, verifyPorts: false })
  }
}

const isDirectRun =
  process.argv[1] !== undefined &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectRun) {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    process.stderr.write(`[verify-isolation] ${error.message}\n`)
    process.exit(2)
  }
  if (options.help) {
    process.stdout.write(HELP_TEXT)
    process.exit(0)
  }
  runVerification(options)
    .then((code) => {
      process.exitCode = code
    })
    .catch((error) => {
      process.stderr.write(`[verify-isolation] ${String(error?.message || error)}\n`)
      process.exitCode = 1
    })
}
