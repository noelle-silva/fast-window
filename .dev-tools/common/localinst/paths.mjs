import fs from 'node:fs'
import path from 'node:path'

const IS_WINDOWS = process.platform === 'win32'

/**
 * Resolve a path and expand Windows 8.3 short-path components via fs.realpathSync.native.
 * If the target does not exist yet, canonicalize its nearest existing ancestor and re-join the tail.
 */
export function canonicalPath(targetPath) {
  const resolved = path.resolve(String(targetPath || ''))
  try {
    return fs.realpathSync.native(resolved)
  } catch {
    const tail = []
    let cursor = resolved
    for (;;) {
      const parent = path.dirname(cursor)
      if (parent === cursor) return resolved
      tail.unshift(path.basename(cursor))
      cursor = parent
      try {
        return path.join(fs.realpathSync.native(cursor), ...tail)
      } catch {
        // Keep walking up until an existing ancestor is found.
      }
    }
  }
}

export function normalizePath(targetPath) {
  const normalized = canonicalPath(targetPath).replaceAll('\\', '/')
  return IS_WINDOWS ? normalized.toLowerCase() : normalized
}

export function normalizeText(value) {
  const text = String(value || '').replaceAll('\\', '/')
  return IS_WINDOWS ? text.toLowerCase() : text
}

export function samePath(left, right) {
  return normalizePath(left) === normalizePath(right)
}

export function isWithin(parent, child) {
  const base = normalizePath(parent).replace(/\/+$/, '')
  const target = normalizePath(child).replace(/\/+$/, '')
  return target === base || target.startsWith(`${base}/`)
}
