#!/usr/bin/env node
/**
 * verify-static-lint：fast-window 统一静态检查原子。
 *
 * 默认模式依次执行 4 项静态检查：
 *   1. tsc --noEmit
 *   2. eslint .
 *   3. cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
 *   4. cargo clippy --manifest-path fastwindow-cli/Cargo.toml --all-targets -- -D warnings
 * `--rust-test` 模式复用同一套零污染保护执行双 crate 单元测试。
 * 任一项失败立即以非 0 退出。
 *
 * 零工作区污染保护（仅 Rust 阶段需要）：
 *   1. 只为缺失且被 .gitignore 忽略的 dist/index.html 创建本次运行的最小占位，
 *      并在 finally 中删除自建占位与空目录；绝不触碰原本已存在的真实产物。
 *   2. 运行前记录 src-tauri/gen/schemas/*.json 的原始字节，若 tauri-build
 *      在编译期间重写，finally 中精确恢复，并删除本次新增的 schema 文件。
 *   3. 工作树过深时把 CARGO_TARGET_DIR 指向系统临时目录，规避 Windows
 *      260 字符 MAX_PATH 限制；外部已显式设置时一律尊重。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url))
// 从 .dev-tools/general-verification-tools/verify-static-lint/ 上溯 3 级即仓库根。
const DEFAULT_ROOT = path.resolve(SCRIPT_DIR, '..', '..', '..')
const RUST_CRATES = ['src-tauri', 'fastwindow-cli']
const SCHEMA_DIR = path.join('src-tauri', 'gen', 'schemas')
const FRONTEND_DIST_INDEX = path.join('dist', 'index.html')
const TARGET_DIR_LENGTH_LIMIT = 100
const IS_WINDOWS = process.platform === 'win32'

const FRONTEND_INDEX_PLACEHOLDER = [
  '<!doctype html>',
  '<html lang="zh-CN">',
  '<head><meta charset="utf-8"><title>fast-window static-lint placeholder</title></head>',
  '<body></body>',
  '</html>',
  '',
].join('\n')

const USAGE = `用法：node run.mjs [选项]

选项：
  --rust-test  跳过静态检查，仅执行 src-tauri 与 fastwindow-cli 的 cargo test
  -h, --help   显示本帮助

默认模式依次执行 4 项静态检查：
  1. pnpm exec tsc --noEmit
  2. pnpm exec eslint .
  3. cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
  4. cargo clippy --manifest-path fastwindow-cli/Cargo.toml --all-targets -- -D warnings

退出码：全部通过 0，检查失败 1，参数或环境错误 2。`

class ToolError extends Error {
  constructor(message) {
    super(message)
    this.name = 'ToolError'
  }
}

function log(message) {
  process.stdout.write(`[verify-static-lint] ${message}\n`)
}

function errorText(error) {
  return String(error?.message || error || '未知错误')
}

function isFile(candidate) {
  try {
    return fs.statSync(candidate).isFile()
  } catch {
    return false
  }
}

/**
 * 解析命令行参数；纯函数，不做文件系统访问。
 */
export function parseArgs(argv) {
  const options = { rustTest: false, help: false }
  for (const token of argv) {
    if (token === '--rust-test') {
      options.rustTest = true
      continue
    }
    if (token === '-h' || token === '--help') {
      options.help = true
      continue
    }
    throw new ToolError(`未知参数：${token}`)
  }
  return options
}

/**
 * 校验目标目录确为本仓库根：package.json 形状合法且双 Rust crate 清单齐备。
 */
export function assertRepoRoot(root) {
  const resolvedRoot = path.resolve(root)
  let rootStat
  try {
    rootStat = fs.statSync(resolvedRoot)
  } catch {
    throw new ToolError(`仓库根目录不存在：${resolvedRoot}`)
  }
  if (!rootStat.isDirectory()) throw new ToolError(`仓库根路径不是目录：${resolvedRoot}`)

  const packageManifestPath = path.join(resolvedRoot, 'package.json')
  if (!isFile(packageManifestPath)) throw new ToolError(`缺少 package.json：${resolvedRoot}`)
  let manifest
  try {
    manifest = JSON.parse(fs.readFileSync(packageManifestPath, 'utf8'))
  } catch (error) {
    throw new ToolError(`package.json 不是合法 JSON：${errorText(error)}`)
  }
  if (typeof manifest?.name !== 'string' || manifest.name.trim() === '') {
    throw new ToolError('package.json 缺少合法的 name 字段')
  }

  for (const crate of RUST_CRATES) {
    const manifestPath = path.join(resolvedRoot, crate, 'Cargo.toml')
    if (!isFile(manifestPath)) throw new ToolError(`缺少 ${crate}/Cargo.toml：${resolvedRoot}`)
  }
  return resolvedRoot
}

