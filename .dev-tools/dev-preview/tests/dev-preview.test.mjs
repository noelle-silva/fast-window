import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  attachPageTarget,
  evaluate,
  isPortListening,
  listPageTargets,
  processTree,
  terminateProcessTree,
  visibleHostWindowsForPids,
} from '../../common/localinst/index.mjs'
import { MARKER_FILE, presetIds } from '../../eucli-testdata/lib/catalog.mjs'
import { resolveBinaryPaths } from '../../general-verification-tools/lib/host-binary.mjs'
import { CliUsageError, DEFAULT_PRESET, PRESETS, parseArgs } from '../args.mjs'
import { buildCleanLaunchEnv } from '../runner.mjs'
import { restoreSchemaDir, snapshotSchemaDir, withSchemaGuard } from '../schema-guard.mjs'

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(TEST_DIR, '..', '..', '..')
const RUN_SCRIPT = path.resolve(TEST_DIR, '..', 'run.mjs')
const { fastWindowExe: DEV_HOST_EXE } = resolveBinaryPaths(REPO_ROOT)

test('parseArgs handles defaults, all eucli-testdata presets + none, and explicit flags', () => {
  assert.equal(DEFAULT_PRESET, 'showcase')
  assert.deepEqual(PRESETS, [...presetIds(), 'none'])

  const defaults = parseArgs([])
  assert.equal(defaults.help, false)
  assert.equal(defaults.preset, 'showcase')
  assert.equal(defaults.presetExplicit, false)
  assert.equal(defaults.instance, '')
  assert.equal(defaults.dataDir, '')
  assert.equal(defaults.keepData, false)
  assert.equal(defaults.noBuild, false)
  assert.equal(defaults.exe, '')
  assert.equal(defaults.headless, false)
  assert.equal(defaults.cdpPort, 0)
  assert.equal(defaults.controlPort, 0)
  assert.equal(defaults.readyFile, '')
  assert.equal(defaults.stopOnStdinEof, false)

  for (const preset of PRESETS) {
    const parsed = parseArgs(['--preset', preset])
    assert.equal(parsed.preset, preset)
    assert.equal(parsed.presetExplicit, true)
  }

  const explicit = parseArgs([
    '--preset=stress',
    '--instance',
    'preview_01.test-a',
    '--data-dir=C:\\temp\\fw-data',
    '--exe',
    'C:\\temp\\fast-window.exe',
    '--cdp-port',
    '29222',
    '--control-port=29333',
    '--ready-file',
    'C:\\temp\\ready.json',
    '--no-build',
    '--headless',
    '--keep-data',
    '--stop-on-stdin-eof',
  ])
  assert.equal(explicit.preset, 'stress')
  assert.equal(explicit.presetExplicit, true)
  assert.equal(explicit.instance, 'preview_01.test-a')
  assert.equal(explicit.dataDir, path.resolve('C:\\temp\\fw-data'))
  assert.equal(explicit.exe, path.resolve('C:\\temp\\fast-window.exe'))
  assert.equal(explicit.cdpPort, 29222)
  assert.equal(explicit.controlPort, 29333)
  assert.equal(explicit.readyFile, path.resolve('C:\\temp\\ready.json'))
  assert.equal(explicit.noBuild, true)
  assert.equal(explicit.headless, true)
  assert.equal(explicit.keepData, true)
  assert.equal(explicit.stopOnStdinEof, true)

  const helpShort = parseArgs(['-h'])
  assert.equal(helpShort.help, true)
  const helpLong = parseArgs(['--help'])
  assert.equal(helpLong.help, true)
})

