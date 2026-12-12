// 浏览器直连档的 `@tauri-apps/api/event` 适配层：没有宿主事件总线，订阅恒为空操作。
// 返回一个可调用的解除函数，保证界面卸载路径与真实宿主完全一致。

export type UnlistenFn = () => void

export type Event<T> = {
  event: string
  id: number
  payload: T
}

export function listen<T>(
  _event: string,
  _handler: (event: Event<T>) => void,
): Promise<UnlistenFn> {
  return Promise.resolve(() => undefined)
}
