#!/usr/bin/env node
/**
 * verify-host-silent：真实静默桌面宿主 + fwin 实机验证原子（仓内自隔离会话）。
 *
 * 在 localinst 临时隔离会话内启动真实 fast-window.exe 与 fwin.exe，验证：
 *   - WebView2 CDP 实机挂载、0 console.error、0 未捕获 pageerror；
 *   - 宿主进程树 0 个 Win32 顶层可见窗口；
 *   - 数据、WebView2、注册表严格位于隔离数据目录，哨兵主目录全空；
 *   - 真实 fwin：health / apps / 正向 register / 负向破损包拒收且不伤既有注册表；
 *   - 结束后端口关闭、残留进程清零、源码工作区零改动。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import {
  createSession,
  reserveLoopbackPorts,
} from '../../common/localinst/index.mjs'
import {
  attachPageTarget,
  collectDiagnostics,
  evaluate,
  listPageTargets,
  sleep,
  waitForExpression,
} from '../lib/cdp.mjs'
import {
  listProcesses,
  listVisibleTopLevelWindows,
  processTree,
  processesMentioning,
  visibleHostWindowsForPids,
  waitForPortClosed,
} from '../lib/process-probe.mjs'
import { ensureHostBinaries } from '../lib/host-binary.mjs'
import {
  VerificationError,
  assertNodeModules,
  assertRepoRoot,
  fail,
  formatDuration,
  pass,
  writeEvidence,
} from '../lib/runtime.mjs'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const SKIP_BUILD_FLAG = '--skip-build'

function normalizePath(value) {
  return path.resolve(String(value || '')).replaceAll('\\', '/').toLowerCase()
}

function normalizeText(value) {
  return String(value || '').replaceAll('\\', '/').toLowerCase()
}

function isWithin(parent, child) {
  const base = normalizePath(parent)
  const target = normalizePath(child)
  return target === base || target.startsWith(`${base}/`)
}

async function waitFor(check, { timeoutMs = 15_000, intervalMs = 200, description = '条件' } = {}) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const value = await check()
    if (value) return value
    await sleep(intervalMs)
  }
  throw new VerificationError(`等待超时（${timeoutMs}ms）：${description}`)
}

async function findMainConnection(cdpPort, { timeoutMs = 30_000 } = {}) {
  const deadline = Date.now() + timeoutMs
  let lastError = null
  while (Date.now() < deadline) {
    let targets = []
    try {
      targets = await listPageTargets(cdpPort, { timeoutMs: 2_000 })
    } catch (error) {
      lastError = error
    }
    for (const target of targets) {
      let connection = null
      try {
        connection = await attachPageTarget(target)
        await waitForExpression(
          connection,
          `document.readyState === 'complete' && !!document.querySelector('input[aria-label="搜索应用或插件"]')`,
          { timeoutMs: 4_000, intervalMs: 100, description: '宿主主界面' },
        )
        return { target, connection }
      } catch (error) {
        lastError = error
        connection?.close()
      }
    }
    await sleep(300)
  }
  throw new VerificationError(`等待宿主主界面 CDP 目标超时${lastError ? `：${lastError.message}` : ''}`)
}

function runFwDev(binaryPath, port, args) {
  const result = spawnSync(binaryPath, ['--port', String(port), ...args], {
    encoding: 'utf8',
    windowsHide: true,
    timeout: 20_000,
  })
  if (result.error) throw new VerificationError(`无法执行 fw-dev：${result.error.message}`)
  return {
    status: result.status,
    stdout: String(result.stdout || ''),
    stderr: String(result.stderr || ''),
  }
}

function writeSyntheticApp(root, { dirName, manifest, executable }) {
  const packageDir = path.join(root, dirName, 'package')
  fs.mkdirSync(packageDir, { recursive: true })
  fs.writeFileSync(path.join(packageDir, 'fw-app.json'), `${JSON.stringify(manifest, null, 2)}\n`, 'utf8')
  const exePath = path.join(packageDir, executable)
  fs.writeFileSync(exePath, '', 'utf8')
  return exePath
}

function readFileOrNull(filePath) {
  try {
    return fs.readFileSync(filePath)
  } catch {
    return null
  }
}

function sameBytes(left, right) {
  return left !== null && right !== null && left.equals(right)
}

async function runVerification(startedAt) {
  const repoRoot = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(repoRoot)
  const skipBuild = process.argv.includes(SKIP_BUILD_FLAG)
  const binaries = ensureHostBinaries(repoRoot, { skipBuild })
  console.log(`[verify-host-silent] 仓库根：${repoRoot}`)
  console.log(`[verify-host-silent] 宿主：${binaries.fastWindowExe}`)
  console.log(`[verify-host-silent] fwin：${binaries.fwDevExe}`)

  const session = createSession('fast-window-host-silent', { repoRoot })
  const instance = `silent-${process.pid}-${Date.now().toString(36)}`
  const [cdpPort, devConsolePort] = await reserveLoopbackPorts(2)
  session.trackPort(cdpPort)
  session.trackPort(devConsolePort)
  const dataDir = session.dataDir
  const tempDir = session.tempDir
  const fwDevBinary = binaries.fwDevExe
  const evidenceDir = session.evidenceDir
  let keepOnFailure = false

  const launcher = session.spawn(
    'launch-host-silent',
    process.execPath,
    [
      path.join(repoRoot, 'scripts', 'launch-host-silent.mjs'),
      '--host-binary',
      binaries.fastWindowExe,
      '--instance',
      instance,
      '--data-dir',
      dataDir,
      '--temp-dir',
      tempDir,
      '--cdp-port',
      String(cdpPort),
      '--dev-console-port',
      String(devConsolePort),
    ],
    {
      cwd: repoRoot,
      env: session.isolatedEnv({}, { preserveUserProfile: true }),
    },
  )

  const launchInfoPath = path.join(tempDir, 'host-app', 'launch-info.json')
  let connection = null
  let diagnostics = null
  const report = {
    sessionId: session.id,
    instance,
    cdpPort,
    devConsolePort,
    dataDir,
    tempDir,
    launchInfo: null,
    startedAt: new Date().toISOString(),
    steps: [],
    consoleErrors: [],
    consoleWarnings: [],
    pageErrors: [],
    globalVisibleWindows: [],
    treeVisibleWindows: [],
    processTree: [],
    fwDev: {},
  }

  try {
    await waitFor(
      () => {
        if (launcher.exited()) {
          throw new VerificationError(`宿主启动器提前退出：\n${launcher.stderr() || launcher.stdout()}`)
        }
        return fs.existsSync(launchInfoPath)
      },
      { timeoutMs: 30_000, description: '宿主启动信息落盘' },
    )
    const launchInfo = JSON.parse(fs.readFileSync(launchInfoPath, 'utf8'))
    report.launchInfo = launchInfo
    pass('host launched', `pid=${launchInfo.pid} cdp=${cdpPort} devConsole=${devConsolePort}`)

    const health = await waitFor(
      async () => {
        if (launcher.exited()) {
          throw new VerificationError(`宿主提前退出：\n${launcher.stderr() || launcher.stdout()}`)
        }
        try {
          const healthResponse = await fetch(`http://127.0.0.1:${devConsolePort}/health`, { cache: 'no-store' })
          if (!healthResponse.ok) return false
          const body = await healthResponse.json()
          return body?.ok === true ? body : false
        } catch {
          return false
        }
      },
      { timeoutMs: 30_000, intervalMs: 200, description: 'Dev 控制台 /health 就绪' },
    )
    if (health?.ok !== true || health?.profile !== 'dev' || Number(health?.port) !== devConsolePort) {
      throw new VerificationError(`Dev 控制台 /health 内容不符合预期：${JSON.stringify(health)}`)
    }
    pass('dev console health', `listening=true port=${health.port}`)
    report.steps.push({ step: 'health', status: 'pass' })

    const attached = await findMainConnection(cdpPort)
    connection = attached.connection
    diagnostics = collectDiagnostics(connection)
    const isTauri = await evaluate(connection, 'typeof window.__TAURI_INTERNALS__ === "object"')
    if (isTauri !== true) {
      throw new VerificationError('CDP 页面不是真实 Tauri 宿主（缺少 __TAURI_INTERNALS__）')
    }
    const title = await evaluate(connection, 'document.title')
    if (title !== 'Fast Window') {
      throw new VerificationError(`主界面文档标题不符合预期：${title}`)
    }
    console.log(`[verify-host-silent] attached CDP target: ${attached.target.url}`)
    pass('webview2 cdp mount', `title=${title}`)
    report.steps.push({ step: 'cdp-mount', status: 'pass' })

    const processes = listProcesses()
    const tree = processTree(Number(launchInfo.pid), { processes })
    if (tree.length === 0) {
      throw new VerificationError(`未找到宿主进程树：pid=${launchInfo.pid}`)
    }
    const hostEntry = tree.find(entry => entry.pid === Number(launchInfo.pid))
    if (!hostEntry) throw new VerificationError('宿主根进程不在进程树中')
    if (normalizePath(hostEntry.executablePath) !== normalizePath(launchInfo.binary)) {
      throw new VerificationError(
        `宿主进程不是租约目录中的副本：${hostEntry.executablePath} != ${launchInfo.binary}`,
      )
    }
    for (const entry of tree) {
      if (entry.executablePath && isWithin(repoRoot, entry.executablePath)) {
        throw new VerificationError(`宿主进程树来自源码仓路径：${entry.executablePath}`)
      }
    }
    const webviews = tree.filter(entry => entry.name.toLowerCase() === 'msedgewebview2.exe')
    if (webviews.length === 0) {
      throw new VerificationError('宿主进程树中没有 WebView2 进程')
    }
    const dataDirText = normalizeText(dataDir)
    const webviewOnLease = webviews.some(entry => normalizeText(entry.commandLine).includes(dataDirText))
    if (!webviewOnLease) {
      throw new VerificationError('没有 WebView2 进程使用租约数据目录')
    }
    if (launchInfo.poisonWebviewDir) {
      const poisonText = normalizeText(launchInfo.poisonWebviewDir)
      const hijacked = webviews.some(entry => normalizeText(entry.commandLine).includes(poisonText))
      if (hijacked) {
        throw new VerificationError(`宿主 WebView2 被外部 WEBVIEW2_USER_DATA_FOLDER 劫持：${launchInfo.poisonWebviewDir}`)
      }
      if (fs.existsSync(launchInfo.poisonWebviewDir)) {
        throw new VerificationError(`污染目录不应被创建：${launchInfo.poisonWebviewDir}`)
      }
    }
    pass('process tree isolated', `processes=${tree.length} webview2=${webviews.length}`)
    report.processTree = tree
    report.steps.push({ step: 'process-tree', status: 'pass' })

    const allVisible = listVisibleTopLevelWindows()
    const treePids = new Set(tree.map(entry => entry.pid))
    const visible = visibleHostWindowsForPids(treePids)
    if (visible.length > 0) {
      throw new VerificationError(`宿主进程树存在可见顶层窗口：${JSON.stringify(visible)}`)
    }
    pass('silent windows', `treeVisible=0 globalVisible=${allVisible.length}`)
    report.globalVisibleWindows = allVisible
    report.treeVisibleWindows = visible
    report.steps.push({ step: 'silent-windows', status: 'pass' })

    const hostDataDir = path.join(dataDir, 'data')
    const webviewDir = path.join(dataDir, 'webview2')
    await waitFor(
      () => fs.existsSync(hostDataDir) && fs.existsSync(webviewDir) && fs.readdirSync(webviewDir).length > 0,
      { timeoutMs: 15_000, description: '租约内 data/ 与 webview2/ 落盘' },
    )
    for (const forbidden of ['data', 'webview2', 'webview2-dev-console']) {
      if (fs.existsSync(path.join(repoRoot, forbidden))) {
        throw new VerificationError(`源码仓根出现了运行期目录：${forbidden}`)
      }
    }
    pass('data isolation', `dataDir=${dataDir}`)
    report.steps.push({ step: 'data-isolation', status: 'pass' })

    const healthResult = runFwDev(fwDevBinary, devConsolePort, ['health'])
    if (healthResult.status !== 0 || !healthResult.stdout.includes('Fast Window 控制服务在线') || !healthResult.stdout.includes(`监听端口 ${devConsolePort}`)) {
      throw new VerificationError(
        `fw-dev health 失败（exit=${healthResult.status}）\nstdout:\n${healthResult.stdout}\nstderr:\n${healthResult.stderr}`,
      )
    }
    pass('fw-dev health', `port=${devConsolePort}`)

    const emptyList = runFwDev(fwDevBinary, devConsolePort, ['apps'])
    if (emptyList.status !== 0 || !emptyList.stdout.includes('暂无已注册应用')) {
      throw new VerificationError(
        `fw-dev apps 初始状态不符合预期（exit=${emptyList.status}）\nstdout:\n${emptyList.stdout}\nstderr:\n${emptyList.stderr}`,
      )
    }
    pass('fw-dev apps empty', 'no registered apps')

    const syntheticRoot = path.join(tempDir, 'synthetic-apps')
    const syntheticExe = writeSyntheticApp(syntheticRoot, {
      dirName: 'synthetic-demo',
      executable: 'synthetic-demo.exe',
      manifest: {
        type: 'desktop-app',
        id: 'synthetic-demo',
        name: 'Synthetic Demo',
        version: '1.0.0',
        package: { windowsExecutable: 'synthetic-demo.exe', icon: 'S' },
        commands: [{ id: 'open', title: '打开' }],
      },
    })
    const registerResult = runFwDev(fwDevBinary, devConsolePort, ['register', syntheticExe])
    if (registerResult.status !== 0 || !registerResult.stdout.includes('已注册')) {
      throw new VerificationError(
        `fw-dev register 正向注册失败（exit=${registerResult.status}）\nstdout:\n${registerResult.stdout}\nstderr:\n${registerResult.stderr}`,
      )
    }
    pass('fw-dev register', 'synthetic v5 app registered')

    const registryPath = path.join(hostDataDir, '__app', 'storage', 'registeredApps.json')
    const registryAfterRegister = readFileOrNull(registryPath)
    if (!registryAfterRegister || !registryAfterRegister.toString('utf8').includes('synthetic-demo')) {
      throw new VerificationError(`注册表未持久化到租约数据目录：${registryPath}`)
    }
    const persistedRecords = JSON.parse(registryAfterRegister.toString('utf8'))
    const registeredDemo = Array.isArray(persistedRecords)
      ? persistedRecords.find(item => item?.id === 'synthetic-demo')
      : null
    if (!registeredDemo || !Array.isArray(registeredDemo.commands) || registeredDemo.commands.length !== 0) {
      throw new VerificationError(
        `新注册应用默认不应自动添加快捷图标，实际 commands=${JSON.stringify(registeredDemo?.commands)}`,
      )
    }
    pass('fw-dev register empty commands', 'commands=[]')

    const appsAfterRegister = runFwDev(fwDevBinary, devConsolePort, ['apps'])
    if (
      appsAfterRegister.status !== 0
      || !appsAfterRegister.stdout.includes('已注册 1 个应用')
      || !appsAfterRegister.stdout.includes('Synthetic Demo')
      || !appsAfterRegister.stdout.includes('synthetic-demo')
    ) {
      throw new VerificationError(
        `fw-dev apps 未展示新注册应用（exit=${appsAfterRegister.status}）\nstdout:\n${appsAfterRegister.stdout}\nstderr:\n${appsAfterRegister.stderr}`,
      )
    }
    pass('fw-dev apps after register', '1 app visible')
    report.steps.push({ step: 'fw-dev-positive', status: 'pass' })

    const brokenRoot = path.join(tempDir, 'broken-apps')
    const missingManifestExe = path.join(brokenRoot, 'no-manifest', 'package', 'no-manifest.exe')
    fs.mkdirSync(path.dirname(missingManifestExe), { recursive: true })
    fs.writeFileSync(missingManifestExe, '', 'utf8')
    const missingResult = runFwDev(fwDevBinary, devConsolePort, ['register', missingManifestExe])
    if (missingResult.status === 0 || !(missingResult.stderr + missingResult.stdout).includes('fw-app.json')) {
      throw new VerificationError(
        `缺失 fw-app.json 未被明确拒收（exit=${missingResult.status}）\nstdout:\n${missingResult.stdout}\nstderr:\n${missingResult.stderr}`,
      )
    }
    if (!sameBytes(registryAfterRegister, readFileOrNull(registryPath))) {
      throw new VerificationError('缺失 fw-app.json 的负向注册破坏了既有注册表')
    }
    pass('fw-dev reject missing manifest', 'registry intact')

    const identityExe = writeSyntheticApp(brokenRoot, {
      dirName: 'identity-mismatch',
      executable: 'declared.exe',
      manifest: {
        type: 'desktop-app',
        id: 'identity-mismatch',
        name: 'Identity Mismatch',
        version: '1.0.0',
        package: { windowsExecutable: 'declared.exe', icon: 'I' },
      },
    })
    const undeclaredExe = path.join(path.dirname(identityExe), 'undeclared.exe')
    fs.writeFileSync(undeclaredExe, '', 'utf8')
    const identityResult = runFwDev(fwDevBinary, devConsolePort, ['register', undeclaredExe])
    if (identityResult.status === 0 || !(identityResult.stderr + identityResult.stdout).includes('windowsExecutable')) {
      throw new VerificationError(
        `身份不匹配的包未被明确拒收（exit=${identityResult.status}）\nstdout:\n${identityResult.stdout}\nstderr:\n${identityResult.stderr}`,
      )
    }
    if (!sameBytes(registryAfterRegister, readFileOrNull(registryPath))) {
      throw new VerificationError('身份不匹配的负向注册破坏了既有注册表')
    }
    pass('fw-dev reject identity mismatch', 'registry intact')

    const appsAfterNegative = runFwDev(fwDevBinary, devConsolePort, ['apps'])
    if (
      appsAfterNegative.status !== 0
      || !appsAfterNegative.stdout.includes('已注册 1 个应用')
      || !appsAfterNegative.stdout.includes('Synthetic Demo')
    ) {
      throw new VerificationError(
        `负向注册后既有应用清单异常（exit=${appsAfterNegative.status}）\nstdout:\n${appsAfterNegative.stdout}\nstderr:\n${appsAfterNegative.stderr}`,
      )
    }
    pass('fw-dev registry unchanged', '1 app remains')
    report.steps.push({ step: 'fw-dev-negative', status: 'pass' })
    report.fwDev = {
      health: healthResult.stdout.trim(),
      appsEmpty: emptyList.stdout.trim(),
      register: registerResult.stdout.trim(),
      appsAfterRegister: appsAfterRegister.stdout.trim(),
      missingManifest: { status: missingResult.status, output: (missingResult.stderr + missingResult.stdout).trim() },
      identityMismatch: { status: identityResult.status, output: (identityResult.stderr + identityResult.stdout).trim() },
      appsAfterNegative: appsAfterNegative.stdout.trim(),
    }

    report.consoleErrors = diagnostics.consoleErrors.slice()
    report.consoleWarnings = diagnostics.consoleWarnings.slice()
    report.pageErrors = diagnostics.pageErrors.slice()
    if (report.consoleErrors.length > 0) {
      throw new VerificationError(`存在 console.error：\n${report.consoleErrors.join('\n')}`)
    }
    if (report.pageErrors.length > 0) {
      throw new VerificationError(`存在未捕获 pageerror：\n${JSON.stringify(report.pageErrors, null, 2)}`)
    }
    pass('console cleanliness', `console.error=0 pageerror=0 warning=${report.consoleWarnings.length}`)

    diagnostics.dispose()
    diagnostics = null
    connection.close()
    connection = null

    await session.stopAll()
    for (const [label, port] of [['cdp', cdpPort], ['dev console', devConsolePort]]) {
      if (!(await waitForPortClosed(port, { timeoutMs: 15_000 }))) {
        throw new VerificationError(`停机后 ${label} 端口仍在监听：${port}`)
      }
      pass('port closed', `${label}=${port}`)
    }

    await waitFor(
      () => processesMentioning(tempDir).length === 0,
      { timeoutMs: 15_000, intervalMs: 250, description: '隔离目录残留进程清零' },
    )
    pass('process tree reclaimed', 'no process references session temp')

    session.assertSentinelClean('verify-host-silent')
    pass('sentinel home clean', 'HOME/XDG/APPDATA/LOCALAPPDATA empty')

    session.assertWorkspaceClean('verify-host-silent')
    pass('source tree untouched', 'git status identical')

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(evidenceDir, 'host-silent-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    console.log(`ALL PASS | verify-host-silent | 总耗时 ${formatDuration(startedAt)}`)
  } catch (error) {
    keepOnFailure = true
    report.finishedAt = new Date().toISOString()
    report.error = String(error?.message || error)
    if (diagnostics) {
      report.consoleErrors = diagnostics.consoleErrors.slice()
      report.consoleWarnings = diagnostics.consoleWarnings.slice()
      report.pageErrors = diagnostics.pageErrors.slice()
    }
    if (connection) {
      try {
        report.globalVisibleWindows = listVisibleTopLevelWindows()
      } catch {
        // 失败路径上的补充证据允许缺失
      }
    }
    writeEvidence(evidenceDir, 'host-silent-report.json', report)
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
    await session.close({ keepDir: keepOnFailure, verifyPorts: false })
  }
}

runVerification(Date.now()).catch((error) => {
  fail('verify-host-silent', error)
  process.exitCode = 1
})