test('parseArgs rejects forbidden protocol flags, foreign app flags, invalid ports, and unknown flags', () => {
  const badArgLists = [
    ['--describe'],
    ['--dep', 'eucli-box.url=http://127.0.0.1:18765'],
    ['--box-url', 'http://127.0.0.1:18765'],
    ['--box-key', 'secret'],
    ['--port', '29222'],
    ['--app-dir', 'C:\\temp\\app'],
    ['--cdp-port', '80'],
    ['--cdp-port', '1023'],
    ['--cdp-port', '65536'],
    ['--cdp-port', '-1'],
    ['--cdp-port', 'abc'],
    ['--cdp-port', '12.5'],
    ['--control-port', '80'],
    ['--control-port', '65536'],
    ['--cdp-port', '29222', '--control-port', '29222'],
    ['--preset', 'not-a-preset'],
    ['--preset'],
    ['--preset='],
    ['--instance', '../bad'],
    ['--instance', 'bad space'],
    ['--exe'],
    ['--data-dir'],
    ['--ready-file'],
    ['--headless=true'],
    ['--no-build=true'],
    ['--keep-data=true'],
    ['--stop-on-stdin-eof=1'],
    ['--help=1'],
    ['--unknown-flag'],
  ]

  for (const argv of badArgLists) {
    assert.throws(
      () => parseArgs(argv),
      CliUsageError,
      `预期拒绝非法参数：${argv.join(' ')}`,
    )
  }
})

test('buildCleanLaunchEnv strips inherited WebView2/host overrides and pins dev profile', () => {
  const cleaned = buildCleanLaunchEnv({
    PATH: 'C:\\Windows\\System32',
    WEBVIEW2_USER_DATA_FOLDER: 'C:\\poison\\webview2',
    webview2_user_data_folder: 'C:\\poison\\lower',
    FAST_WINDOW_INSTANCE: 'prod',
    FAST_WINDOW_DATA_DIR: 'C:\\prod\\data',
    FAST_WINDOW_DEV_CONSOLE_PORT: '47821',
    FAST_WINDOW_CONTROL_PORT: '47821',
    FAST_WINDOW_CDP_PORT: '19222',
    FAST_WINDOW_DEV_CONSOLE_CDP_PORT: '10066',
    FAST_WINDOW_HOST_PROFILE: 'release',
    CUSTOM_SAFE_VAR: 'keep-me',
  })

  assert.equal(cleaned.WEBVIEW2_USER_DATA_FOLDER, undefined)
  assert.equal(cleaned.webview2_user_data_folder, undefined)
  assert.equal(cleaned.FAST_WINDOW_INSTANCE, undefined)
  assert.equal(cleaned.FAST_WINDOW_DATA_DIR, undefined)
  assert.equal(cleaned.FAST_WINDOW_DEV_CONSOLE_PORT, undefined)
  assert.equal(cleaned.FAST_WINDOW_CONTROL_PORT, undefined)
  assert.equal(cleaned.FAST_WINDOW_CDP_PORT, undefined)
  assert.equal(cleaned.FAST_WINDOW_DEV_CONSOLE_CDP_PORT, undefined)
  assert.equal(cleaned.FAST_WINDOW_HOST_PROFILE, 'dev')
  assert.equal(cleaned.CUSTOM_SAFE_VAR, 'keep-me')
  assert.equal(cleaned.PATH, 'C:\\Windows\\System32')
})

