// 浏览器直连档的宿主应答场景。
//
// 这里只提供「现役界面链路演练」所需的最小、确定性的只读事实：
// 主页应用条目、能力清单、宿主设置默认值与壁纸默认值。
// 任何未登记的命令都直接拒绝，绝不静默返回空值——
// 否则界面会把「没实现」伪装成「宿主说没有」，验证就失去意义。

type InvokeArgs = Record<string, unknown> | undefined
type InvokeHandler = (args: InvokeArgs) => Promise<unknown>

const REGISTERED_APPS = [
  {
    id: 'browser-direct-demo',
    name: 'Browser Direct Demo',
    icon: 'D',
    path: '/browser-direct/apps/browser-direct-demo/package/browser-direct-demo.exe',
    version: '1.2.3',
    appKind: 'desktop-app',
    displayMode: 'default',
    commands: [{ id: 'open', title: '打开主面板' }],
    autoStart: false,
  },
  {
    id: 'browser-direct-ledger',
    name: 'Browser Direct Ledger',
    icon: 'L',
    path: '/browser-direct/apps/browser-direct-ledger/package/browser-direct-ledger.exe',
    version: '0.4.0',
    appKind: 'desktop-app',
    displayMode: 'default',
    commands: [],
    autoStart: false,
  },
]

const DEFAULT_WALLPAPER = {
  enabled: false,
  opacity: 0.65,
  blur: 0,
  titlebarOpacity: 0.62,
  titlebarBlur: 12,
  filePath: null,
  rev: 0,
  items: [],
  activeId: null,
  view: { x: 50, y: 50, scale: 1 },
}

const CAPABILITIES: Record<string, Array<Record<string, unknown>>> = {
  'browser-direct-demo': [
    {
      id: 'export-report',
      title: '导出报告',
      description: '把当前工作区导出为报告文件。',
    },
  ],
}

function value(payload: unknown): Promise<unknown> {
  return Promise.resolve(payload)
}

function readStorageValue(args: InvokeArgs): Promise<unknown> {
  switch (args?.key) {
    case 'pluginBrowseLayout':
      return value('list')
    case 'registeredAppCapabilities':
      return value([])
    case 'hostAutoUpdateCheckEnabled':
      return value(false)
    default:
      return value(null)
  }
}

function storeAppStates(args: InvokeArgs): Promise<unknown> {
  const storeIds = args?.storeIds
  if (!Array.isArray(storeIds)) return value([])
  return value(
    storeIds
      .filter((id): id is string => typeof id === 'string' && id.trim() !== '')
      .map(id => ({ id, state: 'notInstalled' })),
  )
}

function capabilityList(): Promise<unknown> {
  return value({
    apps: Object.entries(CAPABILITIES).map(([appId, capabilities]) => ({ appId, capabilities })),
    errors: [],
  })
}

// 宿主提示在直连档回落为页面事件，让 Toast 与真实宿主保持同一条界面链路。
function dispatchToast(args: InvokeArgs): Promise<unknown> {
  const message = typeof args?.message === 'string' ? args.message.trim() : ''
  if (message) {
    window.dispatchEvent(new CustomEvent('fast-window:toast', { detail: { message } }))
  }
  return value(null)
}

const HANDLERS: Record<string, InvokeHandler> = {
  get_data_dir: () => value('/browser-direct/data'),
  get_plugins_dir: () => value('/browser-direct/plugins'),
  get_apps_dir: () => value('/browser-direct/apps'),
  list_plugins: () => value([]),
  get_plugin_icon_overrides: () => value({}),
  storage_get: readStorageValue,
  storage_set: () => value(null),
  storage_remove: () => value(null),
  app_registry_save: () => value(null),
  app_registry_add: () => value(null),
  app_registry_replace: () => value(null),
  app_registry_remove: () => value(null),
  app_registry_update: () => value(null),
  app_registry_load: () => value(REGISTERED_APPS),
  app_status_many: () => value({}),
  app_status: () => value({ running: false }),
  app_capability_list: capabilityList,
  app_capability_env_vars: () => value([]),
  app_store_task_list: () => value([]),
  app_store_task_start: () => value(null),
  app_store_task_cancel: () => value(null),
  app_store_task_dismiss: () => value(null),
  inspect_store_app_states: storeAppStates,
  get_wallpaper_settings: () => value(DEFAULT_WALLPAPER),
  get_wake_shortcut: () => value('control+alt+Space'),
  get_auto_start: () => value({ supported: false, enabled: false, scope: 'unsupported' }),
  get_main_window_focus_mode: () => value('autoHide'),
  get_main_window_mode_shortcut: () => value(''),
  get_webview_settings: () => value(null),
  app_icon_data_url: () => value(''),
  host_activate_plugin: () => value(null),
  host_toast: dispatchToast,
}

export function mockInvoke(command: string, args?: InvokeArgs): Promise<unknown> {
  const handler = HANDLERS[command]
  if (!handler) {
    return Promise.reject(new Error(`[browser-direct] 未登记的宿主命令：${command}`))
  }
  return handler(args)
}
