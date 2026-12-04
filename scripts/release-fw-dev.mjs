// fw-dev 发布：编译 → 打包 → 交给 eucli-release 上传并更新索引。
//
// 为什么复用 eucli-release 而不是自己打 GitHub API：
// 发布是「上传资产 + 维护索引」两件必须一起成立的事，
// 任何一步半途失败都会留下索引指向不存在的资产。eucli-release 已经把这些做成事务，
// 在这里重写一遍只会多一套要维护的实现。
import fs from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { rootDir, run, scriptArgs } from './lib/host-support.mjs'
import {
  CLI_RELEASE_DESCRIPTION,
  CLI_RELEASE_ID,
  CLI_RELEASE_TARGET,
  buildReleaseBinary,
  readManifestVersion,
  releaseBinaryPath,
} from './lib/fw-dev-release.mjs'
import { packReleaseAssets } from './lib/fw-dev-pack.mjs'

const OUT_DIR_NAME = '.fw-dev-release'

export function fwDevReleaseUsage(commandName = 'node scripts/release-fw-dev.mjs') {
  return [
    'Usage:',
    `  ${commandName} [--dry-run] [--no-build] [--force] [--out <dir>]`,
    '',
    '按 FW-dev-cli/Cargo.toml 里的版本发布 fw-dev，版本号即发布依据：',
    '要发新版本就先改 Cargo.toml，这里不替你决定版本。',
    '',
    'Options:',
    '  --dry-run   走完整条链路但不上传、不写索引（eucli-release 的预演）',
    '  --no-build  复用已有的 release 产物，不重新编译',
    '  --force     允许覆盖同版本已存在的资产（修索引条目时用）',
    '  --out <dir> 资产暂存目录（默认 .fw-dev-release，每次清空重建）',
    '  --keep      保留暂存目录（排查产物问题时用）',
    '  -h, --help  显示本说明',
    '',
    'Prerequisite:',
    `  eucli-release 可用，且 target ${CLI_RELEASE_TARGET} 已配置（eucli-release target list）`,
  ].join('\n')
}

export function parseFwDevReleaseArgs(argv, commandName) {
  const out = {
    dryRun: false,
    noBuild: false,
    force: false,
    keep: false,
    outDir: path.join(rootDir, OUT_DIR_NAME),
  }
  const args = scriptArgs(argv)
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]
    if (arg === '-h' || arg === '--help') {
      console.log(fwDevReleaseUsage(commandName))
      process.exit(0)
    } else if (arg === '--dry-run') out.dryRun = true
    else if (arg === '--no-build') out.noBuild = true
    else if (arg === '--force') out.force = true
    else if (arg === '--keep') out.keep = true
    else if (arg === '--out') {
      const value = args[++i]
      if (!value) throw new Error('--out 需要一个目录参数')
      out.outDir = path.resolve(rootDir, value)
    } else throw new Error(`未知参数: ${arg}`)
  }
  return out
}

/// 交给 eucli-release 的条目模板。
///
/// 工具只替换模板里出现的占位符，**不会**自动补齐字段——漏写一个，
/// 索引里那条就少一个，使用者按版本查的时候会查不到。所以模板必须写全。
///
/// 曾经漏掉 version/tag 发布过一次，索引里那条当场少了两字段。
/// 现在由 [`assertEntryTemplateComplete`] 在发布前拦下。
///
/// 这里只要求「字段存在且引用了正确的占位符」，不要求值等于占位符本身：
/// 展示名可以带前缀（`fw-dev v{{version}}`），字段只要含那个占位符就够。
const ENTRY_REQUIRED_PLACEHOLDERS = {
  name: '{{version}}',
  tag: '{{tag}}',
  version: '{{version}}',
  assets: '{{assets}}',
}

export function buildEntryTemplate() {
  return {
    id: CLI_RELEASE_ID,
    name: `${CLI_RELEASE_ID} v{{version}}`,
    tag: `{{tag}}`,
    version: '{{version}}',
    description: CLI_RELEASE_DESCRIPTION,
    assets: '{{assets}}',
  }
}