test('schema-guard restores modified/deleted json files and removes newly created json files', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'fw-schema-guard-test-'))
  try {
    const originalFile = path.join(tmpDir, 'desktop-schema.json')
    const deletedFile = path.join(tmpDir, 'acl-manifests.json')
    const createdFile = path.join(tmpDir, 'newly-generated.json')
    const nonJsonFile = path.join(tmpDir, 'keep.txt')

    const originalBytes = Buffer.from('{\n  "version": 1\n}\n', 'utf8')
    const deletedBytes = Buffer.from('{"acl":true}\n', 'utf8')
    fs.writeFileSync(originalFile, originalBytes)
    fs.writeFileSync(deletedFile, deletedBytes)
    fs.writeFileSync(nonJsonFile, 'untouched', 'utf8')

    const snapshot = snapshotSchemaDir(tmpDir)
    fs.writeFileSync(originalFile, '{"version":999,"mutated":true}', 'utf8')
    fs.rmSync(deletedFile)
    fs.writeFileSync(createdFile, '{"created":true}', 'utf8')

    const outcome = restoreSchemaDir(snapshot)
    assert.deepEqual(outcome.restored.sort(), ['acl-manifests.json', 'desktop-schema.json'])
    assert.deepEqual(outcome.removed, ['newly-generated.json'])
    assert.deepEqual(fs.readFileSync(originalFile), originalBytes)
    assert.deepEqual(fs.readFileSync(deletedFile), deletedBytes)
    assert.equal(fs.existsSync(createdFile), false)
    assert.equal(fs.readFileSync(nonJsonFile, 'utf8'), 'untouched')

    await assert.rejects(
      () =>
        withSchemaGuard(tmpDir, async () => {
          fs.writeFileSync(originalFile, '{"corrupted":true}', 'utf8')
          fs.writeFileSync(createdFile, '{"extra":true}', 'utf8')
          throw new Error('simulated-build-failure')
        }),
      /simulated-build-failure/,
    )
    assert.deepEqual(fs.readFileSync(originalFile), originalBytes)
    assert.equal(fs.existsSync(createdFile), false)
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

const hasBuiltHostBinary = process.platform === 'win32' && fs.existsSync(DEV_HOST_EXE)

async function waitForReadyStdoutLine(child, exitPromise, getBufs, timeoutMs = 90_000) {
  return await new Promise((resolve, reject) => {
    let stdoutAcc = ''
    const timer = setTimeout(() => {
      const { stdout, stderr } = getBufs()
      reject(new Error(`等待 stdout JSON 就绪行超时\nstdout:\n${stdout}\nstderr:\n${stderr}`))
    }, timeoutMs)

    const onData = (chunk) => {
      stdoutAcc += chunk
      const newlineIndex = stdoutAcc.indexOf('\n')
      if (newlineIndex !== -1) {
        const firstLine = stdoutAcc.slice(0, newlineIndex).replace(/\r$/u, '')
        clearTimeout(timer)
        child.stdout.off('data', onData)
        resolve(firstLine)
      }
    }

    child.stdout.on('data', onData)
    exitPromise.then(({ code, signal }) => {
      clearTimeout(timer)
      child.stdout.off('data', onData)
      const { stdout, stderr } = getBufs()
      reject(
        new Error(
          `dev-preview 在输出 JSON 前退出（code=${code} signal=${signal}）\nstdout:\n${stdout}\nstderr:\n${stderr}`,
        ),
      )
    })
  })
}

test(
  'real headless dev-preview emits plain JSON stdout line, serves live control HTTP & CDP with 0 visible windows, and tears down cleanly on stdin EOF',
  { skip: !hasBuiltHostBinary, timeout: 120_000 },
  async () => {
    const scratchDir = fs.mkdtempSync(path.join(os.tmpdir(), 'fw-dev-preview-it-'))
    const readyFile = path.join(scratchDir, 'ready.json')

    const child = spawn(
      process.execPath,
      [
        RUN_SCRIPT,
        '--no-build',
        '--headless',
        '--stop-on-stdin-eof',
        '--ready-file',
        readyFile,
      ],
      {
        cwd: REPO_ROOT,
        stdio: ['pipe', 'pipe', 'pipe'],
        windowsHide: true,
      },
    )

    let stdoutBuf = ''
    let stderrBuf = ''
    child.stdout.setEncoding('utf8')
    child.stderr.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk
    })
    child.stderr.on('data', (chunk) => {
      stderrBuf += chunk
    })

    const exitPromise = new Promise((resolve) => {
      child.once('exit', (code, signal) => resolve({ code, signal }))
    })

    try {
      const readyLine = await waitForReadyStdoutLine(
        child,
        exitPromise,
        () => ({ stdout: stdoutBuf, stderr: stderrBuf }),
      )

      const readyInfo = JSON.parse(readyLine)
      assert.deepEqual(Object.keys(readyInfo).sort(), [
        'app',
        'branch',
        'cdpPort',
        'cdpUrl',
        'controlPort',
        'controlUrl',
        'dataDir',
        'headless',
        'instance',
        'pid',
        'preset',
      ])
      assert.equal(readyInfo.app, 'fast-window')
      assert.equal(readyInfo.preset, 'showcase')
      assert.equal(readyInfo.headless, true)
      assert.equal(typeof readyInfo.branch, 'string')
      assert.ok(readyInfo.branch.length > 0)
      assert.equal(typeof readyInfo.instance, 'string')
      assert.ok(readyInfo.instance.length > 0)
      assert.equal(Number.isInteger(readyInfo.pid) && readyInfo.pid > 0, true)

      const { cdpPort, controlPort } = readyInfo
      assert.equal(Number.isInteger(cdpPort) && cdpPort >= 1024 && cdpPort <= 65535, true)
      assert.equal(Number.isInteger(controlPort) && controlPort >= 1024 && controlPort <= 65535, true)
      assert.notEqual(cdpPort, controlPort)
      assert.equal(readyInfo.cdpUrl, `http://127.0.0.1:${cdpPort}`)
      assert.equal(readyInfo.controlUrl, `http://127.0.0.1:${controlPort}`)

      assert.equal(fs.existsSync(readyFile), true)
      const fileInfo = JSON.parse(fs.readFileSync(readyFile, 'utf8'))
      assert.deepEqual(fileInfo, readyInfo)

      assert.equal(fs.existsSync(readyInfo.dataDir), true)
      assert.equal(fs.existsSync(path.join(readyInfo.dataDir, MARKER_FILE)), true)
      assert.equal(
        fs.existsSync(path.join(readyInfo.dataDir, 'data', '__app', 'storage', 'registeredApps.json')),
        true,
      )

      // 实机探活：宿主 HTTP 控制服务 /health 与 /v1/apps
      const healthRes = await fetch(`${readyInfo.controlUrl}/health`, {
        cache: 'no-store',
        signal: AbortSignal.timeout(5_000),
      })
      assert.equal(healthRes.ok, true)
      const healthBody = await healthRes.json()
      assert.equal(healthBody.ok, true)
      assert.equal(Number(healthBody.port), controlPort)

      const appsRes = await fetch(`${readyInfo.controlUrl}/v1/apps`, {
        cache: 'no-store',
        signal: AbortSignal.timeout(5_000),
      })
      assert.equal(appsRes.ok, true)
      const appsBody = await appsRes.json()
      assert.equal(appsBody.ok, true)
      assert.equal(Array.isArray(appsBody.data?.apps) && appsBody.data.apps.length > 0, true)

      // 实机探活：WebView2 CDP /json/version 与主界面 DOM
      const versionRes = await fetch(`${readyInfo.cdpUrl}/json/version`, {
        cache: 'no-store',
        signal: AbortSignal.timeout(5_000),
      })
      assert.equal(versionRes.ok, true)

      const targets = await listPageTargets(cdpPort, { timeoutMs: 5_000 })
      let matchedMain = false
      for (const target of targets) {
        let conn = null
        try {
          conn = await attachPageTarget(target)
          const title = await evaluate(conn, 'document.title')
          const hasTauri = await evaluate(conn, 'typeof window.__TAURI_INTERNALS__ === "object"')
          if (title === 'Fast Window' && hasTauri === true) {
            matchedMain = true
            break
          }
        } finally {
          conn?.close()
        }
      }
      assert.equal(matchedMain, true, '未在 CDP 目标中匹配到 Fast Window 主界面')

      // 静默断言：--headless 模式下宿主进程树 0 可见顶层窗口
      const tree = processTree(readyInfo.pid)
      assert.ok(tree.length > 0, `未找到宿主进程树 pid=${readyInfo.pid}`)
      const visible = visibleHostWindowsForPids(tree.map((entry) => entry.pid))
      assert.deepEqual(visible, [], `headless 模式出现可见顶层窗口：${JSON.stringify(visible)}`)

      // 触发 stdin EOF 优雅关闭
      child.stdin.end()
      const exitInfo = await Promise.race([
        exitPromise,
        new Promise((_, reject) =>
          setTimeout(() => reject(new Error(`等待 dev-preview 退出超时\nstderr:\n${stderrBuf}`)), 30_000),
        ),
      ])

      assert.equal(exitInfo.code, 0, `非零退出码：${exitInfo.code}\nstderr:\n${stderrBuf}`)

      // stdout 只能有唯一的纯 JSON 单行，绝无前缀或构建/诊断杂音
      const nonEmptyStdoutLines = stdoutBuf
        .split(/\r?\n/u)
        .map((line) => line.trim())
        .filter(Boolean)
      assert.equal(nonEmptyStdoutLines.length, 1)
      assert.equal(nonEmptyStdoutLines[0], readyLine)

      assert.equal(await isPortListening(cdpPort), false, `退出后 CDP 端口 ${cdpPort} 仍在监听`)
      assert.equal(
        await isPortListening(controlPort),
        false,
        `退出后控制端口 ${controlPort} 仍在监听`,
      )
      assert.equal(
        fs.existsSync(readyInfo.dataDir),
        false,
        `退出后自动创建的临时实例目录未被删除：${readyInfo.dataDir}`,
      )
      assert.equal(
        fs.existsSync(path.dirname(readyInfo.dataDir)),
        false,
        `退出后临时运行根目录未被删除：${path.dirname(readyInfo.dataDir)}`,
      )
    } finally {
      if (child.exitCode === null && child.pid) {
        terminateProcessTree(child.pid)
      }
      fs.rmSync(scratchDir, { recursive: true, force: true })
    }
  },
)

