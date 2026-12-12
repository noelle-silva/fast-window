// 浏览器直连档的 `@tauri-apps/api/window` 适配层。
//
// 直连档只有普通页面，没有系统窗口：label 固定为主窗口，
// 窗口动作以「已经生效」的空操作回应，避免界面把无窗口环境当成失败。

export type BrowserDirectWindow = {
  label: string
  hide: () => Promise<void>
  show: () => Promise<void>
  setFocus: () => Promise<void>
  startDragging: () => Promise<void>
  isVisible: () => Promise<boolean>
}

const CURRENT_WINDOW: BrowserDirectWindow = {
  label: 'main',
  hide: () => Promise.resolve(),
  show: () => Promise.resolve(),
  setFocus: () => Promise.resolve(),
  startDragging: () => Promise.resolve(),
  isVisible: () => Promise.resolve(true),
}

export function getCurrentWindow(): BrowserDirectWindow {
  return CURRENT_WINDOW
}
