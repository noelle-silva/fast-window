/**
 * eucli-testdata CLI 调用层：把进程调用、退出码语义与 JSON 解析收在一处。
 *
 * 验证器只通过公开 CLI 驱动生成器，不导入其内部实现。
 */
import path from 'node:path'
import process from 'node:process'
import { spawnSync } from 'node:child_process'

import { VerificationError } from '../../lib/runtime.mjs'

const GENERATOR_CLI = '.dev-tools/eucli-testdata/cli.mjs'

export function invokeGenerator(repoRoot, args, { timeoutMs = 120_000 } = {}) {
  const result = spawnSync(process.execPath, [path.join(repoRoot, GENERATOR_CLI), ...args], {
    cwd: repoRoot,
    encoding: 'utf8',
    windowsHide: true,
    timeout: timeoutMs,
  })
  if (result.error) throw new VerificationError(`无法执行 eucli-testdata：${result.error.message}`)
  return {
    status: result.status,
    stdout: String(result.stdout || ''),
    stderr: String(result.stderr || ''),
  }
}

export function generatorSuccess(repoRoot, args, label) {
  const result = invokeGenerator(repoRoot, args)
  if (result.status !== 0) {
    throw new VerificationError(
      `${label} 失败（exit=${result.status}）\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`,
    )
  }
  return result
}

export function generatorRejected(repoRoot, args, label) {
  const result = invokeGenerator(repoRoot, args)
  if (result.status !== 2) {
    throw new VerificationError(
      `${label} 未按预期返回退出码 2（实际 ${result.status}）\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`,
    )
  }
  return result
}

export function generateJson(repoRoot, args, label) {
  const result = generatorSuccess(repoRoot, args, label)
  try {
    return JSON.parse(result.stdout)
  } catch (error) {
    throw new VerificationError(`${label} 输出不是合法 JSON：${error.message}\n${result.stdout}`)
  }
}