test(
  'real headless dev-preview preserves explicit --data-dir on exit and supports --preset none + stdin stop line',
  { skip: !hasBuiltHostBinary, timeout: 120_000 },
  async () => {
    const explicitDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'fw-dev-preview-explicit-data-'))

    const child = spawn(
      process.execPath,
      [
        RUN_SCRIPT,
        '--exe',
        DEV_HOST_EXE,
        '--preset',
        'none',
        '--data-dir',
        explicitDataDir,
        '--headless',
        '--stop-on-stdin-eof',
      ],
      {
        cwd: REPO_ROOT,
        stdio: ['pipe', 'pipe', 'pipe'],
        windowsHide: true,
      },
    )

    let stdoutBuf = ''
    let stderrBuf = ''
    child.stdout.setEncoding('utf8')
    child.stderr.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk
    })
    child.stderr.on('data', (chunk) => {
      stderrBuf += chunk
    })

    const exitPromise = new Promise((resolve) => {
      child.once('exit', (code, signal) => resolve({ code, signal }))
    })

    try {
      const readyLine = await waitForReadyStdoutLine(
        child,
        exitPromise,
        () => ({ stdout: stdoutBuf, stderr: stderrBuf }),
      )
      const readyInfo = JSON.parse(readyLine)
      assert.equal(readyInfo.preset, 'none')
      assert.equal(fs.existsSync(path.join(explicitDataDir, MARKER_FILE)), false)

      // 通过 stdin "stop\n" 触发优雅关闭
      child.stdin.write('stop\n')
      const exitInfo = await Promise.race([
        exitPromise,
        new Promise((_, reject) =>
          setTimeout(() => reject(new Error(`等待 dev-preview 退出超时\nstderr:\n${stderrBuf}`)), 30_000),
        ),
      ])
      assert.equal(exitInfo.code, 0, `非零退出码：${exitInfo.code}\nstderr:\n${stderrBuf}`)
      assert.equal(await isPortListening(readyInfo.cdpPort), false)
      assert.equal(await isPortListening(readyInfo.controlPort), false)
      assert.equal(fs.existsSync(explicitDataDir), true, '显式 --data-dir 退出时绝不应被删除')
      assert.equal(fs.existsSync(path.join(explicitDataDir, 'webview2')), true)
    } finally {
      if (child.exitCode === null && child.pid) {
        terminateProcessTree(child.pid)
      }
      fs.rmSync(explicitDataDir, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
    }
  },
)
