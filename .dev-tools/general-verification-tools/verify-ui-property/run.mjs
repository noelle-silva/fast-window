#!/usr/bin/env node
/**
 * verify-ui-property：CDP 固定种子 UI 状态机探索原子（仓内自隔离会话）。
 *
 * 在 localinst 临时隔离会话内拉起受控 Vite 开发服务，用无头 Chromium/Edge 经原生 CDP
 * 执行 N 步确定性伪随机 UI 操作序列（mulberry32(seed)），每一步核验根容器非空、
 * 导航锚点完好且全程 0 console.error / 0 未捕获 pageerror；结束后核验端口关闭、
 * 哨兵主目录全空与源码工作区零改动。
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
  clickByAriaLabel,
  clickByText,
  collectDiagnostics,
  evaluate,
  fetchJson,
  launchHeadlessBrowser,
  navigate,
  resolveBrowserExecutable,
  setInputByAriaLabel,
  sleep,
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
const DEFAULT_SEED = 20261212
const DEFAULT_STEPS = 30
const MAX_STEPS = 200
const SEED_LIMIT = 0xffff_ffff
const STEP_SETTLE_MS = 140
const VIEW_TARGETS = [
  { label: '设置', title: '设置' },
  { label: '应用商店', title: '应用商店' },
  { label: '后台管理', title: '后台管理' },
]
const SETTINGS_TABS = ['常规', '外观', '数据', '插件管理', '应用注册', '快捷键', 'WebView', '关于']
const SEARCH_CORPUS = [
  '',
  'ledger',
  'Browser',
  'demo',
  '🕵️',
  '浏览器',
  '   ',
  '__proto__',
  'constructor',
  '..\\..\\path',
  '<script>alert(1)</script>',
  'x'.repeat(180),
  'no-such-app-xyz',
]

const USAGE = `用法：node run.mjs [选项]

选项：
  --seed <整数>   固定伪随机种子（默认 ${DEFAULT_SEED}）
  --steps <步数>  探索步数，1-${MAX_STEPS}（默认 ${DEFAULT_STEPS}）
  -h, --help      显示本帮助

说明：
  在仓内自隔离会话内用无头浏览器执行固定种子的 UI 状态机探索，
  每步核验根容器非空、无白屏，全程 0 console.error / 0 pageerror。
  证据写入会话证据目录的 ui-property-report.json。`

function parseIntegerOption(raw, { name, min, max }) {
  if (!/^\d+$/.test(raw)) throw new VerificationError(`${name} 需要非负整数：${raw}`)
  const value = Number(raw)
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new VerificationError(`${name} 必须在 ${min}-${max} 之间：${raw}`)
  }
  return value
}

function parseArgs(argv) {
  const options = { seed: DEFAULT_SEED, steps: DEFAULT_STEPS, help: false }
  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index]
    if (token === '-h' || token === '--help') {
      options.help = true
      continue
    }
    if (token === '--seed' || token === '--steps') {
      const raw = argv[index + 1]
      if (raw === undefined) throw new VerificationError(`${token} 后面需要跟一个整数`)
      index += 1
      const value = parseIntegerOption(raw, {
        name: token,
        min: token === '--seed' ? 0 : 1,
        max: token === '--seed' ? SEED_LIMIT : MAX_STEPS,
      })
      if (token === '--seed') options.seed = value
      else options.steps = value
      continue
    }
    throw new VerificationError(`未知参数：${token}`)
  }
  return options
}

/** 确定性伪随机源：同一个种子在任何机器上都生成同一条动作序列。 */
function mulberry32(seed) {
  let state = seed >>> 0
  return () => {
    state = (state + 0x6d2b79f5) | 0
    let value = state
    value = Math.imul(value ^ (value >>> 15), value | 1)
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61)
    return ((value ^ (value >>> 14)) >>> 0) / 4_294_967_296
  }
}

function pick(list, random) {
  if (list.length === 0) throw new VerificationError('探索动作在空候选集合上取随机项')
  return list[Math.floor(random() * list.length) % list.length]
}

function weightedPick(entries, random) {
  const total = entries.reduce((sum, entry) => sum + entry.weight, 0)
  let cursor = random() * total
  for (const entry of entries) {
    cursor -= entry.weight
    if (cursor < 0) return entry.action
  }
  return entries[entries.length - 1].action
}

