// 浏览器直连档的 `@tauri-apps/api/webviewWindow` 适配层。
// 页面按窗口 label 分流主界面与 Dev 控制台；直连档只有主界面这一份。

export class WebviewWindow {
  label: string

  constructor(label: string) {
    this.label = label
  }

  static getCurrent(): WebviewWindow {
    return new WebviewWindow('main')
  }
}
