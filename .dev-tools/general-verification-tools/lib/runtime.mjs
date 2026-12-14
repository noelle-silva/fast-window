/**
 * 验证运行期公共设施：仓库根断言、Git 快照对比、eucli-inst 租约核验、
 * 跨租约结果文件与证据落盘。
 *
 * 「跨租约结果文件」只放在操作系统临时目录：外层需要在内层租约回收后
 * 继续检查端口与进程，但绝不能为此往源码树写任何东西。
 */
import { spawnSync } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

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
  const describe = text => text.trim() ? text.trim() : '(clean)'
  throw new VerificationError(
    `${phase}前后源码工作区状态不一致\n--- before ---\n${describe(before)}\n--- after ---\n${describe(after)}`,
  )
}

function resolveEucliInstCommand() {
  const explicit = process.env.EUCLI_INST_BIN
  if (explicit && fs.existsSync(explicit)) return explicit
  return process.platform === 'win32' ? 'eucli-inst.exe' : 'eucli-inst'
}

export function runEucliInst(args, { cwd, env = process.env, stdio = 'inherit', timeoutMs = 0 } = {}) {
  const result = spawnSync(resolveEucliInstCommand(), args, {
    cwd,
    env,
    stdio,
    encoding: stdio === 'inherit' ? undefined : 'utf8',
    windowsHide: true,
    timeout: timeoutMs || undefined,
  })
  if (result.error) throw new VerificationError(`无法执行 eucli-inst：${result.error.message}`)
  return result
}

export function readLeaseLedger() {
  const result = runEucliInst(['ls', '--json'], { stdio: 'pipe' })
  if (result.status !== 0) {
    throw new VerificationError(`eucli-inst ls 失败：${String(result.stderr || '').trim()}`)
  }
  let payload
  try {
    payload = JSON.parse(String(result.stdout || '').trim())
  } catch (error) {
    throw new VerificationError(`eucli-inst ls 输出不是合法 JSON：${error.message}`)
  }
  if (payload?.ok !== true || !Array.isArray(payload.data)) {
    throw new VerificationError(`eucli-inst ls 返回了非预期结构：${JSON.stringify(payload)}`)
  }
  return payload.data
}

export function pingEucliInst() {
  const result = runEucliInst(['ping', '--json'], { stdio: 'pipe' })
  if (result.status !== 0) {
    throw new VerificationError(`eucli-inst ping 失败：${String(result.stderr || '').trim()}`)
  }
  let payload
  try {
    payload = JSON.parse(String(result.stdout || '').trim())
  } catch (error) {
    throw new VerificationError(`eucli-inst ping 输出不是合法 JSON：${error.message}`)
  }
  if (payload?.ok !== true || !payload.data) {
    throw new VerificationError(`eucli-inst ping 返回了非预期结构：${JSON.stringify(payload)}`)
  }
  return payload.data
}

/**
 * 断言「本次租约」已经回收。
 *
 * 不能要求全局台账为空：同一台机器上可能并行运行其它项目/分支的 eucli-inst 租约。
 * 验证器只对自己申请的租约负责，其余租约如实报告数量，不越权干预。
 */
export function assertLeaseReleased(leaseId) {
  if (!leaseId) throw new VerificationError('缺少本次运行的租约 ID')
  const leases = readLeaseLedger()
  const leaked = leases.find(lease => lease.leaseId === leaseId)
  if (leaked) {
    throw new VerificationError(`本次租约未回收：${JSON.stringify(leaked)}`)
  }
  return { remaining: leases.length }
}

/** 全量空台账断言：只用于需要显式确认整机空闲的场景。 */
export function assertNoActiveLeases() {
  const leases = readLeaseLedger()
  if (leases.length > 0) {
    throw new VerificationError(`eucli-inst 仍有活跃租约：${JSON.stringify(leases)}`)
  }
  const ping = pingEucliInst()
  if (ping.activeLeases !== 0) {
    throw new VerificationError(`eucli-inst ping 报告活跃租约为 ${ping.activeLeases}`)
  }
  return ping
}

export function createRunResultFile(prefix) {
  const name = `${prefix}-${process.pid}-${crypto.randomBytes(6).toString('hex')}.json`
  return path.join(os.tmpdir(), name)
}

export function writeRunResult(filePath, payload) {
  fs.writeFileSync(filePath, JSON.stringify(payload, null, 2), 'utf8')
}

export function readRunResult(filePath) {
  if (!isFile(filePath)) {
    throw new VerificationError(`缺少内层运行结果文件：${filePath}`)
  }
  try {
    return JSON.parse(fs.readFileSync(filePath, 'utf8'))
  } catch (error) {
    throw new VerificationError(`内层运行结果不是合法 JSON：${error.message}`)
  }
}

export function removeRunResult(filePath) {
  try {
    fs.rmSync(filePath, { force: true })
  } catch {
    // 临时文件清理失败不应掩盖真正的验证结论
  }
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

/**
 * 统一失败出口：打印可复核的错误堆栈。
 *
 * 只负责呈现，不再抛出：调用方在顶层 catch 中设置退出码即可，
 * 避免「catch 处理器再次抛出」制造第二条 unhandledRejection 噪声。
 */
export function fail(label, error) {
  console.error(`FAIL | ${label}`)
  console.error(String(error?.stack || error?.message || error || '未知错误'))
}