const INSPECT_EXPRESSION = `(() => {
  const root = document.querySelector('#root')
  const text = (document.body && document.body.innerText ? document.body.innerText : '').trim()
  return {
    readyState: document.readyState,
    hasRoot: !!root,
    rootChildren: root ? root.childElementCount : 0,
    rootHeight: root ? Math.round(root.getBoundingClientRect().height) : 0,
    textLength: text.length,
    textSample: text.slice(0, 120),
    hasSearch: !!document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]'),
    searchValue: (document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]') || {}).value || '',
    hasBack: !!document.querySelector('[aria-label="返回"]'),
    hasDialog: !!document.querySelector('[role="dialog"]'),
    dialogTitle: ((document.querySelector('[role="dialog"] h2') || {}).textContent || '').trim(),
    tabLabels: Array.from(document.querySelectorAll('[role="tab"]'))
      .map(node => (node.textContent || '').trim())
      .filter(Boolean),
    activeTab: ((document.querySelector('[role="tab"][aria-selected="true"]') || {}).textContent || '').trim(),
    itemIds: Array.from(document.querySelectorAll('[data-plugin-id]'))
      .map(node => node.getAttribute('data-plugin-id'))
      .filter(Boolean),
    hasEmptyState: text.includes('没有找到应用或插件'),
  }
})()`

async function inspect(connection) {
  return evaluate(connection, INSPECT_EXPRESSION)
}

function describeView(state) {
  if (state.hasDialog) return `dialog:${state.dialogTitle || 'unknown'}`
  if (state.hasBack) return state.activeTab ? `view:tab=${state.activeTab}` : 'view'
  if (state.hasSearch) return 'home'
  return 'unknown'
}

function assertHealthy(state, phase) {
  if (state.readyState !== 'complete') {
    throw new VerificationError(`${phase}：页面未完成加载（readyState=${state.readyState}）`)
  }
  if (!state.hasRoot || state.rootChildren < 1) {
    throw new VerificationError(`${phase}：根容器缺失或为空`)
  }
  if (state.rootHeight < 1) {
    throw new VerificationError(`${phase}：根容器高度为 0，疑似白屏`)
  }
  if (state.textLength < 1) {
    throw new VerificationError(`${phase}：页面无可见文本，疑似白屏`)
  }
  if (!state.hasSearch && !state.hasBack && !state.hasDialog) {
    throw new VerificationError(`${phase}：缺少导航锚点（搜索框/返回/对话框），疑似界面崩溃`)
  }
}

function assertCleanDiagnostics(diagnostics, phase) {
  if (diagnostics.consoleErrors.length > 0) {
    throw new VerificationError(`${phase}：存在 console.error：\n${diagnostics.consoleErrors.join('\n')}`)
  }
  if (diagnostics.pageErrors.length > 0) {
    throw new VerificationError(`${phase}：存在未捕获 pageerror：\n${JSON.stringify(diagnostics.pageErrors, null, 2)}`)
  }
}

async function pressEscape(connection) {
  // 两类 Escape 监听分别挂在不同的 React 子树上：
  //   - MUI 对话框把焦点移到自己的 portal（document.body 下），键盘事件必须从焦点元素派发才能命中 Modal；
  //   - 宿主视图的 Shell 监听挂在 #root，普通背景下 activeElement 是 body，需要直接从 #root 派发。
  await evaluate(connection, `(() => {
    const root = document.querySelector('#root')
    const active = document.activeElement
    const hasFocus = active && active !== document.body && active !== document.documentElement
    // 无焦点时从 #root 的第一个子元素派发：它才是 React 组件树的根节点，
    // 直接派发到 #root 容器不会经过子节点上的 onKeyDown。
    const target = hasFocus ? active : ((root && root.firstElementChild) || root || document.body)
    target.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape',
      code: 'Escape',
      bubbles: true,
      cancelable: true,
    }))
    return true
  })()`)
}

async function clickItemById(connection, itemId) {
  const clicked = await evaluate(connection, `(() => {
    const node = Array.from(document.querySelectorAll('[data-plugin-id]'))
      .find(candidate => candidate.getAttribute('data-plugin-id') === ${JSON.stringify(itemId)})
    if (!node) return false
    node.click()
    return true
  })()`)
  if (clicked !== true) throw new VerificationError(`列表项已消失：${itemId}`)
}

async function waitForHome(connection, timeoutMs = 10_000) {
  await waitForExpression(connection, `!!document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]')`, {
    timeoutMs,
    description: '回到宿主主页',
  })
}

