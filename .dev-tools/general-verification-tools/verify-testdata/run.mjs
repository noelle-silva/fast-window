#!/usr/bin/env node
/**
 * verify-testdata：测试数据生成器契约 + 真实宿主装载 + 故障负向验证原子（仓内自隔离会话）。
 *
 * 在 localinst 临时隔离会话内按需编译并拉起真实 fast-window.exe 与 fwin.exe：
 *   - 生成器契约自检：list、4 预设、确定性、防重追加、标记重建与全部非法路径拒收；
 *   - 向隔离 dataDir 追加 showcase，真实宿主经 fwin apps 与 WebView2 界面读取全部固化应用；
 *   - faults 产出的坏包逐个走真实 fwin register，必须明确拒收且注册表 SHA256 零篡改；
 *   - 结束后核验端口关闭、进程退净、哨兵主目录全空与源码工作区零改动。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import os from 'node:os'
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
import {
  SHOWCASE_COUNT,
  assertShowcaseListed,
  buildRegisterNegativeCases,
  fileShaOrNull,
  findAncestorManifest,
  isWithin,
  normalizePath,
  normalizeText,
  parseVerifyArgs,
  readFileOrNull,
  sampleHasTraversalMember,
  sha256,
} from './lib/invariants.mjs'
import { verifyGeneratorContract } from './lib/generator-contract.mjs'
import { generateJson } from './lib/generator-cli.mjs'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const SCRIPT_DIR = path.dirname(SCRIPT_PATH)
const SEARCH_LABEL = '搜索应用或插件'

const USAGE = `用法：node .dev-tools/general-verification-tools/verify-testdata/run.mjs [--skip-build]

前置条件：已执行 pnpm install、Windows + MSVC 工具链。
--skip-build 复用现有 fast-window.exe / fwin.exe。`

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
          `document.readyState === 'complete' && !!document.querySelector('input[aria-label="${SEARCH_LABEL}"]')`,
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

async function reloadPage(connection, { timeoutMs = 20_000 } = {}) {
  let cleanup = () => {}
  const loaded = new Promise((resolve, reject) => {
    const off = connection.on('Page.loadEventFired', () => {
      cleanup()
      resolve()
    })
    const timer = setTimeout(() => {
      cleanup()
      reject(new VerificationError(`页面重载超时（${timeoutMs}ms）`))
    }, timeoutMs)
    cleanup = () => {
      off()
      clearTimeout(timer)
    }
  })
  try {
    await connection.send('Page.reload', { ignoreCache: true }, { timeoutMs })
  } catch (error) {
    cleanup()
    throw error
  }
  await loaded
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

function combinedOutput(result) {
  return `${result.stderr}${result.stdout}`
}

function readRegistry(dataDir) {
  const registryPath = path.join(dataDir, 'data', '__app', 'storage', 'registeredApps.json')
  const raw = readFileOrNull(registryPath)
  if (!raw) throw new VerificationError(`登记表未落盘：${registryPath}`)
  let records
  try {
    records = JSON.parse(raw.toString('utf8'))
  } catch (error) {
    throw new VerificationError(`登记表不是合法 JSON：${error.message}`)
  }
  if (!Array.isArray(records) || records.length === 0) {
    throw new VerificationError('登记表为空，showcase 未写入任何应用')
  }
  return { registryPath, records, raw }
}

/**
 * 宿主刚启动时主窗口可能处于创建/隐藏的瞬态；有界等待进程树归零可见窗口，
 * 超时仍非零则如实失败。这里等的是「进入静默」这一可观测状态，不是吞掉错误。
 */
async function waitForSilentWindows(pids, { timeoutMs = 20_000 } = {}) {
  const deadline = Date.now() + timeoutMs
  let visible = []
  while (Date.now() < deadline) {
    visible = visibleHostWindowsForPids(pids)
    if (visible.length === 0) return visible
    await sleep(250)
  }
  throw new VerificationError(`宿主进程树存在可见顶层窗口：${JSON.stringify(visible)}`)
}

function assertProcessTreeIsolated(launchInfo, repoRoot, dataDir) {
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
  if (!webviews.some(entry => normalizeText(entry.commandLine).includes(normalizeText(dataDir)))) {
    throw new VerificationError('没有 WebView2 进程使用租约数据目录')
  }
  pass('process tree isolated', `processes=${tree.length} webview2=${webviews.length}`)
  return tree
}

