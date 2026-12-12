// 浏览器直连档的 `@tauri-apps/plugin-global-shortcut` 适配层。
// 普通页面无法注册系统级快捷键；注册动作按空操作处理，查询恒为未注册。

export function register(_shortcut: string, _handler?: () => void): Promise<void> {
  return Promise.resolve()
}

export function unregister(_shortcut: string): Promise<void> {
  return Promise.resolve()
}

export function unregisterAll(): Promise<void> {
  return Promise.resolve()
}

export function isRegistered(_shortcut: string): Promise<boolean> {
  return Promise.resolve(false)
}
