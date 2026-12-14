/**
 * 宿主二进制定位与按需编译。
 *
 * 构建口径（与阶段二规格一致）：
 *   - 前端：pnpm run build → dist/（被 src-tauri 默认 custom-protocol 内嵌）；
 *   - 宿主：cargo build --manifest-path src-tauri/Cargo.toml（debug + 默认 custom-protocol）；
 *   - CLI：cargo build --manifest-path fastwindow-cli/Cargo.toml（debug）。
 *
 * 零污染保护：
 *   - tauri-build 可能重写受版本控制的 src-tauri/gen/schemas/*.json，
 *     编译前后按字节快照恢复，并删除本次新增的 schema；
 *   - 工作树过深时把 CARGO_TARGET_DIR 改道系统临时目录，规避 Windows MAX_PATH；
 *   - 绝不改写任何被 Git 跟踪的源码文件。
 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

const TARGET_DIR_LENGTH_LIMIT = 100
const FRONTEND_DIST_INDEX = path.join('dist', 'index.html')
const SCHEMA_DIR = path.join('src-tauri', 'gen', 'schemas')

const FRONTEND_SOURCE_ENTRIES = [
  'src',
  'index.html',
  'vite.config.ts',
  'tsconfig.json',
  'tsconfig.node.json',
  'package.json',
  'pnpm-lock.yaml',
  path.join('scripts', 'lib', 'launch-config.mjs'),
]

const HOST_SOURCE_ENTRIES = [
  FRONTEND_DIST_INDEX,
  path.join('src-tauri', 'src'),
  path.join('src-tauri', 'Cargo.toml'),
  path.join('src-tauri', 'Cargo.lock'),
  path.join('src-tauri', 'tauri.conf.json'),
  path.join('src-tauri', 'build.rs'),
  path.join('src-tauri', 'icons'),
  path.join('src-tauri', 'capabilities'),
  SCHEMA_DIR,
]

const FWIN_SOURCE_ENTRIES = [
  path.join('fastwindow-cli', 'src'),
  path.join('fastwindow-cli', 'Cargo.toml'),
  path.join('fastwindow-cli', 'Cargo.lock'),
]

function latestMtime(candidate) {
  let stat
  try {
    stat = fs.statSync(candidate)
  } catch {
    return 0
  }
  if (stat.isFile()) return stat.mtimeMs
  let latest = stat.mtimeMs
  for (const entry of fs.readdirSync(candidate, { withFileTypes: true })) {
    latest = Math.max(latest, latestMtime(path.join(candidate, entry.name)))
  }
  return latest
}

function latestMtimeOf(root, entries) {
  return entries.reduce((latest, entry) => Math.max(latest, latestMtime(path.join(root, entry))), 0)
}

function mtimeOf(filePath) {
  try {
    return fs.statSync(filePath).mtimeMs
  } catch {
    return 0
  }
}

/**
 * 目标目录裁决：外部显式 CARGO_TARGET_DIR 优先；路径过长改道系统临时目录。
 * 临时目录名与 verify-static-lint 保持同一口径，便于复用依赖编译产物。
 */
export function resolveCargoTargetDir(root, crate) {
  if (process.env.CARGO_TARGET_DIR) return path.resolve(process.env.CARGO_TARGET_DIR)
  const natural = path.join(root, crate, 'target')
  if (natural.length > TARGET_DIR_LENGTH_LIMIT) {
    return path.join(os.tmpdir(), `fast-window-cargo-target-${crate}`)
  }
  return natural
}

export function resolveBinaryPaths(root) {
  return {
    fastWindowExe: path.join(resolveCargoTargetDir(root, 'src-tauri'), 'debug', 'fast-window.exe'),
    fwDevExe: path.join(resolveCargoTargetDir(root, 'fastwindow-cli'), 'debug', 'fwin.exe'),
    distIndex: path.join(root, FRONTEND_DIST_INDEX),
  }
}

function log(message) {
  console.log(`[host-binary] ${message}`)
}

// pnpm 是 .cmd 脚本，Windows 下必须经由 cmd.exe 解释执行；
// 用固定的 ComSpec 调用代替 shell: true，避免 Node 对「args + shell」的弃用告警。
function resolveSpawnSpec(command, args) {
  if (process.platform === 'win32' && command === 'pnpm') {
    return {
      command: process.env.ComSpec || 'cmd.exe',
      args: ['/d', '/s', '/c', ['pnpm', ...args].join(' ')],
    }
  }
  return { command, args }
}

function run(label, command, args, { cwd, env }) {
  const startedAt = Date.now()
  const spec = resolveSpawnSpec(command, args)
  log(`执行「${label}」：${[spec.command, ...spec.args].join(' ')}`)
  const result = spawnSync(spec.command, spec.args, {
    cwd,
    env,
    stdio: 'inherit',
    windowsHide: true,
  })
  if (result.error) throw new Error(`「${label}」无法执行：${result.error.message}`)
  if (result.status !== 0) {
    throw new Error(`「${label}」失败（退出码 ${result.status ?? 'null'}，耗时 ${Date.now() - startedAt}ms）`)
  }
  log(`通过「${label}」（耗时 ${Date.now() - startedAt}ms）`)
}

