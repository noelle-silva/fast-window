#!/usr/bin/env node
/**
 * verify-host-silent：真实静默桌面宿主 + fw-dev 实机验证原子。
 *
 * 外层（默认）：
 *   1. 按需编译 fast-window.exe（debug + 内嵌 dist）与 fw-dev.exe；
 *   2. `eucli-inst run --manifest launch/eucli-inst-host.toml --var host_binary=...`
 *      把内层验证器放进隔离租约；宿主由清单托管的启动器复制到租约目录后静默拉起；
 *   3. 租约回收后核验端口/进程/租约全部退净，源码工作区前后一致。
 *
 * 内层（--managed）：
 *   - WebView2 CDP 实机挂载、0 console.error、0 未捕获 pageerror；
 *   - 宿主进程树 0 个 Win32 顶层可见窗口；
 *   - 数据、WebView2、注册表严格位于租约目录；
 *   - 真实 fw-dev：health / apps / 正向 register 合成 v5 应用 / 负向破损包拒收且不伤既有注册表。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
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
  assertGitStatusUnchanged,
  assertLeaseReleased,
  assertNodeModules,
  assertRepoRoot,
  captureGitStatus,
  createRunResultFile,
  fail,
  formatDuration,
  pass,
  readRunResult,
  removeRunResult,
  runEucliInst,
  writeEvidence,
  writeRunResult,
} from '../lib/runtime.mjs'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const MANIFEST_PATH = 'launch/eucli-inst-host.toml'
const RESULT_ENV = 'FAST_WINDOW_VERIFY_RESULT_FILE'
const FW_DEV_BIN_ENV = 'FAST_WINDOW_VERIFY_FW_DEV_BIN'
const MANAGED_FLAG = '--managed'
const SKIP_BUILD_FLAG = '--skip-build'

function requireEnv(name) {
  const value = String(process.env[name] || '').trim()
  if (!value) throw new VerificationError(`缺少环境变量 ${name}`)
  return value
}

function readPort(name) {
  const raw = requireEnv(name)
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new VerificationError(`${name} 不是合法端口：${raw}`)
  }
  return port
}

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
    if (await check()) return true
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

async function verifyInsideLease(startedAt) {
  const leaseId = requireEnv('EUCLI_INST_LEASE_ID')
  const instance = String(process.env.EUCLI_INST_INSTANCE || '').trim()
  const cdpPort = readPort('EUCLI_INST_PORT_CDP')
  const devConsolePort = readPort('EUCLI_INST_PORT_DEV_CONSOLE')
  const dataDir = path.resolve(requireEnv('EUCLI_INST_DATA_DIR'))
  const tempDir = path.resolve(requireEnv('EUCLI_INST_TEMP_DIR'))
  const fwDevBinary = requireEnv(FW_DEV_BIN_ENV)
  const evidenceDir = String(process.env.EUCLI_INST_EVIDENCE_DIR || '').trim()
  const resultFile = String(process.env[RESULT_ENV] || '').trim()
  const repoRoot = assertRepoRoot(path.dirname(SCRIPT_PATH))

  if (resultFile) {
    writeRunResult(resultFile, {
      phase: 'started',
      leaseId,
      instance,
      cdpPort,
      devConsolePort,
      dataDir,
      tempDir,
      startedAt: new Date().toISOString(),
    })
  }

  const launchInfoPath = path.join(tempDir, 'host-app', 'launch-info.json')
  await waitFor(() => fs.existsSync(launchInfoPath), { description: '宿主启动信息落盘' })
  const launchInfo = JSON.parse(fs.readFileSync(launchInfoPath, 'utf8'))
  pass('host launched', `pid=${launchInfo.pid} cdp=${cdpPort} devConsole=${devConsolePort}`)

  const report = {
    leaseId,
    instance,
    cdpPort,
    devConsolePort,
    dataDir,
    tempDir,
    launchInfo,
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

  let connection = null
  let diagnostics = null
  try {
    const healthResponse = await fetch(`http://127.0.0.1:${devConsolePort}/health`, { cache: 'no-store' })
    if (!healthResponse.ok) {
      throw new VerificationError(`Dev 控制台 /health 返回 HTTP ${healthResponse.status}`)
    }
    const health = await healthResponse.json()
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

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(evidenceDir, 'host-silent-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: true,
        leaseId,
        instance,
        cdpPort,
        devConsolePort,
        dataDir,
        tempDir,
        durationMs: report.durationMs,
        consoleErrors: 0,
        pageErrors: 0,
        visibleWindows: 0,
      })
    }
    console.log(`ALL PASS | verify-host-silent | 内层耗时 ${formatDuration(startedAt)}`)
  } catch (error) {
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
    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: false,
        leaseId,
        cdpPort,
        devConsolePort,
        dataDir,
        tempDir,
        error: report.error,
        durationMs: Date.now() - startedAt,
      })
    }
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
  }
}

async function runOuter() {
  const startedAt = Date.now()
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const skipBuild = process.argv.includes(SKIP_BUILD_FLAG)
  const binaries = ensureHostBinaries(root, { skipBuild })
  const before = captureGitStatus(root)
  const resultFile = createRunResultFile('fast-window-host-silent')
  try {
    console.log(`[verify-host-silent] 仓库根：${root}`)
    console.log(`[verify-host-silent] 宿主：${binaries.fastWindowExe}`)
    console.log(`[verify-host-silent] fw-dev：${binaries.fwDevExe}`)

    const result = runEucliInst(
      [
        'run', '--repo', root, '--manifest', MANIFEST_PATH,
        '--ttl', '600',
        '--var', `host_binary=${binaries.fastWindowExe}`,
        '--', process.execPath, SCRIPT_PATH, MANAGED_FLAG,
      ],
      {
        cwd: root,
        env: { ...process.env, [RESULT_ENV]: resultFile, [FW_DEV_BIN_ENV]: binaries.fwDevExe },
        timeoutMs: 900_000,
      },
    )
    const inner = fs.existsSync(resultFile) ? readRunResult(resultFile) : null
    if (result.status !== 0) {
      throw new VerificationError(
        `eucli-inst run 失败（退出码 ${result.status ?? 'null'}）${inner?.error ? `：${inner.error}` : ''}`,
      )
    }
    if (!inner || inner.ok !== true) {
      throw new VerificationError('内层验证未留下成功结果')
    }
    pass('eucli-inst run exit', '0')

    for (const [label, port] of [['cdp', inner.cdpPort], ['dev console', inner.devConsolePort]]) {
      if (!(await waitForPortClosed(port, { timeoutMs: 15_000 }))) {
        throw new VerificationError(`租约回收后 ${label} 端口仍在监听：${port}`)
      }
      pass('lease port closed', `${label}=${port}`)
    }

    const ledger = assertLeaseReleased(inner.leaseId)
    pass('lease released', `leaseId=${inner.leaseId} otherActiveLeases=${ledger.remaining}`)

    const leftovers = processesMentioning(inner.tempDir)
    if (leftovers.length > 0) {
      throw new VerificationError(`租约目录仍被进程占用/引用：${JSON.stringify(leftovers)}`)
    }
    pass('process tree reclaimed', 'no process references lease temp')

    const after = captureGitStatus(root)
    assertGitStatusUnchanged(before, after, '真实静默宿主运行')
    pass('source tree untouched', 'git status identical')

    console.log(`ALL PASS | verify-host-silent | 总耗时 ${formatDuration(startedAt)}`)
  } finally {
    removeRunResult(resultFile)
  }
}

async function main() {
  const managed = process.argv.includes(MANAGED_FLAG)
  const startedAt = Date.now()
  if (managed) {
    await verifyInsideLease(startedAt)
    return
  }
  await runOuter()
}

main().catch(error => {
  fail('verify-host-silent', error)
  process.exitCode = 1
})