async function returnHome(connection) {
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const state = await inspect(connection)
    if (state.hasDialog) {
      await pressEscape(connection)
      await sleep(STEP_SETTLE_MS)
      continue
    }
    if (state.hasBack) {
      await pressEscape(connection)
      await sleep(STEP_SETTLE_MS)
      continue
    }
    if (state.hasSearch) return state
    await pressEscape(connection)
    await sleep(STEP_SETTLE_MS)
  }
  throw new VerificationError('探索结束后无法回到宿主主页')
}

async function openView(connection, target) {
  await clickByAriaLabel(connection, target.label)
  await waitForExpression(
    connection,
    `!!document.querySelector('[aria-label="返回"]') && (document.body.innerText || '').includes(${JSON.stringify(target.title)})`,
    { timeoutMs: 10_000, description: `打开${target.label}` },
  )
}

async function selectSettingsTab(connection, tab) {
  await clickByText(connection, '[role="tab"]', tab)
  await waitForExpression(
    connection,
    `((document.querySelector('[role="tab"][aria-selected="true"]') || {}).textContent || '').trim() === ${JSON.stringify(tab)}`,
    { timeoutMs: 10_000, description: `切到设置页签 ${tab}` },
  )
}

function buildActionTable(context) {
  return {
    async searchHome(connection, state, random) {
      if (!state.hasSearch) await returnHome(connection)
      const query = pick(SEARCH_CORPUS, random)
      const before = await inspect(connection)
      await setInputByAriaLabel(connection, SEARCH_LABEL, query)
      await waitForExpression(
        connection,
        `document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]').value === ${JSON.stringify(query)}`,
        { timeoutMs: 10_000, description: '搜索输入框接收查询文本' },
      )
      await sleep(STEP_SETTLE_MS)
      const after = await inspect(connection)
      const baseline = new Set(context.homeItemIds)
      for (const itemId of after.itemIds) {
        if (!baseline.has(itemId)) {
          throw new VerificationError(`搜索 ${JSON.stringify(query)} 后出现基线之外的条目：${itemId}`)
        }
      }
      if (query.trim() !== '' && after.itemIds.length === 0 && !after.hasEmptyState) {
        throw new VerificationError(`搜索 ${JSON.stringify(query)} 无结果时未展示空状态`)
      }
      return `query=${JSON.stringify(query)} items=${after.itemIds.length}`
    },

    async clearSearch(connection, state) {
      if (!state.hasSearch) await returnHome(connection)
      await setInputByAriaLabel(connection, SEARCH_LABEL, '')
      await waitForExpression(
        connection,
        `document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]').value === ''`,
        { timeoutMs: 10_000, description: '清空搜索输入' },
      )
      await sleep(STEP_SETTLE_MS)
      const after = await inspect(connection)
      if (after.itemIds.length !== context.homeItemIds.length) {
        throw new VerificationError(
          `清空搜索后条目数量未恢复：${after.itemIds.length} != ${context.homeItemIds.length}`,
        )
      }
      return `items=${after.itemIds.length}`
    },

    async openView(connection, state, random) {
      if (!state.hasSearch) await returnHome(connection)
      const target = pick(VIEW_TARGETS, random)
      await openView(connection, target)
      return `view=${target.label}`
    },

    async openRegistration(connection, state) {
      if (!state.hasSearch) await returnHome(connection)
      await openView(connection, VIEW_TARGETS[0])
      await selectSettingsTab(connection, '应用注册')
      await sleep(STEP_SETTLE_MS)
      const text = await evaluate(connection, 'document.body.innerText || ""')
      if (!text.includes('Browser Direct Demo')) {
        throw new VerificationError('应用注册面板未展示已注册应用 Browser Direct Demo')
      }
      return 'view=设置/tab=应用注册'
    },

    async settingsTab(connection, state, random) {
      if (!state.hasBack || state.tabLabels.length === 0) {
        throw new VerificationError('设置页签动作要求当前处于带页签的子视图')
      }
      const knownTabs = state.tabLabels.filter(label => SETTINGS_TABS.includes(label))
      const tab = pick(knownTabs.length > 0 ? knownTabs : state.tabLabels, random)
      await selectSettingsTab(connection, tab)
      await sleep(STEP_SETTLE_MS)
      return `tab=${tab}`
    },

    async clickEntry(connection, state, random) {
      if (!state.hasSearch) await returnHome(connection)
      const current = await inspect(connection)
      if (current.itemIds.length === 0) {
        await setInputByAriaLabel(connection, SEARCH_LABEL, '')
        await sleep(STEP_SETTLE_MS)
        return 'no-visible-items'
      }
      const itemId = pick(current.itemIds, random)
      await clickItemById(connection, itemId)
      await sleep(STEP_SETTLE_MS * 2)
      return `item=${itemId}`
    },

    async openImportDialog(connection, state) {
      if (!state.hasSearch) await returnHome(connection)
      await clickByAriaLabel(connection, '导入插件')
      await waitForExpression(connection, `!!document.querySelector('[role="dialog"]')`, {
        timeoutMs: 10_000,
        description: '导入插件对话框打开',
      })
      await sleep(STEP_SETTLE_MS)
      const after = await inspect(connection)
      if (!after.dialogTitle.includes('导入插件')) {
        throw new VerificationError(`对话框标题不是导入插件：${after.dialogTitle}`)
      }
      return 'dialog=导入插件'
    },

    async closeDialog(connection) {
      await pressEscape(connection)
      await waitForExpression(connection, `!document.querySelector('[role="dialog"]')`, {
        timeoutMs: 10_000,
        description: 'ESC 关闭对话框',
      })
      await sleep(STEP_SETTLE_MS)
      return 'dialog=closed'
    },

    async escape(connection) {
      await pressEscape(connection)
      await sleep(STEP_SETTLE_MS)
      return 'escape'
    },

    async back(connection) {
      await clickByAriaLabel(connection, '返回')
      await waitForHome(connection)
      return 'back=home'
    },

    async refresh(connection, state) {
      if (!state.hasSearch) await returnHome(connection)
      if (state.searchValue !== '') {
        await setInputByAriaLabel(connection, SEARCH_LABEL, '')
        await sleep(STEP_SETTLE_MS)
      }
      await clickByAriaLabel(connection, '刷新')
      await sleep(STEP_SETTLE_MS * 2)
      const after = await inspect(connection)
      if (after.itemIds.length !== context.homeItemIds.length) {
        throw new VerificationError(
          `刷新后条目数量变化：${after.itemIds.length} != ${context.homeItemIds.length}`,
        )
      }
      return `items=${after.itemIds.length}`
    },
  }
}