function quoteCmdArg(value) {
  if (value === '') return '""'
  if (!/[\s"^&|<>()%!]/.test(value)) return value
  return `"${value.replaceAll('"', '""')}"`
}

// Windows 下 pnpm 是 .cmd 脚本，必须经由 cmd.exe 解释执行。
function resolveSpawnSpec(command, args) {
  if (IS_WINDOWS && command === 'pnpm') {
    return {
      command: process.env.ComSpec || 'cmd.exe',
      args: ['/d', '/s', '/c', ['pnpm.cmd', ...args].map(quoteCmdArg).join(' ')],
    }
  }
  return { command, args }
}

function runCommand(label, command, args, { cwd, env = process.env } = {}) {
  const spec = resolveSpawnSpec(command, args)
  const startedAt = Date.now()
  log(`执行「${label}」：${spec.command} ${spec.args.join(' ')}`)
  const result = spawnSync(spec.command, spec.args, { cwd, env, stdio: 'inherit', shell: false })
  const elapsedMs = Date.now() - startedAt
  if (result.error) throw new ToolError(`「${label}」无法执行：${errorText(result.error)}`)
  if (result.status !== 0) {
    throw new ToolError(`「${label}」失败（退出码 ${result.status ?? 'null'}，耗时 ${elapsedMs}ms）`)
  }
  log(`通过「${label}」（耗时 ${elapsedMs}ms）`)
}

/**
 * 默认 target 路径过长时改道系统临时目录；外部显式设置的 CARGO_TARGET_DIR 优先。
 */
export function resolveRustEnv(root, crate, env = process.env) {
  const resolved = { ...env }
  const targetDir = path.join(root, crate, 'target')
  if (targetDir.length > TARGET_DIR_LENGTH_LIMIT && !resolved.CARGO_TARGET_DIR) {
    resolved.CARGO_TARGET_DIR = path.join(os.tmpdir(), `fast-window-cargo-target-${crate}`)
    log(`工作树过深（${targetDir.length} > ${TARGET_DIR_LENGTH_LIMIT} 字符），` +
      `本次运行 CARGO_TARGET_DIR 改用 ${resolved.CARGO_TARGET_DIR}`)
  }
  return resolved
}

/**
 * 仅补建 Rust 检查所需的最小占位：缺什么补什么，绝不触碰既有真实产物。
 */
export function createRustPlaceholders(root) {
  const created = { files: [], dirs: [] }
  const target = path.join(root, FRONTEND_DIST_INDEX)
  if (isFile(target)) return created
  const dir = path.dirname(target)
  const dirExisted = fs.existsSync(dir)
  fs.mkdirSync(dir, { recursive: true })
  if (!dirExisted) created.dirs.push(dir)
  fs.writeFileSync(target, FRONTEND_INDEX_PLACEHOLDER)
  created.files.push(target)
  log(`已创建本次运行的临时占位：${FRONTEND_DIST_INDEX}`)
  return created
}

function removeDirIfEmpty(dir) {
  try {
    if (fs.existsSync(dir) && fs.readdirSync(dir).length === 0) fs.rmdirSync(dir)
  } catch (error) {
    log(`清理临时目录失败：${dir}（${errorText(error)}）`)
  }
}

export function removeRustPlaceholders(created) {
  for (const file of created.files) {
    try {
      fs.rmSync(file, { force: true })
      log(`已删除本次运行的临时占位：${path.relative(DEFAULT_ROOT, file)}`)
    } catch (error) {
      log(`清理临时占位失败：${file}（${errorText(error)}）`)
    }
  }
  for (const dir of [...created.dirs].reverse()) removeDirIfEmpty(dir)
}

function isJsonFile(entry) {
  return entry.isFile() && entry.name.endsWith('.json')
}

/**
 * 快照 gen/schemas 下的原始字节，并记录目录原本是否存在。
 */
export function snapshotSchemas(root) {
  const dir = path.join(root, SCHEMA_DIR)
  const snapshot = {
    dir,
    genDir: path.dirname(dir),
    existed: fs.existsSync(dir),
    genExisted: fs.existsSync(path.dirname(dir)),
    files: new Map(),
  }
  if (!snapshot.existed) return snapshot
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (!isJsonFile(entry)) continue
    const absolute = path.join(dir, entry.name)
    snapshot.files.set(absolute, fs.readFileSync(absolute))
  }
  return snapshot
}

/**
 * 精确恢复 schema 快照：改写或删除的原始文件按字节还原，本次新生成的 JSON 直接删除；
 * 快照前不存在的目录在清空后移除。
 */
export function restoreSchemas(snapshot) {
  const { dir } = snapshot
  if (fs.existsSync(dir)) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (!isJsonFile(entry)) continue
      const absolute = path.join(dir, entry.name)
      if (!snapshot.files.has(absolute)) {
        fs.rmSync(absolute, { force: true })
        log(`已删除本次运行新增的受控 schema：${path.relative(DEFAULT_ROOT, absolute)}`)
      }
    }
    for (const [absolute, original] of snapshot.files) {
      const current = fs.existsSync(absolute) ? fs.readFileSync(absolute) : null
      if (current !== null && current.equals(original)) continue
      fs.writeFileSync(absolute, original)
      log(`已恢复受控 schema 原始内容：${path.relative(DEFAULT_ROOT, absolute)}`)
    }
    if (!snapshot.existed) removeDirIfEmpty(dir)
  }
  if (!snapshot.genExisted) removeDirIfEmpty(snapshot.genDir)
}

