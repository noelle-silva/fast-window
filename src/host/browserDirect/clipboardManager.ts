// 浏览器直连档的 `@tauri-apps/plugin-clipboard-manager` 适配层。
//
// 页面可以请求系统剪贴板，但直连档没有 Tauri 权限通道；
// 明确拒绝而不是返回空图，让调用方如实看到「当前环境不支持」。

export function readImage(): Promise<never> {
  return Promise.reject(new Error('[browser-direct] 浏览器直连档不支持读取剪贴板图片'))
}
