// FastWindow CLI (fwin) 发布链路单元测试（TDD 前置编写）：
// 锁定版本号读取、fastwindow-cli 清单路径、fwin.exe 与 zip 命名、SHA256SUMS、条目模板与 eucli-cli.json 一致性。
import assert from 'node:assert/strict'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { inflateRawSync } from 'node:zlib'
import {
  CLI_BIN_NAME,
  CLI_DIR_NAME,
  CLI_INDEX_BRANCH,
  CLI_INDEX_FILE,
  CLI_INDEX_REPO,
  CLI_RELEASE_DESCRIPTION,
  CLI_RELEASE_ID,
  CLI_RELEASE_REPO,
  CLI_TAG_TEMPLATE,
  cliManifestPath,
  readManifestVersion,
  releaseBinaryPath,
  releaseZipName,
} from '../lib/fwin-release.mjs'
import { buildChecksumText, buildSingleFileZip, packReleaseAssets } from '../lib/fwin-pack.mjs'
import {
  EUCLI_RELEASE_VERSION_ARGS,
  assertEntryTemplateComplete,
  buildEntryTemplate,
  buildEucliReleaseArgs,
  fwinReleaseUsage,
  parseFwinReleaseArgs,
} from '../release-fwin.mjs'
import { rootDir } from '../lib/host-support.mjs'

function tempDir(name) {
  return fs.mkdtemp(path.join(os.tmpdir(), `fwin-release-${name}-`))
}

function unzipSingleFile(zip) {
  assert.equal(zip.readUInt32LE(0), 0x04034b50, '应当以本地文件头开始')
  const nameLength = zip.readUInt16LE(26)
  const extraLength = zip.readUInt16LE(28)
  const name = zip.subarray(30, 30 + nameLength).toString('utf8')
  const compressedSize = zip.readUInt32LE(18)
  const originalSize = zip.readUInt32LE(22)
  const dataStart = 30 + nameLength + extraLength
  const data = inflateRawSync(zip.subarray(dataStart, dataStart + compressedSize))

  const endOffset = zip.length - 22
  assert.equal(zip.readUInt32LE(endOffset), 0x06054b50, '应当以中央目录结束记录收尾')
  assert.equal(zip.readUInt16LE(endOffset + 10), 1, '应当只有一个条目')

  return { name, data, originalSize }
}

test('版本号取自 fastwindow-cli/Cargo.toml 的 package 段', async () => {
  const version = await readManifestVersion()
  assert.match(version, /^\d+\.\d+\.\d+$/, `版本号格式应为 x.y.z，实际 ${version}`)
})

test('清单路径、二进制名与发布身份已统一为 FastWindow CLI / fwin', () => {
  assert.equal(CLI_DIR_NAME, 'fastwindow-cli')
  assert.equal(CLI_BIN_NAME, 'fwin')
  assert.equal(CLI_RELEASE_ID, 'fwin')
  assert.equal(CLI_RELEASE_REPO, 'eucli-projects/fast-window')
  assert.equal(CLI_TAG_TEMPLATE, '{id}-v{version}')
  assert.equal(CLI_INDEX_REPO, 'eucli-projects/eucli-cli-release')
  assert.equal(CLI_INDEX_BRANCH, 'main')
  assert.equal(CLI_INDEX_FILE, 'catalog.json')
  assert.ok(cliManifestPath().endsWith(path.join('fastwindow-cli', 'Cargo.toml')))
})

test('eucli-cli.json 与发布配置保持单一事实源一致', async () => {
  const raw = JSON.parse(await fs.readFile(path.join(rootDir, 'eucli-cli.json'), 'utf8'))
  assert.equal(raw.id, CLI_RELEASE_ID)
  assert.equal(raw.name, 'FastWindow CLI')
  assert.equal(raw.versionSource, 'fastwindow-cli/Cargo.toml')
  assert.equal(raw.package.windowsExecutable, 'fwin.exe')
  assert.deepEqual(raw.verify.versionArgs, ['--version'])
})

test('资产名采用 fwin-v<version>-<platform>-<arch>.zip', () => {
  assert.equal(releaseZipName('0.2.0', 'win32', 'x64'), 'fwin-v0.2.0-win32-x64.zip')
  assert.equal(releaseZipName('1.2.3', 'win32', 'x64'), 'fwin-v1.2.3-win32-x64.zip')
})

test('产物路径跟随 CARGO_TARGET_DIR', () => {
  const custom = path.join(os.tmpdir(), 'cargo-target-probe')
  const binary = releaseBinaryPath({ CARGO_TARGET_DIR: custom })
  assert.equal(binary, path.join(custom, 'release', process.platform === 'win32' ? 'fwin.exe' : 'fwin'))
})

test('ZIP 结构可被解开，且内容与原始长度一致', () => {
  const content = Buffer.alloc(4096, 0x42)
  const opened = unzipSingleFile(buildSingleFileZip('fwin.exe', content))
  assert.equal(opened.name, 'fwin.exe')
  assert.equal(opened.originalSize, 4096)
  assert.deepEqual(opened.data, content)
})