/// 发布前确认模板字段齐全。
///
/// 少一个字段不会报错，只会让索引里那条悄悄少一块——错已经发出去了才被发现。
export function assertEntryTemplateComplete(entry) {
  for (const [field, placeholder] of Object.entries(ENTRY_REQUIRED_PLACEHOLDERS)) {
    const value = entry[field]
    if (typeof value !== 'string' || !value.includes(placeholder)) {
      throw new Error(`条目模板字段 ${field} 必须包含 ${placeholder}，实际 ${JSON.stringify(value)}`)
    }
  }
  if (!entry.id) throw new Error('条目模板缺少 id')
  if (!entry.description) throw new Error('条目模板缺少 description')
  return entry
}

/// 把条目模板落盘：eucli-release 的 `--entry` 只接受文件。
async function writeEntryTemplate(outDir) {
  const entryPath = path.join(outDir, 'entry.json')
  // `{{assets}}` 是字符串占位符，替换后仍是 JSON 值，直接序列化即可交给工具。
  const entry = assertEntryTemplateComplete(buildEntryTemplate())
  await fs.writeFile(entryPath, JSON.stringify(entry, null, 2), 'utf8')
  return entryPath
}

async function eucliReleaseAvailable() {
  try {
    await run('eucli-release', ['target', 'list'], rootDir, { stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

export async function releaseFwDev(argv, commandName) {
  const opts = parseFwDevReleaseArgs(argv, commandName)

  const version = await readManifestVersion()
  console.log(`fw-dev v${version}`)

  // 先把本地这一步做完再问外面：产物不存在这类错与发布工具无关，
  // 提前拦下才能让人一眼看出问题在哪一侧。
  const binary = opts.noBuild ? releaseBinaryPath() : await buildReleaseBinary()
  if (opts.noBuild) {
    // 复用产物时必须确认它真的在：否则打出来的包装着一段旧代码，最难发现。
    const stat = await fs.stat(binary).catch(() => null)
    if (!stat?.isFile()) throw new Error(`--no-build 但产物不存在: ${binary}，请先不带该参数构建一次`)
  }

  const assets = await packReleaseAssets({
    binaryPath: binary,
    version,
    outDir: opts.outDir,
    platform: process.platform,
    arch: process.arch,
  })
  const entryPath = await writeEntryTemplate(opts.outDir)

  console.log('资产：')
  for (const asset of assets) console.log(`  ${path.basename(asset)}`)
  console.log(`暂存目录：${opts.outDir}`)

  if (!(await eucliReleaseAvailable())) {
    throw new Error(
      `未找到可用的 eucli-release（或 target ${CLI_RELEASE_TARGET} 未配置）。` +
        `发布需要它上传资产并维护索引，请先确认 eucli-release target list。产物留在 ${opts.outDir}`
    )
  }

  const args = [
    '--target',
    CLI_RELEASE_TARGET,
    'publish',
    '--id',
    CLI_RELEASE_ID,
    '--version',
    version,
    '--entry',
    entryPath,
  ]
  for (const asset of assets) args.push('--asset', asset)
  if (opts.dryRun) args.push('--dry-run')
  if (opts.force) args.push('--force')

  await run('eucli-release', args, rootDir)

  if (opts.dryRun) console.log(`\n预演完成，未上传、未改索引。产物保留在 ${opts.outDir}`)
  else console.log(`\nfw-dev v${version} 已发布`)

  if (!opts.keep && !opts.dryRun) await fs.rm(opts.outDir, { recursive: true, force: true })
  return { version, assets, outDir: opts.outDir }
}

// 直接运行时才走命令行；被测试导入时不应触发任何副作用。
const isDirectRun =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))

if (isDirectRun) {
  await releaseFwDev(process.argv, 'node scripts/release-fw-dev.mjs')
    .catch(error => {
      console.error(String(error?.message || error))
      process.exitCode = 1
    })
}
