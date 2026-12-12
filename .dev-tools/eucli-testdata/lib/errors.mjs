/**
 * 生成器错误分类：错误出口只有两类，退出码语义与 CLI 约定一一对应。
 *
 * - UsageError：参数、预设、主题或输出路径不合法 → 退出码 2；
 * - RuntimeError：已通过参数与路径校验，但读写目标目录失败 → 退出码 1。
 */
export class UsageError extends Error {
  constructor(message) {
    super(message)
    this.name = 'UsageError'
  }
}

export class RuntimeError extends Error {
  constructor(message, options) {
    super(message, options)
    this.name = 'RuntimeError'
  }
}