test('校验和清单使用 GNU coreutils 格式', () => {
  const text = buildChecksumText([
    { sha256: 'a'.repeat(64), name: 'fwin.exe' },
    { sha256: 'b'.repeat(64), name: 'fwin-v0.2.0-win32-x64.zip' },
  ])
  assert.equal(text.split('\n')[0], `${'a'.repeat(64)}  fwin.exe`)
  assert.equal(text.split('\n')[1], `${'b'.repeat(64)}  fwin-v0.2.0-win32-x64.zip`)
  assert.ok(text.endsWith('\n'))
})

test('打包产出三个资产且会清空旧产物', async () => {
  const dir = await tempDir('pack')
  try {
    const binaryPath = path.join(dir, 'fwin.exe')
    await fs.writeFile(binaryPath, Buffer.from('fwin binary bytes'))
    const outDir = path.join(dir, 'out')
    await fs.mkdir(outDir, { recursive: true })
    await fs.writeFile(path.join(outDir, 'fwin-v0.0.1-stale.zip'), 'stale')

    const assets = await packReleaseAssets({
      binaryPath,
      version: '0.2.0',
      outDir,
      platform: 'win32',
      arch: 'x64',
    })
    assert.deepEqual(assets.map(asset => path.basename(asset)), [
      'fwin.exe',
      'fwin-v0.2.0-win32-x64.zip',
      'SHA256SUMS.txt',
    ])
    const names = (await fs.readdir(outDir)).sort()
    assert.deepEqual(names, ['SHA256SUMS.txt', 'fwin-v0.2.0-win32-x64.zip', 'fwin.exe'])
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('条目模板字段齐全且可拦下缺字段模板', () => {
  const entry = buildEntryTemplate()
  assert.equal(entry.id, 'fwin')
  assert.equal(entry.name, 'FastWindow CLI v{{version}}')
  assert.equal(entry.version, '{{version}}')
  assert.equal(entry.tag, '{{tag}}')
  assert.equal(entry.assets, '{{assets}}')
  assert.equal(entry.description, CLI_RELEASE_DESCRIPTION)
  assert.doesNotThrow(() => assertEntryTemplateComplete(entry))

  const { version: _omitted, ...missingVersion } = entry
  assert.throws(() => assertEntryTemplateComplete(missingVersion), /version/)
  assert.throws(() => assertEntryTemplateComplete({ ...entry, id: '' }), /id/)
})

test('参数解析默认不 dry-run 且拒绝未知参数', () => {
  const opts = parseFwinReleaseArgs(['node', 'script'], 'cmd')
  assert.equal(opts.dryRun, false)
  assert.equal(opts.noBuild, false)
  assert.ok(opts.outDir.endsWith('.fwin-release'))

  assert.throws(() => parseFwinReleaseArgs(['node', 'script', '--nope'], 'cmd'), /未知参数/)
})

test('eucli-release 可用性探测与用法提示使用无状态 --version 检查', () => {
  assert.deepEqual(EUCLI_RELEASE_VERSION_ARGS, ['--version'])
  const usage = fwinReleaseUsage()
  assert.match(usage, /eucli-release --version/)
  assert.doesNotMatch(usage, /target list/)
})

test('eucli-release 调用参数采用完整无状态参数集（不含 --target）', () => {
  const baseArgs = buildEucliReleaseArgs({
    version: '0.2.0',
    entryPath: '/tmp/entry.json',
    assets: ['/tmp/fwin.exe', '/tmp/fwin-v0.2.0-win32-x64.zip', '/tmp/SHA256SUMS.txt'],
  })
  assert.equal(baseArgs.includes('--target'), false)
  assert.deepEqual(baseArgs, [
    'publish',
    '--release-repo',
    'eucli-projects/fast-window',
    '--tag-template',
    '{id}-v{version}',
    '--id',
    'fwin',
    '--version',
    '0.2.0',
    '--name',
    'FastWindow CLI v0.2.0',
    '--description',
    CLI_RELEASE_DESCRIPTION,
    '--entry',
    '/tmp/entry.json',
    '--asset',
    '/tmp/fwin.exe',
    '--asset',
    '/tmp/fwin-v0.2.0-win32-x64.zip',
    '--asset',
    '/tmp/SHA256SUMS.txt',
    '--index-repo',
    'eucli-projects/eucli-cli-release',
    '--index-branch',
    'main',
    '--index-mode',
    'aggregate-array',
    '--index-file',
    'catalog.json',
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
  ])

  const flagArgs = buildEucliReleaseArgs({
    version: '0.2.0',
    entryPath: '/tmp/entry.json',
    assets: ['/tmp/fwin.exe'],
    dryRun: true,
    force: true,
  })
  assert.deepEqual(flagArgs.slice(-2), ['--dry-run', '--force'])
})
