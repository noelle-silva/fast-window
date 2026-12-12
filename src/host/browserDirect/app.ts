// 浏览器直连档的 `@tauri-apps/api/app` 适配层。
// 版本号只用于界面展示，显式标注直连身份，避免与真实宿主版本混淆。

const BROWSER_DIRECT_VERSION = '0.0.0-browser-direct'

export function getVersion(): Promise<string> {
  return Promise.resolve(BROWSER_DIRECT_VERSION)
}

export function getName(): Promise<string> {
  return Promise.resolve('Fast Window (browser-direct)')
}
