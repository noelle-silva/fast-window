/**
 * 确定性文件树读写与快照。
 *
 * 所有文本产物统一走 `jsonText`：固定两空格缩进与结尾换行，
 * 同输入在同一路径下重复生成必须字节一致。
 */
import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'

import { RuntimeError } from './errors.mjs'

export function jsonText(value) {
  return `${JSON.stringify(value, null, 2)}\n`
}

export function writeFile(filePath, content) {
  try {
    fs.mkdirSync(path.dirname(filePath), { recursive: true })
    fs.writeFileSync(filePath, content)
  } catch (error) {
    throw new RuntimeError(`写入文件失败：${filePath}（${error.message}）`, { cause: error })
  }
}

export function ensureDir(dirPath) {
  try {
    fs.mkdirSync(dirPath, { recursive: true })
  } catch (error) {
    throw new RuntimeError(`创建目录失败：${dirPath}（${error.message}）`, { cause: error })
  }
}

export function readJsonFile(filePath) {
  if (!fs.existsSync(filePath)) return null
  try {
    return JSON.parse(fs.readFileSync(filePath, 'utf8'))
  } catch {
    return undefined
  }
}

export function readBytesIfExists(filePath) {
  try {
    return fs.readFileSync(filePath)
  } catch {
    return null
  }
}

export function removeDir(dirPath) {
  try {
    fs.rmSync(dirPath, { recursive: true, force: true })
  } catch (error) {
    throw new RuntimeError(`清理目标目录失败：${dirPath}（${error.message}）`, { cause: error })
  }
}

/** 相对文件路径按字典序排列；空目录也记录为空目录名（以 / 结尾），便于快照对比。 */
export function listTree(root) {
  const entries = []
  const walk = (dir, prefix) => {
    const children = fs.readdirSync(dir, { withFileTypes: true })
      .slice()
      .sort((left, right) => left.name.localeCompare(right.name))
    for (const child of children) {
      const relative = prefix ? `${prefix}/${child.name}` : child.name
      if (child.isDirectory()) {
        entries.push(`${relative}/`)
        walk(path.join(dir, child.name), relative)
      } else {
        entries.push(relative)
      }
    }
  }
  walk(root, '')
  return entries
}

/** 对目录内容做 sha256 快照：相对路径与字节共同参与，用于确定性断言。 */
export function hashTree(root) {
  const hash = crypto.createHash('sha256')
  for (const relative of listTree(root)) {
    hash.update(relative)
    hash.update('\0')
    if (relative.endsWith('/')) continue
    hash.update(fs.readFileSync(path.join(root, relative)))
    hash.update('\0')
  }
  return hash.digest('hex')
}
