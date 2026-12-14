#!/usr/bin/env node
/**
 * verify-ui-light：基于 eucli-inst 租约的轻量界面直连档验证原子。
 *
 * 外层（默认）：
 *   1. 断言仓库根、前端依赖与 Git 快照；
 *   2. `eucli-inst run --manifest launch/eucli-inst-ui.toml` 把内层验证器
 *      放进隔离租约执行（Vite 由清单托管，端口/缓存目录全部来自租约）；
 *   3. 租约回收后核验端口关闭、租约归零、源码工作区前后一致。
 *
 * 内层（--managed）：
 *   用无头 Chromium/Edge 经原生 CDP 验证宿主现役界面链路：
 *   主页应用与快捷入口搜索 → 设置/外观/应用注册 → 应用商店；
 *   全程采集 console.error 与未捕获 pageerror，必须为 0。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import {
  attachPageTarget,
  bodyText,
  clickByAriaLabel,
  clickByText,
  collectDiagnostics,
  countBySelector,
  fetchJson,
  launchHeadlessBrowser,
  navigate,
  resolveBrowserExecutable,
  setInputByAriaLabel,
  waitForExpression,
  waitForPageTarget,
} from '../lib/cdp.mjs'
import { waitForPortClosed } from '../lib/process-probe.mjs'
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
const MANIFEST_PATH = 'launch/eucli-inst-ui.toml'
const RESULT_ENV = 'FAST_WINDOW_VERIFY_RESULT_FILE'
const MANAGED_FLAG = '--managed'
const SEARCH_LABEL = '搜索应用或插件'

function requireEnv(name) {
  const value = String(process.env[name] || '').trim()
  if (!value) throw new VerificationError(`缺少租约环境变量 ${name}`)
  return value
}

function readPort(name) {
  const raw = requireEnv(name)
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new VerificationError(`${name} 不是合法端口：${raw}`)
  }
  return port
}

async function fetchMetadata(baseUrl) {
  const payload = await fetchJson(new URL('/__fast_window_dev_endpoint', baseUrl).toString(), {
    timeoutMs: 5_000,
  })
  if (payload?.mode !== 'browser-direct') {
    throw new VerificationError(`元数据端点未报告 browser-direct：${JSON.stringify(payload)}`)
  }
  return payload
}

async function verifyInsideLease(startedAt) {
  const port = readPort('EUCLI_INST_PORT_WEB')
  const leaseId = requireEnv('EUCLI_INST_LEASE_ID')
  const tempDir = requireEnv('EUCLI_INST_TEMP_DIR')
  const evidenceDir = String(process.env.EUCLI_INST_EVIDENCE_DIR || '').trim()
  const resultFile = String(process.env[RESULT_ENV] || '').trim()
  const baseUrl = `http://127.0.0.1:${port}/`

  if (resultFile) writeRunResult(resultFile, { phase: 'started', leaseId, port, startedAt: new Date().toISOString() })

  const executablePath = resolveBrowserExecutable()
  if (!executablePath) {
    throw new VerificationError('未找到 Chromium/Edge；可用 FAST_WINDOW_CDP_BROWSER 指定')
  }
  const metadata = await fetchMetadata(baseUrl)
  pass('dev server metadata', `mode=${metadata.mode} port=${port}`)

  const browser = await launchHeadlessBrowser({
    executablePath,
    profileDir: path.join(tempDir, 'browser-profile'),
  })
  let connection = null
  let diagnostics = null
  const report = {
    leaseId,
    port,
    browser: executablePath,
    startedAt: new Date().toISOString(),
    steps: [],
    consoleErrors: [],
    consoleWarnings: [],
    pageErrors: [],
  }
  try {
    const targets = await waitForPageTarget(browser.port, { timeoutMs: 20_000 })
    connection = await attachPageTarget(targets[0])
    diagnostics = collectDiagnostics(connection)

    await navigate(connection, baseUrl, { timeoutMs: 30_000 })
    await waitForExpression(connection, `!!document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]')`, {
      timeoutMs: 30_000,
      description: '宿主主页搜索框挂载',
    })
    pass('home mount', 'search input ready')
    report.steps.push({ step: 'home-mount', status: 'pass' })

    const initialText = await bodyText(connection)
    if (!initialText.includes('Browser Direct Demo') || !initialText.includes('Browser Direct Ledger')) {
      throw new VerificationError(`主页未展示预期的已注册应用：${initialText.slice(0, 400)}`)
    }
    const initialItems = await countBySelector(connection, '[data-plugin-id]')
    if (initialItems !== 3) {
      throw new VerificationError(`主页应仅展示两个应用和一个快捷入口，实际有 ${initialItems} 项`)
    }
    if (await countBySelector(connection, '[aria-label="能力登记簿"], [data-plugin-id^="app-capability:"]')) {
      throw new VerificationError('主页仍显示宿主能力消费入口')
    }
    pass('home app entries', `items=${initialItems}`)
    report.steps.push({ step: 'home-entries', status: 'pass', items: initialItems })

    await setInputByAriaLabel(connection, SEARCH_LABEL, 'ledger')
    await waitForExpression(
      connection,
      `document.querySelectorAll('[data-plugin-id]').length === 1
        && (document.body.innerText || '').includes('Browser Direct Ledger')`,
      { timeoutMs: 10_000, description: '搜索过滤到 Ledger' },
    )
    pass('home search filter', 'query=ledger items=1')

    await setInputByAriaLabel(connection, SEARCH_LABEL, '打开主面板')
    await waitForExpression(
      connection,
      `document.querySelectorAll('[data-plugin-id]').length === 1
        && !!document.querySelector('[data-plugin-id="app-shortcut:browser-direct-demo:open"]')`,
      { timeoutMs: 10_000, description: '搜索过滤到已登记的快捷入口' },
    )
    pass('home shortcut search', 'shortcut=open items=1')
    report.steps.push({ step: 'shortcut-search', status: 'pass' })

    await setInputByAriaLabel(connection, SEARCH_LABEL, '')
    await waitForExpression(connection, `document.querySelectorAll('[data-plugin-id]').length === ${initialItems}`, {
      timeoutMs: 10_000,
      description: '清空搜索恢复列表',
    })
    report.steps.push({ step: 'search-filter', status: 'pass' })

    await clickByAriaLabel(connection, '设置')
    await waitForExpression(connection, `(document.body.innerText || '').includes('开机自启')`, {
      timeoutMs: 10_000,
      description: '设置页常规面板',
    })
    pass('settings view', 'general panel visible')

    await clickByText(connection, '[role="tab"]', '外观')
    await waitForExpression(connection, `(document.body.innerText || '').includes('壁纸背景（主窗口）')`, {
      timeoutMs: 10_000,
      description: '设置外观面板',
    })
    pass('settings appearance view', 'wallpaper panel visible')

    await clickByText(connection, '[role="tab"]', '应用注册')
    await waitForExpression(
      connection,
      `(document.body.innerText || '').includes('管理可由 Fast Window 启动和唤醒的 v5 独立应用。')`,
      { timeoutMs: 10_000, description: '应用注册面板' },
    )
    const registrationText = await bodyText(connection)
    if (!registrationText.includes('Browser Direct Demo')) {
      throw new VerificationError('应用注册面板未展示已注册应用列表')
    }
    pass('settings app registration view', 'registered apps listed')

    await clickByAriaLabel(connection, '编辑 Browser Direct Demo')
    await waitForExpression(
      connection,
      `!!document.querySelector('[data-testid="app-registration-save-btn"]')
        && !document.querySelector('[data-testid="app-registration-unsaved-dot"]')`,
      { timeoutMs: 10_000, description: '选中应用后保存按钮无未保存黄点' },
    )
    await setInputByAriaLabel(connection, '应用名称', 'Browser Direct Demo Edited')
    await waitForExpression(
      connection,
      `!!document.querySelector('[data-testid="app-registration-unsaved-dot"]')
        && document.querySelector('[data-testid="app-registration-save-btn"]')?.getAttribute('data-unsaved-changes') === 'true'`,
      { timeoutMs: 10_000, description: '修改名称后保存按钮出现未保存黄点' },
    )
    await setInputByAriaLabel(connection, '应用名称', 'Browser Direct Demo')
    await waitForExpression(
      connection,
      `!document.querySelector('[data-testid="app-registration-unsaved-dot"]')
        && document.querySelector('[data-testid="app-registration-save-btn"]')?.getAttribute('data-unsaved-changes') === 'false'`,
      { timeoutMs: 10_000, description: '改回原值后未保存黄点消失' },
    )
    pass('settings app registration unsaved dot', 'clean -> dirty -> clean')
    report.steps.push({ step: 'settings-views', status: 'pass' })

    await clickByAriaLabel(connection, '返回')
    await waitForExpression(connection, `!!document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]')`, {
      timeoutMs: 10_000,
      description: '返回主页',
    })

    await clickByAriaLabel(connection, '应用商店')
    await waitForExpression(connection, `(document.body.innerText || '').includes('应用商店')`, {
      timeoutMs: 10_000,
      description: '应用商店视图',
    })
    pass('store view', 'header visible')
    report.steps.push({ step: 'store-view', status: 'pass' })

    await clickByAriaLabel(connection, '返回')
    await waitForExpression(connection, `!!document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]')`, {
      timeoutMs: 10_000,
      description: '从商店返回主页',
    })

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
    const evidencePath = writeEvidence(evidenceDir, 'ui-light-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: true,
        leaseId,
        port,
        durationMs: report.durationMs,
        consoleErrors: 0,
        pageErrors: 0,
      })
    }
    console.log(`ALL PASS | verify-ui-light | 内层耗时 ${formatDuration(startedAt)}`)
  } catch (error) {
    report.finishedAt = new Date().toISOString()
    report.error = String(error?.message || error)
    if (diagnostics) {
      report.consoleErrors = diagnostics.consoleErrors.slice()
      report.consoleWarnings = diagnostics.consoleWarnings.slice()
      report.pageErrors = diagnostics.pageErrors.slice()
    }
    writeEvidence(evidenceDir, 'ui-light-report.json', report)
    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: false,
        leaseId,
        port,
        error: report.error,
        durationMs: Date.now() - startedAt,
      })
    }
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
    await browser.close()
  }
}

async function runOuter() {
  const startedAt = Date.now()
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const before = captureGitStatus(root)
  const resultFile = createRunResultFile('fast-window-ui-light')
  try {
    console.log(`[verify-ui-light] 仓库根：${root}`)
    console.log(`[verify-ui-light] 启动 eucli-inst 租约：${MANIFEST_PATH}`)
    const result = runEucliInst(
      ['run', '--repo', root, '--manifest', MANIFEST_PATH, '--ttl', '300', '--', process.execPath, SCRIPT_PATH, MANAGED_FLAG],
      {
        cwd: root,
        env: { ...process.env, [RESULT_ENV]: resultFile },
        timeoutMs: 600_000,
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

    if (!(await waitForPortClosed(inner.port, { timeoutMs: 15_000 }))) {
      throw new VerificationError(`租约回收后 Vite 端口仍在监听：${inner.port}`)
    }
    pass('lease port closed', `port=${inner.port}`)

    const ledger = assertLeaseReleased(inner.leaseId)
    pass('lease released', `leaseId=${inner.leaseId} otherActiveLeases=${ledger.remaining}`)

    const after = captureGitStatus(root)
    assertGitStatusUnchanged(before, after, '轻量界面直连档运行')
    pass('source tree untouched', 'git status identical')

    console.log(`ALL PASS | verify-ui-light | 总耗时 ${formatDuration(startedAt)}`)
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
  fail('verify-ui-light', error)
  process.exitCode = 1
})
