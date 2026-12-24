#!/usr/bin/env node
// verify-doc-check：fast-window 静态文档体检原子。
//
// 基于 eucli-doc-manager（edm v0.4+）执行零污染文档体检：
// 校验死链、野文档、根 README.md 一跳直达硬门禁（depth-exceeded）、
// 命名与边界纪律、AI 污染文件以及全部 Git 依赖锚点。
//
// edm 可执行文件按 --edm-bin 参数 > EDM_BIN 环境变量 > PATH 查找的顺序定位，
// 源码不硬编码任何宿主机绝对路径。

import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const SCRIPT_DIR = path.dirname(SCRIPT_PATH)
// 从 .dev-tools/general-verification-tools/verify-doc-check/ 上溯 3 级即仓库根。
export const REPO_ROOT = path.resolve(SCRIPT_DIR, '..', '..', '..')

const IS_WINDOWS = process.platform === 'win32'
export const SCAN_MODES = ['auto', 'source', 'management']
const PACKAGE_MANIFEST_FILE_NAME = 'package.json'
const ROOT_DOC_FILE_NAME = 'README.md'

const SOURCE_LABELS = {
  cli: '--edm-bin 参数',
  env: 'EDM_BIN 环境变量',
  path: 'PATH 查找',
}

const HELP_TEXT = `用法：node .dev-tools/general-verification-tools/verify-doc-check/run.mjs [选项]

基于 eucli-doc-manager（edm）执行静态文档体检（默认严格模式与一跳直达硬门禁）。

选项：
  --root <dir>        目标仓库根（默认：脚本位置上溯 3 级；
                      必须同时存在 ${PACKAGE_MANIFEST_FILE_NAME} 与 ${ROOT_DOC_FILE_NAME}）
  --edm-bin <path>    edm 可执行文件路径（缺省依次取 EDM_BIN 环境变量、PATH 中的 edm）
  --mode <mode>       扫描模式：auto | source | management（默认 source）
  --max-depth <N>     根 README.md 最大链接跳数覆盖（非负整数，0 表示不限；缺省沿用 edm 默认规则）
  --no-strict         关闭严格模式（默认开启 --strict，将漂移锚点等告警视为失败）
  -h, --help          显示本帮助并以退出码 0 退出
`

class ToolError extends Error {
  constructor(message) {
    super(message)
    this.name = 'ToolError'
  }
}

// ---------------------------------------------------------------------------
// 通用工具
// ---------------------------------------------------------------------------

function log(message) {
  process.stdout.write(`[verify-doc-check] ${message}\n`)
}

function errorText(error) {
  return String(error?.message || error || '未知错误')
}

function pathApiFor(platform) {
  return platform === 'win32' ? path.win32 : path.posix
}

function pathDelimiterFor(platform) {
  return platform === 'win32' ? ';' : ':'
}

function defaultFileExists(filePath) {
  try {
    return fs.statSync(filePath).isFile()
  } catch {
    return false
  }
}

function edmCandidateNames(platform) {
  return platform === 'win32'
    ? ['edm.exe', 'edm.cmd', 'edm.bat', 'edm']
    : ['edm']
}

// ---------------------------------------------------------------------------
// 参数解析与定位
// ---------------------------------------------------------------------------

export function parseArgs(argv) {
  const options = {
    help: false,
    root: '',
    edmBin: '',
    mode: 'source',
    maxDepth: null,
    strict: true,
  }

  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '-h' || arg === '--help') {
      options.help = true
      continue
    }
    if (arg === '--no-strict') {
      options.strict = false
      continue
    }
    if (arg === '--strict') {
      options.strict = true
      continue
    }
    if (arg === '--root' || arg === '--edm-bin' || arg === '--mode' || arg === '--max-depth') {
      const value = argv[index + 1]
      if (value === undefined || value.startsWith('--')) {
        throw new ToolError(`参数 ${arg} 缺少取值\n${HELP_TEXT}`)
      }
      index += 1
      if (arg === '--root') {
        options.root = value
      } else if (arg === '--edm-bin') {
        options.edmBin = value
      } else if (arg === '--mode') {
        if (!SCAN_MODES.includes(value)) {
          throw new ToolError(`未知扫描模式：${value}（可选：${SCAN_MODES.join('、')}）\n${HELP_TEXT}`)
        }
        options.mode = value
      } else {
        if (!/^\d+$/u.test(value)) {
          throw new ToolError(`非法最大跳数：${value}（必须为非负整数）\n${HELP_TEXT}`)
        }
        options.maxDepth = Number.parseInt(value, 10)
      }
      continue
    }
    throw new ToolError(`未知参数：${arg}\n${HELP_TEXT}`)
  }

  return options
}

