#!/usr/bin/env node
/**
 * verify-ui-property：CDP 固定种子 UI 状态机探索原子。
 *
 * 外层（默认）：
 *   1. 断言仓库根、前端依赖；
 *   2. `eucli-inst run --manifest launch/eucli-inst-ui.toml` 把内层探索器放进
 *      隔离租约执行（Vite 由清单托管，端口/缓存目录全部来自租约）；
 *   3. 租约回收后核验端口关闭、租约归零、源码工作区前后一致。
 *
 * 内层（--managed）：
 *   用无头 Chromium/Edge 经原生 CDP 执行 N 步确定性伪随机 UI 操作序列
 *   （mulberry32(seed)）：主页搜索、列表项点击、设置/商店/能力登记簿/后台页切换、
 *   应用注册面板、导入对话框开合与 ESC 收口。每一步后断言：
 *     1. 根容器存在且非空白；
 *     2. 页面仍有导航锚点（搜索框 / 返回按钮 / 对话框），无白屏崩溃；
 *     3. 全程 0 console.error、0 未捕获 pageerror。
 *   探索结束把种子与完整动作序列写入租约证据 `ui-property-report.json`。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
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
const DEFAULT_SEED = 20261212
const DEFAULT_STEPS = 30
const MAX_STEPS = 200
const SEED_LIMIT = 0xffff_ffff
const STEP_SETTLE_MS = 140
const VIEW_TARGETS = [
  { label: '设置', title: '设置' },
  { label: '应用商店', title: '应用商店' },
  { label: '能力登记簿', title: '能力登记簿' },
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
  在 eucli-inst 隔离租约内用无头浏览器执行固定种子的 UI 状态机探索，
  每步核验根容器非空、无白屏，全程 0 console.error / 0 pageerror。
  证据写入租约证据目录的 ui-property-report.json。`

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

function parseIntegerOption(raw, { name, min, max }) {
  if (!/^\d+$/.test(raw)) throw new VerificationError(`${name} 需要非负整数：${raw}`)
  const value = Number(raw)
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new VerificationError(`${name} 必须在 ${min}-${max} 之间：${raw}`)
  }
  return value
}

function parseArgs(argv) {
  const options = { seed: DEFAULT_SEED, steps: DEFAULT_STEPS, help: false, managed: false }
  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index]
    if (token === MANAGED_FLAG) {
      options.managed = true
      continue
    }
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

async function fetchMetadata(baseUrl) {
  const payload = await fetchJson(new URL('/__fast_window_dev_endpoint', baseUrl).toString(), {
    timeoutMs: 5_000,
  })
  if (payload?.mode !== 'browser-direct') {
    throw new VerificationError(`元数据端点未报告 browser-direct：${JSON.stringify(payload)}`)
  }
  return payload
}

async function verifyInsideLease(startedAt, options) {
  const port = readPort('EUCLI_INST_PORT_WEB')
  const leaseId = requireEnv('EUCLI_INST_LEASE_ID')
  const tempDir = requireEnv('EUCLI_INST_TEMP_DIR')
  const evidenceDir = String(process.env.EUCLI_INST_EVIDENCE_DIR || '').trim()
  const resultFile = String(process.env[RESULT_ENV] || '').trim()
  const baseUrl = `http://127.0.0.1:${port}/`
  const random = mulberry32(options.seed)

  if (resultFile) {
    writeRunResult(resultFile, {
      phase: 'started',
      leaseId,
      port,
      seed: options.seed,
      steps: options.steps,
      startedAt: new Date().toISOString(),
    })
  }

  const executablePath = resolveBrowserExecutable()
  if (!executablePath) {
    throw new VerificationError('未找到 Chromium/Edge；可用 FAST_WINDOW_CDP_BROWSER 指定')
  }
  const metadata = await fetchMetadata(baseUrl)
  pass('dev server metadata', `mode=${metadata.mode} port=${port} seed=${options.seed} steps=${options.steps}`)

  const browser = await launchHeadlessBrowser({
    executablePath,
    profileDir: path.join(tempDir, 'browser-profile'),
  })
  let connection = null
  let diagnostics = null
  const report = {
    seed: options.seed,
    stepsRequested: options.steps,
    stepsExecuted: 0,
    seedAlgorithm: 'mulberry32',
    leaseId,
    port,
    browser: executablePath,
    startedAt: new Date().toISOString(),
    actions: [],
    consoleErrors: [],
    consoleWarnings: [],
    pageErrors: [],
  }
  try {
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

    report.finishedAt = new Date().toISOString()
    report.durationMs = Date.now() - startedAt
    const evidencePath = writeEvidence(evidenceDir, 'ui-property-report.json', report)
    if (evidencePath) pass('evidence written', evidencePath)

    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: true,
        leaseId,
        port,
        seed: options.seed,
        steps: options.steps,
        actions: report.actions.length,
        durationMs: report.durationMs,
        consoleErrors: 0,
        pageErrors: 0,
      })
    }
    console.log(
      `ALL PASS | verify-ui-property | seed=${options.seed} steps=${options.steps} 内层耗时 ${formatDuration(startedAt)}`,
    )
  } catch (error) {
    report.finishedAt = new Date().toISOString()
    report.error = String(error?.message || error)
    if (diagnostics) {
      report.consoleErrors = diagnostics.consoleErrors.slice()
      report.consoleWarnings = diagnostics.consoleWarnings.slice()
      report.pageErrors = diagnostics.pageErrors.slice()
    }
    writeEvidence(evidenceDir, 'ui-property-report.json', report)
    if (resultFile) {
      writeRunResult(resultFile, {
        phase: 'finished',
        ok: false,
        leaseId,
        port,
        seed: options.seed,
        steps: options.steps,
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

async function runOuter(options) {
  const startedAt = Date.now()
  const root = assertRepoRoot(path.dirname(SCRIPT_PATH))
  assertNodeModules(root)
  const before = captureGitStatus(root)
  const resultFile = createRunResultFile('fast-window-ui-property')
  try {
    console.log(`[verify-ui-property] 仓库根：${root}`)
    console.log(
      `[verify-ui-property] 启动 eucli-inst 租约：${MANIFEST_PATH}（seed=${options.seed} steps=${options.steps}）`,
    )
    const result = runEucliInst(
      [
        'run',
        '--repo',
        root,
        '--manifest',
        MANIFEST_PATH,
        '--ttl',
        '300',
        '--',
        process.execPath,
        SCRIPT_PATH,
        MANAGED_FLAG,
        '--seed',
        String(options.seed),
        '--steps',
        String(options.steps),
      ],
      {
        cwd: root,
        env: { ...process.env, [RESULT_ENV]: resultFile },
        timeoutMs: 600_000,
      },
    )
    const inner = readOrNull(resultFile)
    if (result.status !== 0) {
      throw new VerificationError(
        `eucli-inst run 失败（退出码 ${result.status ?? 'null'}）${inner?.error ? `：${inner.error}` : ''}`,
      )
    }
    if (!inner || inner.ok !== true) {
      throw new VerificationError('内层探索未留下成功结果')
    }
    if (inner.seed !== options.seed || inner.steps !== options.steps) {
      throw new VerificationError(
        `内层种子/步数与请求不一致：seed=${inner.seed} steps=${inner.steps}`,
      )
    }
    pass('eucli-inst run exit', `0 | seed=${inner.seed} steps=${inner.steps} actions=${inner.actions}`)

    if (!(await waitForPortClosed(inner.port, { timeoutMs: 15_000 }))) {
      throw new VerificationError(`租约回收后 Vite 端口仍在监听：${inner.port}`)
    }
    pass('lease port closed', `port=${inner.port}`)

    const ledger = assertLeaseReleased(inner.leaseId)
    pass('lease released', `leaseId=${inner.leaseId} otherActiveLeases=${ledger.remaining}`)

    const after = captureGitStatus(root)
    assertGitStatusUnchanged(before, after, 'UI 属性探索运行')
    pass('source tree untouched', 'git status identical')

    console.log(
      `ALL PASS | verify-ui-property | 总耗时 ${formatDuration(startedAt)} | seed=${options.seed} steps=${options.steps}`,
    )
  } finally {
    removeRunResult(resultFile)
  }
}

function readOrNull(filePath) {
  try {
    return readRunResult(filePath)
  } catch {
    return null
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
  if (options.managed) {
    await verifyInsideLease(Date.now(), options)
    return
  }
  await runOuter(options)
}

main().catch(error => {
  fail('verify-ui-property', error)
  process.exitCode = 1
})
