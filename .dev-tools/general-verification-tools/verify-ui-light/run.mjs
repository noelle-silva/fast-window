#!/usr/bin/env node
/**
 * verify-ui-light：基于仓内自隔离会话的轻量界面直连档验证原子。
 *
 * 在 localinst 临时隔离会话内拉起受控 Vite 开发服务（端口与缓存目录全部隔离），
 * 用无头 Chromium/Edge 经原生 CDP 验证宿主现役界面链路；
 * 结束后核验端口关闭、哨兵主目录全空与源码工作区零改动。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import {
  createSession,
  reserveLoopbackPort,
  waitForCondition,
} from '../../common/localinst/index.mjs'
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
const SEARCH_LABEL = '搜索应用或插件'

async function fetchMetadata(baseUrl, harness) {
  return waitForCondition(
    'Vite browser-direct 元数据端点',
    async () => {
      if (harness.exited()) {
        throw new VerificationError(`dev-web-harness 提前退出：\n${harness.stderr() || harness.stdout()}`)
      }
      try {
        const payload = await fetchJson(new URL('/__fast_window_dev_endpoint', baseUrl).toString(), {
          timeoutMs: 3_000,
        })
        if (payload?.mode !== 'browser-direct') {
          throw new VerificationError(`元数据端点未报告 browser-direct：${JSON.stringify(payload)}`)
        }
        return payload
      } catch (error) {
        if (error instanceof VerificationError) throw error
        return null
      }
    },
    { timeoutMs: 60_000, intervalMs: 200 },
  )
}

async function runVerification(startedAt) {
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const executablePath = resolveBrowserExecutable()
  if (!executablePath) {
    throw new VerificationError('未找到 Chromium/Edge；可用 FAST_WINDOW_CDP_BROWSER 指定')
  }

  const session = createSession('fast-window-ui-light', { repoRoot: root })
  let browser = null
  let connection = null
  let diagnostics = null
  let keepOnFailure = false
  const report = {
    sessionId: session.id,
    port: null,
    browser: executablePath,
    startedAt: new Date().toISOString(),
    steps: [],
    consoleErrors: [],
    consoleWarnings: [],
    pageErrors: [],
  }

  try {
    console.log(`[verify-ui-light] 仓库根：${root}`)
    const port = session.trackPort(await reserveLoopbackPort())
    const baseUrl = `http://127.0.0.1:${port}/`
    report.port = port

    const harness = session.spawn(
      'dev-web-harness',
      process.execPath,
      [
        path.join(root, 'scripts', 'dev-web-harness.mjs'),
        '--port',
        String(port),
        '--vite-cache-dir',
        path.join(session.tempDir, 'vite-cache'),
      ],
      {
        cwd: root,
        env: session.isolatedEnv({ FAST_WINDOW_BROWSER_DIRECT: '1' }),
      },
    )

    const metadata = await fetchMetadata(baseUrl, harness)
    pass('dev server metadata', `mode=${metadata.mode} port=${port}`)

    browser = await launchHeadlessBrowser({
      executablePath,
      profileDir: path.join(session.tempDir, 'browser-profile'),
    })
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

    diagnostics.dispose()
    diagnostics = null
    connection.close()
    connection = null
    await browser.close()
    browser = null

    await session.stopAll()
    await session.assertTrackedPortsClosed()
    pass('port closed', `port=${port}`)

    session.assertSentinelClean('verify-ui-light')
    pass('sentinel home clean', 'HOME/XDG/USERPROFILE/APPDATA/LOCALAPPDATA empty')

    session.assertWorkspaceClean('verify-ui-light')
    pass('source tree untouched', 'git status identical')

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(session.evidenceDir, 'ui-light-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    console.log(`ALL PASS | verify-ui-light | 总耗时 ${formatDuration(startedAt)}`)
  } catch (error) {
    keepOnFailure = true
    report.finishedAt = new Date().toISOString()
    report.error = String(error?.message || error)
    if (diagnostics) {
      report.consoleErrors = diagnostics.consoleErrors.slice()
      report.consoleWarnings = diagnostics.consoleWarnings.slice()
      report.pageErrors = diagnostics.pageErrors.slice()
    }
    writeEvidence(session.evidenceDir, 'ui-light-report.json', report)
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
    if (browser) await browser.close()
    await session.close({ keepDir: keepOnFailure, verifyPorts: false })
  }
}

runVerification(Date.now()).catch((error) => {
  fail('verify-ui-light', error)
  process.exitCode = 1
})
