import fs from 'node:fs'
import path from 'node:path'
import { canonicalPath } from './paths.mjs'

const SENTINEL_KEYS = [
  ['home', 'home'],
  ['xdgConfig', 'xdg-config'],
  ['xdgData', 'xdg-data'],
  ['xdgCache', 'xdg-cache'],
  ['appdata', 'appdata'],
  ['localappdata', 'localappdata'],
]

export function createSentinelHome(sessionRoot, name = 'sentinel') {
  const root = path.join(canonicalPath(sessionRoot), name)
  const dirs = {}
  for (const [key, folder] of SENTINEL_KEYS) {
    const dir = path.join(root, folder)
    fs.mkdirSync(dir, { recursive: true })
    dirs[key] = canonicalPath(dir)
  }
  return { root: canonicalPath(root), dirs }
}

/**
 * Build isolated environment with sentinel home directories.
 *
 * Note on Windows WebView2 CDP (`preserveUserProfile: true`):
 * Edge WebView2 (Chromium 136+) disables `--remote-debugging-port` when `USERPROFILE`
 * is redirected to an empty temp directory. Preserving `USERPROFILE` while still
 * redirecting `HOME`, `XDG_*`, `APPDATA`, and `LOCALAPPDATA` to sentinel directories
 * keeps CDP working while still catching all app-level Windows/XDG user-dir leaks.
 */
export function buildIsolatedEnv(
  baseEnv,
  sentinel,
  tempDir,
  extraEnv = {},
  { preserveUserProfile = false } = {},
) {
  const resolvedTemp = canonicalPath(tempDir)
  fs.mkdirSync(resolvedTemp, { recursive: true })
  const env = {
    ...baseEnv,
    HOME: sentinel.dirs.home,
    XDG_CONFIG_HOME: sentinel.dirs.xdgConfig,
    XDG_DATA_HOME: sentinel.dirs.xdgData,
    XDG_CACHE_HOME: sentinel.dirs.xdgCache,
    APPDATA: sentinel.dirs.appdata,
    LOCALAPPDATA: sentinel.dirs.localappdata,
    TMP: resolvedTemp,
    TEMP: resolvedTemp,
  }
  if (!preserveUserProfile) {
    env.USERPROFILE = sentinel.dirs.home
  }
  return { ...env, ...extraEnv }
}

function listEntriesRecursive(dir, prefix = '', out = []) {
  if (!fs.existsSync(dir)) return out
  const entries = fs.readdirSync(dir, { withFileTypes: true })
  for (const entry of entries) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name
    const isDirectory = entry.isDirectory()
    out.push({ rel, isDirectory })
    if (isDirectory) {
      listEntriesRecursive(path.join(dir, entry.name), rel, out)
    }
  }
  return out
}

function normalizeRel(value) {
  return String(value || '')
    .trim()
    .replaceAll('\\', '/')
    .replace(/^\/+|\/+$/g, '')
    .toLowerCase()
}

function buildAllowedEmptyDirSet(ignoreEmptyDirs) {
  const allowed = new Set()
  for (const raw of ignoreEmptyDirs || []) {
    const norm = normalizeRel(raw)
    if (!norm) continue
    const parts = norm.split('/')
    for (let index = 1; index <= parts.length; index += 1) {
      allowed.add(parts.slice(0, index).join('/'))
    }
  }
  return allowed
}

export function findSentinelLeaks(sentinel, { ignoreEmptyDirs = [] } = {}) {
  const allowedEmptyDirs = buildAllowedEmptyDirSet(ignoreEmptyDirs)
  const items = []
  for (const [key] of SENTINEL_KEYS) {
    const dir = sentinel.dirs[key]
    for (const entry of listEntriesRecursive(dir)) {
      const fullRel = `${key}/${entry.rel}`
      items.push({
        rel: fullRel,
        norm: normalizeRel(fullRel),
        isDirectory: entry.isDirectory,
      })
    }
  }

  if (allowedEmptyDirs.size === 0) {
    return items.map((item) => item.rel)
  }

  const realLeaks = items.filter((item) => !item.isDirectory || !allowedEmptyDirs.has(item.norm))
  return items
    .filter((item) => {
      if (!item.isDirectory || !allowedEmptyDirs.has(item.norm)) return true
      const prefix = `${item.norm}/`
      return realLeaks.some((leak) => leak.norm.startsWith(prefix))
    })
    .map((item) => item.rel)
}

export function assertSentinelClean(sentinel, label = '隔离实例', options = {}) {
  const leaks = findSentinelLeaks(sentinel, options)
  if (leaks.length > 0) {
    const preview = leaks.slice(0, 20).join('\n  - ')
    const suffix = leaks.length > 20 ? `\n  ... 及另外 ${leaks.length - 20} 项` : ''
    throw new Error(`${label}向哨兵用户主目录越界写入（共 ${leaks.length} 项）：\n  - ${preview}${suffix}`)
  }
}