export function resolveEdmBin(options = {}) {
  const {
    cliValue = '',
    env = process.env,
    platform = process.platform,
    fileExists = defaultFileExists,
  } = options

  const explicitValue = String(cliValue || '').trim()
  if (explicitValue) {
    return { bin: explicitValue, source: 'cli' }
  }

  const envValue = String(env.EDM_BIN || '').trim()
  if (envValue) {
    return { bin: envValue, source: 'env' }
  }

  const pathApi = pathApiFor(platform)
  const delimiter = pathDelimiterFor(platform)
  const pathValue = String(env.PATH || env.Path || env.path || '')
  for (const directory of pathValue.split(delimiter)) {
    if (!directory) continue
    for (const name of edmCandidateNames(platform)) {
      const candidate = pathApi.join(directory, name)
      if (fileExists(candidate)) {
        return { bin: candidate, source: 'path' }
      }
    }
  }

  throw new ToolError(
    '无法定位 edm 可执行文件：请通过 --edm-bin <path> 指定，' +
    '或设置 EDM_BIN 环境变量，或将 edm 加入 PATH。',
  )
}

export function assertRepoRoot(root) {
  let stats = null
  try {
    stats = fs.statSync(root)
  } catch {
    stats = null
  }
  if (!stats || !stats.isDirectory()) {
    throw new ToolError(`仓库根不存在或不是目录：${root}`)
  }

  const missing = [PACKAGE_MANIFEST_FILE_NAME, ROOT_DOC_FILE_NAME]
    .filter((name) => !fs.existsSync(path.join(root, name)))
  if (missing.length > 0) {
    throw new ToolError(`仓库根缺少必需文件（${missing.join('、')}）：${root}`)
  }
}

// ---------------------------------------------------------------------------
// 命令构建与执行
// ---------------------------------------------------------------------------

export function buildCheckArgs(options, root) {
  const { mode = 'source', maxDepth = null, strict = true } = options
  if (!SCAN_MODES.includes(mode)) {
    throw new ToolError(`未知扫描模式：${mode}（可选：${SCAN_MODES.join('、')}）`)
  }
  if (maxDepth !== null && (!Number.isInteger(maxDepth) || maxDepth < 0)) {
    throw new ToolError(`非法最大跳数：${maxDepth}（必须为非负整数）`)
  }
  const args = ['check', '--mode', mode]
  if (maxDepth !== null) {
    args.push('--max-depth', String(maxDepth))
  }
  if (strict) {
    args.push('--strict')
  }
  args.push(root)
  return args
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

function main(argv = process.argv.slice(2)) {
  const startedAt = Date.now()
  const options = parseArgs(argv)
  if (options.help) {
    process.stdout.write(HELP_TEXT)
    return 0
  }

  const root = options.root ? path.resolve(options.root) : REPO_ROOT
  assertRepoRoot(root)
  const resolved = resolveEdmBin({ cliValue: options.edmBin })
  const args = buildCheckArgs(options, root)

  log(`仓库根：${root}`)
  log(`edm：${resolved.bin}（来源：${SOURCE_LABELS[resolved.source]}）`)
  log(`执行：${resolved.bin} ${args.join(' ')}`)

  const result = spawnSync(resolved.bin, args, {
    cwd: root,
    stdio: 'inherit',
    windowsHide: true,
    env: process.env,
  })

  const elapsedMs = Date.now() - startedAt
  if (result.error) {
    throw new ToolError(`edm 无法执行：${errorText(result.error)}`)
  }
  if (result.status !== 0) {
    throw new ToolError(`文档体检未通过（退出码 ${result.status ?? 'null'}，耗时 ${elapsedMs}ms）`)
  }

  log(`PASS：静态文档体检全部通过（模式 ${options.mode}，strict=${options.strict}，耗时 ${elapsedMs}ms）`)
  return 0
}

const invokedUrl = process.argv[1] ? pathToFileURL(path.resolve(process.argv[1])).href : ''
const isMain = IS_WINDOWS
  ? invokedUrl.toLowerCase() === import.meta.url.toLowerCase()
  : invokedUrl === import.meta.url

if (isMain) {
  try {
    process.exitCode = main()
  } catch (error) {
    process.stderr.write(`[verify-doc-check] 错误：${errorText(error)}\n`)
    process.exitCode = 1
  }
}
