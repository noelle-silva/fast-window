/**
 * 输出目录防线与生成器标记。
 *
 * 只允许把测试数据写到源码树之外的普通目录：生成器永远不删陌生目录，
 * `--reset` 也必须先看到自己写下的标记文件才动手。
 */
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

import { GENERATOR_NAME, MARKER_FILE } from './catalog.mjs'
import { UsageError } from './errors.mjs'

const THIS_DIR = path.dirname(fileURLToPath(import.meta.url))

function isFile(candidate) {
  try {
    return fs.statSync(candidate).isFile()
  } catch {
    return false
  }
}

function isDirectory(candidate) {
  try {
    return fs.statSync(candidate).isDirectory()
  } catch {
    return false
  }
}

/** 从工具目录向上找 fast-window 仓库根；找不到就失败，绝不猜。 */
export function findRepoRoot(startPath = THIS_DIR) {
  let current = path.resolve(startPath)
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
  throw new UsageError(`无法从 ${startPath} 向上定位 fast-window 仓库根`)
}

function normalizeForCompare(candidate) {
  const resolved = path.resolve(candidate).replaceAll('\\', '/')
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved
}

export function isWithin(parent, child) {
  const base = normalizeForCompare(parent)
  const target = normalizeForCompare(child)
  return target === base || target.startsWith(`${base}/`)
}

function envPath(name) {
  const raw = String(process.env[name] || '').trim()
  return raw ? path.resolve(raw) : null
}

function systemDirs() {
  return [
    envPath('SystemRoot'),
    envPath('windir'),
    envPath('ProgramFiles'),
    envPath('ProgramFiles(x86)'),
    envPath('ProgramData'),
  ].filter(Boolean)
}

function exactUserDirs() {
  return [
    path.resolve(os.homedir()),
    envPath('APPDATA'),
    envPath('LOCALAPPDATA'),
  ].filter(Boolean)
}

/**
 * 校验并归一化输出目录。
 * @returns {{outputDir: string, existed: boolean, isEmpty: boolean}}
 */
export function validateOutputDir(raw, { repoRoot = findRepoRoot() } = {}) {
  const input = String(raw ?? '').trim()
  if (!input) {
    throw new UsageError('--out 不能为空')
  }
  if (input.includes('\0')) {
    throw new UsageError('--out 包含非法字符')
  }

  const outputDir = path.resolve(input)
  const parsed = path.parse(outputDir)
  if (parsed.root === outputDir) {
    throw new UsageError(`拒绝写入磁盘根目录：${outputDir}`)
  }
  if (parsed.root.startsWith('\\\\')) {
    throw new UsageError(`拒绝写入 UNC 网络路径：${outputDir}`)
  }
  if (isWithin(repoRoot, outputDir)) {
    throw new UsageError(`拒绝写入源码树内部：${outputDir}`)
  }
  if (isWithin(outputDir, repoRoot)) {
    throw new UsageError(`拒绝写入包含仓库根的目录：${outputDir}`)
  }
  for (const dir of systemDirs()) {
    if (isWithin(dir, outputDir)) {
      throw new UsageError(`拒绝写入系统目录：${outputDir}`)
    }
  }
  for (const dir of exactUserDirs()) {
    if (normalizeForCompare(outputDir) === normalizeForCompare(dir)) {
      throw new UsageError(`拒绝写入用户目录本身：${outputDir}`)
    }
  }
  if (fs.existsSync(outputDir) && !isDirectory(outputDir)) {
    throw new UsageError(`目标路径已存在且不是目录：${outputDir}`)
  }

  const existed = isDirectory(outputDir)
  const isEmpty = existed ? fs.readdirSync(outputDir).length === 0 : false
  return { outputDir, existed, isEmpty }
}

export function markerPath(outputDir) {
  return path.join(outputDir, MARKER_FILE)
}

/** 读取标记；文件不存在返回 null，存在但不可解析直接判为陌生目录（抛 UsageError）。 */
export function readMarker(outputDir) {
  const file = markerPath(outputDir)
  if (!isFile(file)) return null
  let parsed
  try {
    parsed = JSON.parse(fs.readFileSync(file, 'utf8'))
  } catch (error) {
    throw new UsageError(`标记文件不是合法 JSON，拒绝操作：${file}（${error.message}）`)
  }
  if (!parsed || typeof parsed !== 'object' || parsed.generator !== GENERATOR_NAME) {
    throw new UsageError(`标记文件不属于 ${GENERATOR_NAME}，拒绝操作：${file}`)
  }
  return parsed
}

export function assertMarkerForReset(outputDir) {
  const marker = readMarker(outputDir)
  if (!marker) {
    throw new UsageError(`--reset 只清理本生成器创建的目标；缺少标记文件：${markerPath(outputDir)}`)
  }
  return marker
}
