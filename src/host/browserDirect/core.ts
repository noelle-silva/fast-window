// 浏览器直连档的 `@tauri-apps/api/core` 适配层。
//
// 只在 `FAST_WINDOW_BROWSER_DIRECT=1` 的 Vite 开发服务里被别名加载；
// 正常 Tauri 开发与生产构建完全不会引用本文件。

import { mockInvoke } from './mockHost'

export type InvokeArgs = Record<string, unknown> | undefined

export function invoke<T>(command: string, args?: InvokeArgs): Promise<T> {
  return mockInvoke(command, args) as Promise<T>
}

/** 与 Tauri 的约定一致：协议 + 主机名 + 编码后的路径。 */
export function convertFileSrc(path: string, protocol = 'asset'): string {
  return `http://${protocol}.localhost/${encodeURIComponent(path)}`
}

/**
 * 插件网关会构造 `Channel` 并通过 `invoke` 传入。
 * 直连档没有真实通道，保留最小可构造形状即可。
 */
export class Channel<T = unknown> {
  onmessage: ((message: T) => void) | null = null
}
