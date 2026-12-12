#!/usr/bin/env node
/**
 * verify-secret-scan：fast-window 静态密钥扫描原子。
 *
 * 以仓库根 .gitleaks.toml（继承上游官方默认规则集）为唯一配置，按范围执行：
 *   dir    —— 扫描当前工作树文件；
 *   staged —— 扫描 git 暂存区变更；
 *   git    —— 扫描全量历史提交；
 *   all    —— 依次执行 dir → staged → git，任一步失败立即以非 0 退出。
 *
 * 全部命令强制携带 --config、--no-banner 与 --redact：命中内容在日志中脱敏，
 * 绝不把真实凭据二次泄露到验证输出。gitleaks 可执行文件按
 * --gitleaks-bin 参数 > GITLEAKS_BIN 环境变量 > PATH 查找的顺序定位，
 * 源码不硬编码任何宿主机绝对路径。
 *
 * 纯 Node ESM，零第三方依赖。
 */
import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url))
// 从 .dev-tools/general-verification-tools/verify-secret-scan/ 上溯 3 级即仓库根。
const DEFAULT_ROOT = path.resolve(SCRIPT_DIR, '..', '..', '..')
const CONFIG_FILE = '.gitleaks.toml'
const PACKAGE_MANIFEST_FILE = 'package.json'
const ALL_MODES = ['dir', 'staged', 'git']
const VALID_MODES = ['all', ...ALL_MODES]
const SAFETY_ARGS = ['--no-banner', '--redact']
const REPORT_ARGS = ['--report-format', 'json', '--report-path', '-']
const MAX_BUFFER_BYTES = 128 * 1024 * 1024

const USAGE = `用法：node run.mjs [选项]

选项：
  --root <dir>           仓库根目录（默认：本脚本所在的仓库）
  --gitleaks-bin <path>  gitleaks 可执行文件（默认依次查找 GITLEAKS_BIN、PATH）
  --mode <mode>          扫描模式：all | dir | staged | git（默认 all，即 dir + staged + git）
  -h, --help             显示本帮助

约定：
  - 扫描前校验仓库根的 package.json 与 .gitleaks.toml；
  - 始终携带 --config、--no-banner、--redact，报告以 JSON 输出到 stdout；
  - git 模式固定携带 --log-opts=--all，覆盖所有分支与标签的历史；
  - 全部模式通过时退出码为 0，发现泄露为 1，参数或环境错误为 2。`

const VALUE_FLAGS = new Map([
  ['--root', 'root'],
  ['--gitleaks-bin', 'gitleaksBin'],
  ['--mode', 'mode'],
])

function isFile(candidate) {
  try {
    return fs.statSync(candidate).isFile()
  } catch {
    return false
  }
}

/**
 * 解析命令行参数；纯函数，不做文件系统访问。
 * 支持 `--flag value` 与 `--flag=value` 两种写法。
 */
export function parseArgs(argv) {
  const options = { root: null, gitleaksBin: null, mode: 'all', help: false }
  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index]
    const separator = token.indexOf('=')
    const flag = separator === -1 ? token : token.slice(0, separator)
    const inlineValue = separator === -1 ? null : token.slice(separator + 1)

    if (flag === '-h' || flag === '--help') {
      if (inlineValue !== null) throw new Error(`参数 ${flag} 不接受取值`)
      options.help = true
      continue
    }

    const key = VALUE_FLAGS.get(flag)
    if (!key) throw new Error(`未知参数：${token}`)

    let value = inlineValue
    if (value === null) {
      value = argv[index + 1]
      if (value === undefined) throw new Error(`参数 ${flag} 缺少取值`)
      index += 1
    }
    if (value === '' || (separator === -1 && value.startsWith('--'))) {
      throw new Error(`参数 ${flag} 缺少取值`)
    }
    options[key] = value
  }

  if (!VALID_MODES.includes(options.mode)) {
    throw new Error(`不支持的扫描模式：${options.mode}（可选：${VALID_MODES.join(' | ')}）`)
  }
  return options
}

function resolveExecutable(candidate, source) {
  const resolved = path.resolve(candidate)
  if (!isFile(resolved)) throw new Error(`${source} 指向的文件不存在：${candidate}`)
  return resolved
}

function findOnPath(pathValue) {
  const names = process.platform === 'win32'
    ? ['gitleaks.exe', 'gitleaks.cmd', 'gitleaks.bat', 'gitleaks']
    : ['gitleaks']
  for (const dir of pathValue.split(path.delimiter)) {
    if (!dir) continue
    for (const name of names) {
      const candidate = path.join(dir, name)
      if (isFile(candidate)) return candidate
    }
  }
  return null
}

/**
 * 按 CLI > GITLEAKS_BIN > PATH 三级定位 gitleaks；源码不硬编码任何绝对路径。
 */
export function resolveGitleaksBin({ explicit = null, env = process.env, pathValue = null } = {}) {
  if (explicit !== null) return resolveExecutable(explicit, '--gitleaks-bin')

  const envBin = env.GITLEAKS_BIN
  if (envBin) return resolveExecutable(envBin, 'GITLEAKS_BIN')

  const onPath = findOnPath(pathValue ?? env.PATH ?? env.Path ?? '')
  if (!onPath) {
    throw new Error('未找到 gitleaks：请通过 --gitleaks-bin、GITLEAKS_BIN 或 PATH 提供可执行文件')
  }
  return onPath
}

