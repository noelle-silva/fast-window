// FastWindow CLI (fwin) 发布：编译 → 打包 → 交给 eucli-release 上传并更新索引。
import fs from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { rootDir, run, scriptArgs } from './lib/host-support.mjs'
import {
  CLI_DISPLAY_NAME,
  CLI_INDEX_BRANCH,
  CLI_INDEX_FILE,
  CLI_INDEX_REPO,
  CLI_RELEASE_DESCRIPTION,
  CLI_RELEASE_ID,
  CLI_RELEASE_REPO,
  CLI_TAG_TEMPLATE,
  buildReleaseBinary,
  readManifestVersion,
  releaseBinaryPath,
} from './lib/fwin-release.mjs'
import { packReleaseAssets } from './lib/fwin-pack.mjs'

const OUT_DIR_NAME = '.fwin-release'

export function fwinReleaseUsage(commandName = 'node scripts/release-fwin.mjs') {
  return [
    'Usage:',
    `  ${commandName} [--dry-run] [--no-build] [--force] [--out <dir>]`,
    '',
    '按 fastwindow-cli/Cargo.toml 里的版本发布 FastWindow CLI (fwin)：',
    '要发新版本就先改 Cargo.toml，这里不替你决定版本。',
    '',
    'Options:',
    '  --dry-run   走完整条链路但不上传、不写索引（eucli-release 的预演）',
    '  --no-build  复用已有的 release 产物，不重新编译',
    '  --force     允许覆盖同版本已存在的资产',
    '  --out <dir> 资产暂存目录（默认 .fwin-release，每次清空重建）',
    '  --keep      保留暂存目录（排查产物问题时用）',
    '  -h, --help  显示本说明',
    '',
    'Prerequisite:',
    '  eucli-release 可用（eucli-release --version）',
  ].join('\n')
}

export function parseFwinReleaseArgs(argv, commandName) {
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
      console.log(fwinReleaseUsage(commandName))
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

const ENTRY_REQUIRED_PLACEHOLDERS = {
  name: '{{version}}',
  tag: '{{tag}}',
  version: '{{version}}',
  assets: '{{assets}}',
}

export function buildEntryTemplate() {
  return {
    id: CLI_RELEASE_ID,
    name: `${CLI_DISPLAY_NAME} v{{version}}`,
    tag: '{{tag}}',
    version: '{{version}}',
    description: CLI_RELEASE_DESCRIPTION,
    assets: '{{assets}}',
  }
}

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

async function writeEntryTemplate(outDir) {
  const entryPath = path.join(outDir, 'entry.json')
  const entry = assertEntryTemplateComplete(buildEntryTemplate())
  await fs.writeFile(entryPath, JSON.stringify(entry, null, 2), 'utf8')
  return entryPath
}

export const EUCLI_RELEASE_VERSION_ARGS = ['--version']

export function buildEucliReleaseArgs({ version, entryPath, assets, dryRun = false, force = false }) {
  const args = [
    'publish',
    '--release-repo',
    CLI_RELEASE_REPO,
    '--tag-template',
    CLI_TAG_TEMPLATE,
    '--id',
    CLI_RELEASE_ID,
    '--version',
    version,
    '--name',
    `${CLI_DISPLAY_NAME} v${version}`,
    '--description',
    CLI_RELEASE_DESCRIPTION,
    '--entry',
    entryPath,
  ]
  for (const asset of assets) args.push('--asset', asset)
  args.push(
    '--index-repo',
    CLI_INDEX_REPO,
    '--index-branch',
    CLI_INDEX_BRANCH,
    '--index-mode',
    'aggregate-array',
    '--index-file',
    CLI_INDEX_FILE,
    '--array-field',
    'tools',
    '--id-field',
    'id',
    '--version-field',
    'version',
    '--sort-by',
    'id',
    '--timestamp-field',
    'generatedAt',
    '--require-existing-index',
    '--history-field',
    'versions',
  )
  if (dryRun) args.push('--dry-run')
  if (force) args.push('--force')
  return args
}

async function eucliReleaseAvailable() {
  try {
    await run('eucli-release', EUCLI_RELEASE_VERSION_ARGS, rootDir, { stdio: 'ignore' })
    return true
  } catch {
    return false
  }
}

export async function releaseFwin(argv, commandName) {
  const opts = parseFwinReleaseArgs(argv, commandName)

  const version = await readManifestVersion()
  console.log(`FastWindow CLI (fwin) v${version}`)

  const binary = opts.noBuild ? releaseBinaryPath() : await buildReleaseBinary()
  if (opts.noBuild) {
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
      `未找到可用的 eucli-release。` +
        `发布需要它上传资产并维护索引，请先确认 eucli-release --version。产物留在 ${opts.outDir}`
    )
  }

  const args = buildEucliReleaseArgs({
    version,
    entryPath,
    assets,
    dryRun: opts.dryRun,
    force: opts.force,
  })

  await run('eucli-release', args, rootDir)

  if (opts.dryRun) console.log(`\n预演完成，未上传、未改索引。产物保留在 ${opts.outDir}`)
  else console.log(`\nFastWindow CLI (fwin) v${version} 已发布`)

  if (!opts.keep && !opts.dryRun) await fs.rm(opts.outDir, { recursive: true, force: true })
  return { version, assets, outDir: opts.outDir }
}

const isDirectRun =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))

if (isDirectRun) {
  await releaseFwin(process.argv, 'node scripts/release-fwin.mjs').catch(error => {
    console.error(String(error?.message || error))
    process.exitCode = 1
  })
}