function isJsonFile(entry) {
  return entry.isFile() && entry.name.endsWith('.json')
}

function snapshotSchemas(root) {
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

function restoreSchemas(snapshot) {
  const { dir } = snapshot
  if (fs.existsSync(dir)) {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (!isJsonFile(entry)) continue
      const absolute = path.join(dir, entry.name)
      if (!snapshot.files.has(absolute)) {
        fs.rmSync(absolute, { force: true })
        log(`已删除本次构建新增的 schema：${path.relative(snapshot.genDir, absolute)}`)
      }
    }
    for (const [absolute, original] of snapshot.files) {
      const current = fs.existsSync(absolute) ? fs.readFileSync(absolute) : null
      if (current !== null && current.equals(original)) continue
      fs.writeFileSync(absolute, original)
      log(`已恢复 schema 原始内容：${path.basename(absolute)}`)
    }
  }
  if (!snapshot.existed) {
    try {
      if (fs.existsSync(dir) && fs.readdirSync(dir).length === 0) fs.rmdirSync(dir)
      if (!snapshot.genExisted && fs.existsSync(snapshot.genDir) && fs.readdirSync(snapshot.genDir).length === 0) {
        fs.rmdirSync(snapshot.genDir)
      }
    } catch {
      // 清理空目录失败不影响构建结果
    }
  }
}

export function ensureFrontendBuild(root, { force = false } = {}) {
  const distIndex = path.join(root, FRONTEND_DIST_INDEX)
  const latestSource = latestMtimeOf(root, FRONTEND_SOURCE_ENTRIES)
  if (!force && mtimeOf(distIndex) >= latestSource && mtimeOf(distIndex) > 0) {
    log('前端产物已是最新，跳过 pnpm run build')
    return { built: false, distIndex }
  }
  run('pnpm run build', 'pnpm', ['run', 'build'], { cwd: root, env: process.env })
  if (!fs.existsSync(distIndex)) {
    throw new Error(`前端构建完成但缺少产物：${FRONTEND_DIST_INDEX}`)
  }
  return { built: true, distIndex }
}

export function ensureRustBinary(root, crate, { force = false, sourceEntries, validateSchemas = false } = {}) {
  const targetDir = resolveCargoTargetDir(root, crate)
  const binaryName = crate === 'fastwindow-cli' ? 'fwin.exe' : 'fast-window.exe'
  const binaryPath = path.join(targetDir, 'debug', binaryName)
  const latestSource = latestMtimeOf(root, sourceEntries)
  if (!force && mtimeOf(binaryPath) >= latestSource && mtimeOf(binaryPath) > 0) {
    log(`${crate} 二进制已是最新，跳过 cargo build：${binaryPath}`)
    return { built: false, binaryPath, targetDir }
  }

  const snapshot = validateSchemas ? snapshotSchemas(root) : null
  const env = { ...process.env, CARGO_TARGET_DIR: targetDir }
  try {
    run(`cargo build:${crate}`, 'cargo', ['build', '--manifest-path', path.join(crate, 'Cargo.toml')], {
      cwd: root,
      env,
    })
  } finally {
    if (snapshot) restoreSchemas(snapshot)
  }
  if (!fs.existsSync(binaryPath)) {
    throw new Error(`Rust 构建完成但缺少二进制：${binaryPath}`)
  }
  return { built: true, binaryPath, targetDir }
}

/**
 * 确保宿主与 fw-dev 两枚 debug 二进制可用（源码更新时自动重建）。
 */
export function ensureHostBinaries(root, { skipBuild = false } = {}) {
  const paths = resolveBinaryPaths(root)
  if (skipBuild) {
    if (!fs.existsSync(paths.fastWindowExe)) {
      throw new Error(`--skip-build 模式下缺少宿主二进制：${paths.fastWindowExe}`)
    }
    if (!fs.existsSync(paths.fwDevExe)) {
      throw new Error(`--skip-build 模式下缺少 fw-dev 二进制：${paths.fwDevExe}`)
    }
    log('--skip-build：直接复用现有二进制')
    return { ...paths, rebuilt: false }
  }

  const frontend = ensureFrontendBuild(root)
  const host = ensureRustBinary(root, 'src-tauri', {
    force: frontend.built,
    sourceEntries: HOST_SOURCE_ENTRIES,
    validateSchemas: true,
  })
  const cli = ensureRustBinary(root, 'fastwindow-cli', {
    sourceEntries: FWIN_SOURCE_ENTRIES,
  })
  return {
    fastWindowExe: host.binaryPath,
    fwDevExe: cli.binaryPath,
    distIndex: frontend.distIndex,
    rebuilt: frontend.built || host.built || cli.built,
  }
}