async function runVerification(startedAt, options) {
  const repoRoot = assertRepoRoot(SCRIPT_DIR)
  assertNodeModules(repoRoot)
  const binaries = ensureHostBinaries(repoRoot, { skipBuild: options.skipBuild })
  console.log(`[verify-testdata] 仓库根：${repoRoot}`)
  console.log(`[verify-testdata] 宿主：${binaries.fastWindowExe}`)
  console.log(`[verify-testdata] fwin：${binaries.fwDevExe}`)

  const session = createSession('fast-window-testdata', { repoRoot })
  const instance = `testdata-${process.pid}-${Date.now().toString(36)}`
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
    contract: null,
    showcase: null,
    faults: null,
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

    await waitFor(
      async () => {
        try {
          const targets = await listPageTargets(cdpPort, { timeoutMs: 2_000 })
          return targets.length > 0
        } catch {
          return false
        }
      },
      { timeoutMs: 30_000, intervalMs: 250, description: '宿主 WebView2 CDP 页面目标就绪' },
    )

    report.processTree = assertProcessTreeIsolated(launchInfo, repoRoot, dataDir)
    report.steps.push({ step: 'process-tree', status: 'pass' })

    const treePids = new Set(report.processTree.map(entry => entry.pid))
    const visible = await waitForSilentWindows(treePids)
    const allVisible = listVisibleTopLevelWindows()
    pass('silent windows', `treeVisible=0 globalVisible=${allVisible.length}`)
    report.globalVisibleWindows = allVisible
    report.treeVisibleWindows = visible
    report.steps.push({ step: 'silent-windows', status: 'pass' })

    await waitFor(
      () => fs.existsSync(path.join(dataDir, 'data')) && fs.existsSync(path.join(dataDir, 'webview2')),
      { timeoutMs: 15_000, description: '租约内 data/ 与 webview2/ 落盘' },
    )
    for (const forbidden of ['data', 'webview2', 'webview2-dev-console']) {
      if (fs.existsSync(path.join(repoRoot, forbidden))) {
        throw new VerificationError(`源码仓根出现了运行期目录：${forbidden}`)
      }
    }
    pass('data isolation', `dataDir=${dataDir}`)
    report.steps.push({ step: 'data-isolation', status: 'pass' })

    report.contract = verifyGeneratorContract(repoRoot, tempDir)
    report.steps.push({ step: 'generator-contract', status: 'pass' })

    const appJsonPath = path.join(dataDir, 'data', '__app', 'app.json')
    const registryBefore = fileShaOrNull(path.join(dataDir, 'data', '__app', 'storage', 'registeredApps.json'))

    const showcaseSummary = generateJson(
      repoRoot,
      ['generate', '--out', dataDir, '--preset', 'showcase', '--append', '--json'],
      'showcase 装入租约 dataDir',
    )
    if (showcaseSummary.appsAdded !== SHOWCASE_COUNT || showcaseSummary.mode !== 'append') {
      throw new VerificationError(`showcase 装入结果不符合预期：${JSON.stringify(showcaseSummary)}`)
    }
    const { registryPath, records, raw: registryRaw } = readRegistry(dataDir)
    for (const record of records) {
      if (!isWithin(dataDir, record.path)) {
        throw new VerificationError(`登记记录指向租约目录之外：${record.path}`)
      }
      if (!fs.existsSync(record.path)) {
        throw new VerificationError(`登记记录指向的占位 exe 不存在：${record.path}`)
      }
    }
    const appJsonAfter = JSON.parse(fs.readFileSync(appJsonPath, 'utf8'))
    if (appJsonAfter.mainWindowFocusMode !== 'normal') {
      throw new VerificationError(`宿主偏好未合入 app.json：${JSON.stringify(appJsonAfter)}`)
    }
    if (!appJsonAfter.mainWindowBounds) {
      throw new VerificationError('追加生成覆盖了宿主启动时写入的 mainWindowBounds')
    }
    pass('showcase generated', `apps=${records.length} registry=${path.basename(registryPath)}`)
    report.showcase = {
      summary: showcaseSummary,
      records: records.length,
      registryBefore,
      registryAfter: sha256(registryRaw),
    }
    report.steps.push({ step: 'showcase-generated', status: 'pass' })

    const healthResult = runFwDev(fwDevBinary, devConsolePort, ['health'])
    if (healthResult.status !== 0 || !healthResult.stdout.includes('Fast Window 控制服务在线')) {
      throw new VerificationError(
        `fw-dev health 失败（exit=${healthResult.status}）\nstdout:\n${healthResult.stdout}\nstderr:\n${healthResult.stderr}`,
      )
    }
    const appsResult = runFwDev(fwDevBinary, devConsolePort, ['apps'])
    if (appsResult.status !== 0) {
      throw new VerificationError(
        `fw-dev apps 失败（exit=${appsResult.status}）\nstdout:\n${appsResult.stdout}\nstderr:\n${appsResult.stderr}`,
      )
    }
    assertShowcaseListed(appsResult.stdout, records)
    pass('fw-dev apps', `count=${records.length} names=ok ids=ok`)
    report.fwDev = { health: healthResult.stdout.trim(), apps: appsResult.stdout.trim() }
    report.steps.push({ step: 'fw-dev-apps', status: 'pass' })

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
    console.log(`[verify-testdata] attached CDP target: ${attached.target.url}`)

    await reloadPage(connection)
    await waitForExpression(
      connection,
      `document.readyState === 'complete' && !!document.querySelector('input[aria-label="${SEARCH_LABEL}"]')`,
      { timeoutMs: 20_000, intervalMs: 150, description: '重载后的宿主主界面' },
    )
    await waitForExpression(
      connection,
      `document.body.innerText.includes(${JSON.stringify(records[0].name)})`,
      { timeoutMs: 20_000, intervalMs: 150, description: `界面展示固化应用 ${records[0].name}` },
    )
    const bodyText = await evaluate(connection, 'document.body.innerText')
    for (const record of records) {
      if (!bodyText.includes(record.name)) {
        throw new VerificationError(`界面未展示固化应用名称：${record.name}`)
      }
    }
    pass('webview2 showcase', `title=${title} apps=${records.length}`)
    report.steps.push({ step: 'webview2-showcase', status: 'pass' })

    const appJsonBeforeFaults = fileShaOrNull(appJsonPath)
    const registryBeforeFaults = fileShaOrNull(registryPath)
    // 故障样本必须放在「祖先链上没有 fw-app.json」的独立临时目录里，
    // 防止向上搜索清单元数据时误命中外层包目录的 fw-app.json。
    const faultsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'fw-verify-testdata-faults-'))
    let negativeCases = []
    try {
      const ancestorManifest = findAncestorManifest(faultsDir)
      if (ancestorManifest) {
        throw new VerificationError(`故障样本目录的祖先存在 fw-app.json，无法构成缺失清单样本：${ancestorManifest}`)
      }
      generateJson(repoRoot, ['generate', '--out', faultsDir, '--preset', 'faults', '--json'], '故障样本生成')
      if (fileShaOrNull(appJsonPath) !== appJsonBeforeFaults) {
        throw new VerificationError('生成 faults 样本改动了租约 dataDir 的 app.json')
      }
      if (fileShaOrNull(registryPath) !== registryBeforeFaults) {
        throw new VerificationError('生成 faults 样本改动了租约注册表')
      }

      const traversalZip = fs.readFileSync(
        path.join(faultsDir, 'corrupt-packages', 'path-traversal', 'path-traversal.zip'),
      )
      if (!sampleHasTraversalMember(traversalZip)) {
        throw new VerificationError('路径穿越 zip 样本缺少 ../escaped-traversal.txt 成员')
      }

      const registryHashBefore = fileShaOrNull(registryPath)
      for (const testCase of buildRegisterNegativeCases(faultsDir)) {
        const result = runFwDev(fwDevBinary, devConsolePort, ['register', testCase.path])
        const output = combinedOutput(result)
        if (result.status === 0) {
          throw new VerificationError(`坏包未被拒收：${testCase.label}\n${output}`)
        }
        if (!output.includes(testCase.expected)) {
          throw new VerificationError(
            `坏包拒收原因不符合预期：${testCase.label}（缺少「${testCase.expected}」）\n${output}`,
          )
        }
        if (fileShaOrNull(registryPath) !== registryHashBefore) {
          throw new VerificationError(`负向注册破坏了既有注册表：${testCase.label}`)
        }
        negativeCases.push({ label: testCase.label, status: result.status, output: output.trim() })
      }
      pass('negative register', `cases=${negativeCases.length} registrySha256=unchanged`)
      report.faults = {
        directory: faultsDir,
        cleaned: true,
        traversalZipHasTraversalMember: true,
        registryShaBefore: registryHashBefore,
        registryShaAfter: fileShaOrNull(registryPath),
        negativeCases,
      }
      report.steps.push({ step: 'negative-register', status: 'pass' })
    } finally {
      fs.rmSync(faultsDir, { recursive: true, force: true })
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

    session.assertSentinelClean('verify-testdata')
    pass('sentinel home clean', 'HOME/XDG/APPDATA/LOCALAPPDATA empty')

    session.assertWorkspaceClean('verify-testdata')
    pass('source tree untouched', 'git status identical')

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(evidenceDir, 'testdata-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    console.log(`ALL PASS | verify-testdata | 总耗时 ${formatDuration(startedAt)}`)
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
    writeEvidence(evidenceDir, 'testdata-report.json', report)
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
    await session.close({ keepDir: keepOnFailure, verifyPorts: false })
  }
}

async function main() {
  const options = parseVerifyArgs(process.argv.slice(2))
  if (options.help) {
    console.log(USAGE)
    return
  }
  await runVerification(Date.now(), options)
}

const invokedDirectly = process.argv[1] !== undefined
  && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (invokedDirectly) {
  main().catch(error => {
    fail('verify-testdata', error)
    process.exitCode = 1
  })
}