/**
 * 在零污染保护下执行 Rust 检查或测试。
 */
export function runCargo(root, crate, subcommand, extraArgs) {
  const schemaSnapshot = snapshotSchemas(root)
  let placeholders = { files: [], dirs: [] }
  try {
    placeholders = createRustPlaceholders(root)
    runCommand(
      `${subcommand}:${crate}`,
      'cargo',
      [subcommand, '--manifest-path', path.join(crate, 'Cargo.toml'), ...extraArgs],
      { cwd: root, env: resolveRustEnv(root, crate) },
    )
  } finally {
    try {
      restoreSchemas(schemaSnapshot)
    } finally {
      removeRustPlaceholders(placeholders)
    }
  }
}

function buildSteps(root, rustTest) {
  if (rustTest) {
    return RUST_CRATES.map(crate => ({
      name: `rust-test:${crate}`,
      action: () => runCargo(root, crate, 'test', []),
    }))
  }
  return [
    {
      name: 'typecheck',
      action: () => runCommand('tsc --noEmit', 'pnpm', ['exec', 'tsc', '--noEmit'], { cwd: root }),
    },
    {
      name: 'eslint',
      action: () => runCommand('eslint .', 'pnpm', ['exec', 'eslint', '.'], { cwd: root }),
    },
    ...RUST_CRATES.map(crate => ({
      name: `clippy:${crate}`,
      action: () => runCargo(root, crate, 'clippy', ['--all-targets', '--', '-D', 'warnings']),
    })),
  ]
}

function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    console.error(`[verify-static-lint] 参数错误：${errorText(error)}`)
    console.error(USAGE)
    process.exitCode = 2
    return
  }
  if (options.help) {
    console.log(USAGE)
    return
  }

  const startedAt = Date.now()
  try {
    const root = assertRepoRoot(DEFAULT_ROOT)
    log(`仓库根：${root}`)
    const steps = buildSteps(root, options.rustTest)
    let passed = 0
    for (const step of steps) {
      try {
        step.action()
      } catch (error) {
        console.error(`FAIL | ${step.name}`)
        console.error(`[verify-static-lint] ${passed}/${steps.length} PASS | 失败于 ${step.name}`)
        console.error(errorText(error))
        process.exitCode = 1
        return
      }
      console.log(`PASS | ${step.name}`)
      passed += 1
    }
    log(`PASS：${passed}/${steps.length} 项检查全部通过（总耗时 ${Date.now() - startedAt}ms）`)
  } catch (error) {
    console.error(`[verify-static-lint] 错误：${errorText(error)}`)
    process.exitCode = 2
  }
}

const invokedDirectly = process.argv[1] !== undefined
  && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (invokedDirectly) main()
