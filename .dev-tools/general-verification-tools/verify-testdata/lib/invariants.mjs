/**
 * verify-testdata 的纯断言与路径工具：不接触租约、不启动进程，可直接单测。
 */
import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'

import { VerificationError } from '../../lib/runtime.mjs'

export const SHOWCASE_COUNT = 6

export function parseVerifyArgs(argv) {
  const options = { managed: false, skipBuild: false, help: false }
  for (const token of argv) {
    if (token === '--managed') {
      options.managed = true
    } else if (token === '--skip-build') {
      options.skipBuild = true
    } else if (token === '-h' || token === '--help') {
      options.help = true
    } else {
      throw new VerificationError(`不认识的参数「${token}」`)
    }
  }
  return options
}

export function normalizePath(value) {
  return path.resolve(String(value || '')).replaceAll('\\', '/').toLowerCase()
}

export function normalizeText(value) {
  return String(value || '').replaceAll('\\', '/').toLowerCase()
}

export function isWithin(parent, child) {
  const base = normalizePath(parent)
  const target = normalizePath(child)
  return target === base || target.startsWith(`${base}/`)
}

export function sha256(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex')
}

export function readFileOrNull(filePath) {
  try {
    return fs.readFileSync(filePath)
  } catch {
    return null
  }
}

export function fileShaOrNull(filePath) {
  const buffer = readFileOrNull(filePath)
  return buffer === null ? null : sha256(buffer)
}

/** 从 fw-dev apps 输出中读出注册数量；格式不符合预期时返回 null。 */
export function parseAppsCount(stdout) {
  const match = /已注册 (\d+) 个应用/.exec(stdout)
  return match ? Number(match[1]) : null
}

/** 断言 fw-dev apps 输出逐条展示了给定登记记录（数量、id、名称）。 */
export function assertShowcaseListed(stdout, records) {
  const count = parseAppsCount(stdout)
  if (count === null) {
    throw new VerificationError(`fw-dev apps 输出缺少注册数量：\n${stdout}`)
  }
  if (count !== records.length) {
    throw new VerificationError(`fw-dev apps 注册数量 ${count} 与登记表 ${records.length} 不一致：\n${stdout}`)
  }
  for (const record of records) {
    if (!stdout.includes(record.id)) {
      throw new VerificationError(`fw-dev apps 未展示应用 id：${record.id}\n${stdout}`)
    }
    if (!stdout.includes(record.name)) {
      throw new VerificationError(`fw-dev apps 未展示应用名称：${record.name}\n${stdout}`)
    }
  }
  return count
}

/** 坏包负向用例：每个样本对应真实 fw-dev register 的一次预期失败。 */
export function buildRegisterNegativeCases(faultsRoot) {
  const packages = path.join(faultsRoot, 'corrupt-packages')
  return [
    {
      label: 'missing-manifest',
      path: path.join(packages, 'missing-manifest', 'placeholder.exe'),
      expected: '无法定位该应用的 fw-app.json',
    },
    {
      label: 'invalid-type',
      path: path.join(packages, 'invalid-type', 'package', 'invalid-type.exe'),
      expected: 'fw-app.type 必须为 desktop-app 或 service-app',
    },
    {
      label: 'identity-mismatch',
      path: path.join(packages, 'identity-mismatch', 'package', 'undeclared.exe'),
      expected: '所选应用文件不是 fw-app.json 声明的 windowsExecutable',
    },
    {
      label: 'path-traversal-zip',
      path: path.join(packages, 'path-traversal', 'path-traversal.zip'),
      expected: '无法定位该应用的 fw-app.json',
    },
  ]
}

/**
 * 向上查找祖先 `fw-app.json`。
 *
 * 「缺失清单」样本只有在整条祖先链上都没有清单时才是有效样本：
 * 租约目录嵌在 eucli-inst 自己的应用包内，若把样本放进租约，
 * 宿主会先命中 eucli-inst 的清单，测到的就不再是「缺失清单」。
 */
export function findAncestorManifest(startPath) {
  let current = path.resolve(startPath)
  for (;;) {
    const candidate = path.join(current, 'fw-app.json')
    try {
      if (fs.statSync(candidate).isFile()) return candidate
    } catch {
      // 不存在就继续向上
    }
    const parent = path.dirname(current)
    if (parent === current) return null
    current = parent
  }
}

/** zip 样本是 STORE 方式写入的，恶意成员名会原样出现在字节里。 */
export function sampleHasTraversalMember(buffer) {
  return buffer.includes(Buffer.from('../escaped-traversal.txt', 'utf8'))
}

export function hashTree(root) {
  const hash = crypto.createHash('sha256')
  const walk = (dir, prefix) => {
    const children = fs.readdirSync(dir, { withFileTypes: true })
      .slice()
      .sort((left, right) => left.name.localeCompare(right.name))
    for (const child of children) {
      const relative = prefix ? `${prefix}/${child.name}` : child.name
      hash.update(relative)
      hash.update('\0')
      if (child.isDirectory()) {
        walk(path.join(dir, child.name), relative)
      } else {
        hash.update(fs.readFileSync(path.join(dir, child.name)))
      }
      hash.update('\0')
    }
  }
  walk(root, '')
  return hash.digest('hex')
}
