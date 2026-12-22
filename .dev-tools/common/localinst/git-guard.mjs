import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { canonicalPath } from './paths.mjs'

export const DEFAULT_FORBIDDEN_DIRS = ['data', 'webview2', 'webview2-dev-console']

export function assertRepoRoot(startDir) {
  let cursor = canonicalPath(startDir)
  for (;;) {
    if (
      fs.existsSync(path.join(cursor, 'package.json')) &&
      fs.existsSync(path.join(cursor, 'eucli-run.json'))
    ) {
      return cursor
    }
    const parent = path.dirname(cursor)
    if (parent === cursor) {
      throw new Error(`无法从 ${startDir} 向上定位仓库根目录（缺少 package.json 与 eucli-run.json）`)
    }
    cursor = parent
  }
}

export function captureGitStatus(repoRoot) {
  const result = spawnSync('git', ['status', '--porcelain=v1'], {
    cwd: repoRoot,
    encoding: 'utf8',
    windowsHide: true,
  })
  if (result.error) throw new Error(`执行 git status 失败：${result.error.message}`)
  if (result.status !== 0) {
    throw new Error(`git status 返回退出码 ${result.status}：${String(result.stderr || '').trim()}`)
  }
  return String(result.stdout || '')
}

function listTree(dir, prefix = '', out = []) {
  if (!fs.existsSync(dir)) return out
  const stat = fs.statSync(dir)
  if (!stat.isDirectory()) {
    out.push(`${prefix || path.basename(dir)}:${stat.size}:${Math.trunc(stat.mtimeMs)}`)
    return out
  }
  const entries = fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))
  for (const entry of entries) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      out.push(`${rel}/`)
      listTree(full, rel, out)
    } else {
      const fstat = fs.statSync(full)
      out.push(`${rel}:${fstat.size}:${Math.trunc(fstat.mtimeMs)}`)
    }
  }
  return out
}

export function captureWorkspaceSnapshot(repoRoot, { forbiddenDirs = DEFAULT_FORBIDDEN_DIRS } = {}) {
  const root = canonicalPath(repoRoot)
  const dirSnapshots = {}
  for (const rel of forbiddenDirs) {
    const full = path.join(root, rel)
    dirSnapshots[rel] = fs.existsSync(full) ? listTree(full).join('\n') : null
  }
  return {
    repoRoot: root,
    gitStatus: captureGitStatus(root),
    forbiddenDirs: [...forbiddenDirs],
    dirSnapshots,
  }
}

export function assertWorkspaceClean(before, repoRoot = before.repoRoot, label = '隔离运行') {
  const root = canonicalPath(repoRoot)
  const afterGit = captureGitStatus(root)
  if (before.gitStatus !== afterGit) {
    throw new Error(
      `${label}后源码工作区被污染（git status 变化）：\n--- 运行前 ---\n${before.gitStatus || '(clean)'}\n--- 运行后 ---\n${afterGit || '(clean)'}`,
    )
  }
  for (const rel of before.forbiddenDirs) {
    const full = path.join(root, rel)
    const afterSnap = fs.existsSync(full) ? listTree(full).join('\n') : null
    if (before.dirSnapshots[rel] !== afterSnap) {
      throw new Error(`${label}后源码仓库运行期目录发生变化：${rel}`)
    }
  }
}