function chooseAction(state, random) {
  if (state.hasDialog) return 'closeDialog'
  if (state.hasBack) {
    if (state.tabLabels.length > 0) {
      return weightedPick(
        [
          { action: 'settingsTab', weight: 3 },
          { action: 'escape', weight: 1 },
          { action: 'back', weight: 1 },
        ],
        random,
      )
    }
    return weightedPick(
      [
        { action: 'back', weight: 1 },
        { action: 'escape', weight: 1 },
      ],
      random,
    )
  }
  return weightedPick(
    [
      { action: 'searchHome', weight: 3 },
      { action: 'clearSearch', weight: 1 },
      { action: 'openView', weight: 3 },
      { action: 'openRegistration', weight: 1 },
      { action: 'clickEntry', weight: 2 },
      { action: 'openImportDialog', weight: 1 },
      { action: 'refresh', weight: 1 },
    ],
    random,
  )
}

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

async function runVerification(startedAt, options) {
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const executablePath = resolveBrowserExecutable()
  if (!executablePath) {
    throw new VerificationError('未找到 Chromium/Edge；可用 FAST_WINDOW_CDP_BROWSER 指定')
  }

  const session = createSession('fast-window-ui-property', { repoRoot: root })
  const random = mulberry32(options.seed)
  let browser = null
  let connection = null
  let diagnostics = null
  let keepOnFailure = false
  const report = {
    seed: options.seed,
    stepsRequested: options.steps,
    stepsExecuted: 0,
    seedAlgorithm: 'mulberry32',
    sessionId: session.id,
    port: null,
    browser: executablePath,
    startedAt: new Date().toISOString(),
    actions: [],
    consoleErrors: [],
    consoleWarnings: [],
    pageErrors: [],
  }
  try {
    console.log(`[verify-ui-property] 仓库根：${root}（seed=${options.seed} steps=${options.steps}）`)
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
    pass('dev server metadata', `mode=${metadata.mode} port=${port} seed=${options.seed} steps=${options.steps}`)

    browser = await launchHeadlessBrowser({
      executablePath,
      profileDir: path.join(session.tempDir, 'browser-profile'),
    })
    const targets = await waitForPageTarget(browser.port, { timeoutMs: 20_000 })
    connection = await attachPageTarget(targets[0])
    diagnostics = collectDiagnostics(connection)

    await navigate(connection, baseUrl, { timeoutMs: 30_000 })
    await waitForHome(connection, 30_000)
    const initial = await inspect(connection)
    assertHealthy(initial, '初始主页')
    if (initial.itemIds.length < 3) {
      throw new VerificationError(`主页条目数量不足：${initial.itemIds.length}`)
    }
    const context = { homeItemIds: initial.itemIds.slice() }
    pass('home baseline', `items=${context.homeItemIds.length}`)

    const actions = buildActionTable(context)
    for (let step = 1; step <= options.steps; step += 1) {
      const before = await inspect(connection)
      assertHealthy(before, `步骤 ${step} 执行前`)
      assertCleanDiagnostics(diagnostics, `步骤 ${step} 执行前`)

      const action = chooseAction(before, random)
      const handler = actions[action]
      if (!handler) throw new VerificationError(`未知探索动作：${action}`)
      const detail = await handler(connection, before, random)
      await sleep(STEP_SETTLE_MS)

      const after = await inspect(connection)
      assertHealthy(after, `步骤 ${step}（${action}）`)
      assertCleanDiagnostics(diagnostics, `步骤 ${step}（${action}）`)
      report.actions.push({
        step,
        action,
        detail,
        view: describeView(after),
        items: after.itemIds.length,
      })
      report.stepsExecuted = step
      pass(`step ${step}/${options.steps}`, `${action} | ${detail} | view=${report.actions[step - 1].view}`)
    }

    const finalHome = await returnHome(connection)
    assertHealthy(finalHome, '探索收尾主页')
    await setInputByAriaLabel(connection, SEARCH_LABEL, '')
    await waitForExpression(
      connection,
      `document.querySelector('input[aria-label=${JSON.stringify(SEARCH_LABEL)}]').value === ''`,
      { timeoutMs: 10_000, description: '收尾清空搜索' },
    )

    report.finalView = describeView(await inspect(connection))
    report.consoleErrors = diagnostics.consoleErrors.slice()
    report.consoleWarnings = diagnostics.consoleWarnings.slice()
    report.pageErrors = diagnostics.pageErrors.slice()
    if (report.consoleErrors.length > 0) {
      throw new VerificationError(`存在 console.error：\n${report.consoleErrors.join('\n')}`)
    }
    if (report.pageErrors.length > 0) {
      throw new VerificationError(`存在未捕获 pageerror：\n${JSON.stringify(report.pageErrors, null, 2)}`)
    }
    pass(
      'console cleanliness',
      `console.error=0 pageerror=0 warning=${report.consoleWarnings.length}`,
    )

    diagnostics.dispose()
    diagnostics = null
    connection.close()
    connection = null
    await browser.close()
    browser = null

    await session.stopAll()
    await session.assertTrackedPortsClosed()
    pass('port closed', `port=${report.port}`)

    session.assertSentinelClean('verify-ui-property')
    pass('sentinel home clean', 'HOME/XDG/USERPROFILE/APPDATA/LOCALAPPDATA empty')

    session.assertWorkspaceClean('verify-ui-property')
    pass('source tree untouched', 'git status identical')

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(session.evidenceDir, 'ui-property-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    console.log(
      `ALL PASS | verify-ui-property | 总耗时 ${formatDuration(startedAt)} | seed=${options.seed} steps=${options.steps}`,
    )
  } catch (error) {
    keepOnFailure = true
    report.finishedAt = new Date().toISOString()
    report.error = String(error?.message || error)
    if (diagnostics) {
      report.consoleErrors = diagnostics.consoleErrors.slice()
      report.consoleWarnings = diagnostics.consoleWarnings.slice()
      report.pageErrors = diagnostics.pageErrors.slice()
    }
    writeEvidence(session.evidenceDir, 'ui-property-report.json', report)
    throw error
  } finally {
    diagnostics?.dispose()
    connection?.close()
    if (browser) await browser.close()
    await session.close({ keepDir: keepOnFailure, verifyPorts: false })
  }
}

async function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    console.error(`[verify-ui-property] 参数错误：${error?.message || error}`)
    console.error(USAGE)
    process.exitCode = 2
    return
  }
  if (options.help) {
    console.log(USAGE)
    return
  }
  await runVerification(Date.now(), options)
}

main().catch((error) => {
  fail('verify-ui-property', error)
  process.exitCode = 1
})