/**
 * 构造单个模式的 gitleaks 参数；始终包含配置与脱敏安全参数。
 */
export function buildScanArgs(mode, { configPath, root }) {
  if (!ALL_MODES.includes(mode)) throw new Error(`不支持的扫描模式：${mode}`)
  if (!configPath) throw new Error(`缺少 ${CONFIG_FILE} 配置路径`)
  if (!root) throw new Error('缺少仓库根目录')

  const common = ['--config', configPath, ...SAFETY_ARGS, ...REPORT_ARGS]
  if (mode === 'dir') return ['dir', ...common, root]
  if (mode === 'staged') return ['git', '--staged', ...common, root]
  return ['git', '--log-opts=--all', ...common, root]
}

/**
 * 校验 .gitleaks.toml 在 [extend] 段内启用默认规则集。
 */
export function hasDefaultRuleset(configText) {
  let inExtendSection = false
  for (const line of configText.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (/^\[.*\]$/.test(trimmed)) {
      inExtendSection = trimmed === '[extend]'
      continue
    }
    if (inExtendSection && /^useDefault\s*=\s*true\s*(#.*)?$/.test(trimmed)) return true
  }
  return false
}

/**
 * 校验目标目录确为本仓库根：package.json 形状合法、.gitleaks.toml 启用默认规则集。
 */
export function assertRepoRoot(root) {
  const resolvedRoot = path.resolve(root)
  let rootStat
  try {
    rootStat = fs.statSync(resolvedRoot)
  } catch {
    throw new Error(`仓库根目录不存在：${resolvedRoot}`)
  }
  if (!rootStat.isDirectory()) throw new Error(`仓库根路径不是目录：${resolvedRoot}`)

  const packageManifestPath = path.join(resolvedRoot, PACKAGE_MANIFEST_FILE)
  if (!isFile(packageManifestPath)) throw new Error(`缺少 ${PACKAGE_MANIFEST_FILE}：${resolvedRoot}`)
  let manifest
  try {
    manifest = JSON.parse(fs.readFileSync(packageManifestPath, 'utf8'))
  } catch (error) {
    throw new Error(`${PACKAGE_MANIFEST_FILE} 不是合法 JSON：${error.message}`)
  }
  if (typeof manifest?.name !== 'string' || manifest.name.trim() === '') {
    throw new Error(`${PACKAGE_MANIFEST_FILE} 缺少合法的 name 字段`)
  }

  const configPath = path.join(resolvedRoot, CONFIG_FILE)
  if (!isFile(configPath)) throw new Error(`缺少 ${CONFIG_FILE}：${resolvedRoot}`)
  const configText = fs.readFileSync(configPath, 'utf8')
  if (!hasDefaultRuleset(configText)) {
    throw new Error(`${CONFIG_FILE} 必须在 [extend] 段内声明 useDefault = true`)
  }

  return { root: resolvedRoot, packageManifestPath, configPath, manifest }
}

function parseFindings(stdout) {
  const text = (stdout ?? '').trim()
  if (text === '') return []
  try {
    const parsed = JSON.parse(text)
    return Array.isArray(parsed) ? parsed : []
  } catch {
    return []
  }
}

function runMode({ mode, gitleaksBin, configPath, root }) {
  const args = buildScanArgs(mode, { configPath, root })
  const result = spawnSync(gitleaksBin, args, {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: MAX_BUFFER_BYTES,
  })
  if (result.error) throw result.error

  const findings = parseFindings(result.stdout)
  if (result.status !== 0) {
    console.error(`FAIL | mode=${mode} | leaks=${findings.length}`)
    if (result.stderr.trim() !== '') console.error(result.stderr.trim())
    if (result.stdout.trim() !== '') console.error(result.stdout.trim())
    return { mode, passed: false, leaks: findings.length }
  }

  console.log(`PASS | mode=${mode} | leaks=0`)
  return { mode, passed: true, leaks: 0 }
}

function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    console.error(`[verify-secret-scan] 参数错误：${error.message}`)
    console.error(USAGE)
    process.exitCode = 2
    return
  }
  if (options.help) {
    console.log(USAGE)
    return
  }

  try {
    const repo = assertRepoRoot(options.root ?? DEFAULT_ROOT)
    const gitleaksBin = resolveGitleaksBin({ explicit: options.gitleaksBin })
    const modes = options.mode === 'all' ? ALL_MODES : [options.mode]
    const results = modes.map(mode =>
      runMode({ mode, gitleaksBin, configPath: repo.configPath, root: repo.root }),
    )
    const passed = results.filter(result => result.passed).length
    const leaks = results.reduce((total, result) => total + result.leaks, 0)
    console.log(`[verify-secret-scan] ${passed}/${results.length} PASS | leaks=${leaks} | root=${repo.root}`)
    if (passed !== results.length) process.exitCode = 1
  } catch (error) {
    console.error(`[verify-secret-scan] 错误：${error.message}`)
    process.exitCode = 2
  }
}

const invokedDirectly = process.argv[1] !== undefined
  && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (invokedDirectly) main()
