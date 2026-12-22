/**
 * 验证运行期公共设施：仓库根断言、Git 快照对比、证据落盘与日志格式化。
 *
 * 与仓内零依赖底座 `.dev-tools/common/localinst/` 协作，不依赖任何外部租约服务。
 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'

export class VerificationError extends Error {
  constructor(message) {
    super(message)
    this.name = 'VerificationError'
  }
}

export function isFile(candidate) {
  try {
    return fs.statSync(candidate).isFile()
  } catch {
    return false
  }
}

export function isDirectory(candidate) {
  try {
    return fs.statSync(candidate).isDirectory()
  } catch {
    return false
  }
}

/** 从入口脚本所在目录向上找仓库根：以双 Rust crate 与 package.json 同时存在为准。 */
export function findRepoRoot(startPath) {
  let current = path.resolve(startPath)
  if (isFile(current)) current = path.dirname(current)
  for (;;) {
    if (
      isFile(path.join(current, 'package.json'))
      && isFile(path.join(current, 'src-tauri', 'Cargo.toml'))
      && isFile(path.join(current, 'fastwindow-cli', 'Cargo.toml'))
    ) {
      return current
    }
    const parent = path.dirname(current)
    if (parent === current) break
    current = parent
  }
  throw new VerificationError(`无法从 ${startPath} 向上定位 fast-window 仓库根`)
}

export function assertRepoRoot(root) {
  const resolved = findRepoRoot(root)
  let manifest
  try {
    manifest = JSON.parse(fs.readFileSync(path.join(resolved, 'package.json'), 'utf8'))
  } catch (error) {
    throw new VerificationError(`package.json 不是合法 JSON：${error.message}`)
  }
  if (manifest?.name !== 'fast-window') {
    throw new VerificationError(`仓库根 package.json 的 name 不是 fast-window：${manifest?.name}`)
  }
  return resolved
}

export function assertNodeModules(root) {
  const viteBin = path.join(root, 'node_modules', 'vite', 'package.json')
  if (!isFile(viteBin)) {
    throw new VerificationError('缺少前端依赖：请先在仓库根执行 pnpm install')
  }
}

export function captureGitStatus(root) {
  const result = spawnSync('git', ['status', '--porcelain=v1'], {
    cwd: root,
    encoding: 'utf8',
    windowsHide: true,
  })
  if (result.error) throw new VerificationError(`无法执行 git status：${result.error.message}`)
  if (result.status !== 0) {
    throw new VerificationError(`git status 失败：${String(result.stderr || '').trim()}`)
  }
  return result.stdout.replace(/\r\n/g, '\n')
}

export function assertGitStatusUnchanged(before, after, phase) {
  if (before === after) return
  const describe = (text) => (text.trim() ? text.trim() : '(clean)')
  throw new VerificationError(
    `${phase}前后源码工作区状态不一致\n--- before ---\n${describe(before)}\n--- after ---\n${describe(after)}`,
  )
}

export function writeEvidence(directory, filename, payload) {
  if (!directory) return null
  try {
    fs.mkdirSync(directory, { recursive: true })
    const filePath = path.join(directory, filename)
    fs.writeFileSync(filePath, `${JSON.stringify(payload, null, 2)}\n`, 'utf8')
    return filePath
  } catch (error) {
    console.warn(`[verify] 证据写入失败：${error.message}`)
    return null
  }
}

export function formatDuration(startedAt) {
  const elapsed = Date.now() - startedAt
  if (elapsed < 1_000) return `${elapsed}ms`
  return `${(elapsed / 1_000).toFixed(2)}s`
}

export function pass(label, details = '') {
  console.log(`PASS | ${label}${details ? ` | ${details}` : ''}`)
}

export function fail(label, error) {
  console.error(`FAIL | ${label}`)
  console.error(String(error?.stack || error?.message || error || '未知错误'))
}
