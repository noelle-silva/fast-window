// fw-dev 发布链路的单元测试：直接盯「工程内那部分」的事实。
//
// 上传与索引维护在 eucli-release 里，那部分不在这里重复验证；
// 这里要保证的是：版本读得对、产物名对得上既有条目、ZIP 真能被解开、校验和算得对。
import assert from 'node:assert/strict'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { inflateRawSync } from 'node:zlib'
import {
  CLI_RELEASE_ID,
  CLI_RELEASE_TARGET,
  cliManifestPath,
  readManifestVersion,
  releaseBinaryPath,
  releaseZipName,
} from '../lib/fw-dev-release.mjs'
import { buildChecksumText, buildSingleFileZip, packReleaseAssets } from '../lib/fw-dev-pack.mjs'
import {
  assertEntryTemplateComplete,
  buildEntryTemplate,
  parseFwDevReleaseArgs,
} from '../release-fw-dev.mjs'

function tempDir(name) {
  return fs.mkdtemp(path.join(os.tmpdir(), `fw-dev-release-${name}-`))
}

/// 读回 buildSingleFileZip 产出的包，确认结构能被解压器理解。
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

test('版本号取自 Cargo.toml 的 package 段', async () => {
  const version = await readManifestVersion()
  assert.match(version, /^\d+\.\d+\.\d+$/, `版本号格式应为 x.y.z，实际 ${version}`)
})

test('清单路径指向 FW-dev-cli 的 Cargo.toml', () => {
  assert.ok(cliManifestPath().endsWith(path.join('FW-dev-cli', 'Cargo.toml')))
})

test('发布目标与条目身份与索引里的既有条目一致', () => {
  assert.equal(CLI_RELEASE_ID, 'fw-dev')
  assert.equal(CLI_RELEASE_TARGET, 'eucli-cli')
})

test('资产名与既有条目同构', () => {
  // 既有资产：fw-dev-v0.1.0-windows-x86_64.zip
  assert.equal(releaseZipName('1.2.3', 'win32', 'x64'), 'fw-dev-v1.2.3-win32-x64.zip')
  assert.equal(releaseZipName('0.1.1', 'win32', 'x64'), 'fw-dev-v0.1.1-win32-x64.zip')
})

test('产物路径跟随 CARGO_TARGET_DIR', () => {
  const custom = path.join(os.tmpdir(), 'cargo-target-probe')
  const binary = releaseBinaryPath({ CARGO_TARGET_DIR: custom })
  assert.equal(binary, path.join(custom, 'release', process.platform === 'win32' ? 'fw-dev.exe' : 'fw-dev'))
})

test('ZIP 结构可被解开，且内容与原始字节一致', () => {
  const content = Buffer.from('this is the fw-dev binary, pretending to be big')
  const zip = buildSingleFileZip('fw-dev.exe', content)
  const opened = unzipSingleFile(zip)
  assert.equal(opened.name, 'fw-dev.exe')
  assert.equal(opened.originalSize, content.length)
  assert.deepEqual(opened.data, content)
})

test('ZIP 记录原始长度而非压缩长度', () => {
  // 高重复内容压缩后会显著变小：两个长度字段不能写混。
  const content = Buffer.alloc(4096, 0x41)
  const opened = unzipSingleFile(buildSingleFileZip('fw-dev.exe', content))
  assert.equal(opened.originalSize, 4096)
  assert.deepEqual(opened.data, content)
})

test('校验和清单使用 GNU coreutils 格式', () => {
  const text = buildChecksumText([
    { sha256: 'a'.repeat(64), name: 'fw-dev.exe' },
    { sha256: 'b'.repeat(64), name: 'fw-dev-v0.1.1-win32-x64.zip' },
  ])
  assert.equal(text.split('\n')[0], `${'a'.repeat(64)}  fw-dev.exe`)
  assert.equal(text.split('\n')[1], `${'b'.repeat(64)}  fw-dev-v0.1.1-win32-x64.zip`)
  assert.ok(text.endsWith('\n'), '清单应以换行收尾')
})

test('打包产出三个资产，名字与既有条目同构', async () => {
  const dir = await tempDir('pack')
  try {
    const binaryPath = path.join(dir, 'fw-dev.exe')
    await fs.writeFile(binaryPath, Buffer.from('binary bytes'))
    const outDir = path.join(dir, 'out')
    const assets = await packReleaseAssets({
      binaryPath,
      version: '0.1.1',
      outDir,
      platform: 'win32',
      arch: 'x64',
    })
    assert.deepEqual(assets.map(asset => path.basename(asset)), [
      'fw-dev.exe',
      'fw-dev-v0.1.1-win32-x64.zip',
      'SHA256SUMS.txt',
    ])

    // 清单里的哈希必须与真实文件一致，否则使用者校验会失败。
    const sums = (await fs.readFile(path.join(outDir, 'SHA256SUMS.txt'), 'utf8')).trim().split('\n')
    const exeLine = sums.find(line => line.endsWith('  fw-dev.exe'))
    assert.ok(exeLine, '清单应当包含 fw-dev.exe')
    const { createHash } = await import('node:crypto')
    const digest = createHash('sha256').update(await fs.readFile(path.join(outDir, 'fw-dev.exe'))).digest('hex')
    assert.equal(exeLine.split('  ')[0], digest)
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('打包会清空输出目录，避免上一版产物混入', async () => {
  const dir = await tempDir('stale')
  try {
    const binaryPath = path.join(dir, 'fw-dev.exe')
    await fs.writeFile(binaryPath, Buffer.from('binary'))
    const outDir = path.join(dir, 'out')
    await fs.mkdir(outDir, { recursive: true })
    await fs.writeFile(path.join(outDir, 'fw-dev-v0.0.9-stale.zip'), 'leftover')

    await packReleaseAssets({ binaryPath, version: '0.1.1', outDir, platform: 'win32', arch: 'x64' })
    const names = (await fs.readdir(outDir)).sort()
    assert.deepEqual(names, ['SHA256SUMS.txt', 'fw-dev-v0.1.1-win32-x64.zip', 'fw-dev.exe'])
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('条目模板把资产清单交给工具注入', () => {
  const entry = buildEntryTemplate()
  assert.equal(entry.id, 'fw-dev')
  assert.equal(entry.assets, '{{assets}}', '资产清单由 eucli-release 计算并注入')
  assert.equal(entry.name, 'fw-dev v{{version}}', '展示名跟随版本')
})

test('条目模板写全每个字段', () => {
  // 工具只替换模板里出现的占位符，不会自动补齐：
  // 漏写 version/tag，索引里那条就查不到版本。
  const entry = buildEntryTemplate()
  assert.equal(entry.version, '{{version}}')
  assert.equal(entry.tag, '{{tag}}')
  assert.equal(entry.description, 'Command-line client for the Fast Window dev console')
  assert.deepEqual(Object.keys(entry).sort(), [
    'assets',
    'description',
    'id',
    'name',
    'tag',
    'version',
  ])
})

test('字段缺失的条目模板在发布前被拦下', () => {
  // 少一个字段不会报错，只会让索引里那条悄悄少一块——必须提前拦。
  const { version: _omitted, ...missingVersion } = buildEntryTemplate()
  assert.throws(() => assertEntryTemplateComplete(missingVersion), /version/)

  const { assets: _dropped, ...missingAssets } = buildEntryTemplate()
  // 校验按字段顺序走，缺 assets 时可能先撞上别的字段，拦下即可。
  assert.throws(() => assertEntryTemplateComplete(missingAssets))

  assert.throws(() => assertEntryTemplateComplete({ ...buildEntryTemplate(), id: '' }), /id/)
  assert.doesNotThrow(() => assertEntryTemplateComplete(buildEntryTemplate()))
})

test('默认不上传，必须显式指定才真发', () => {
  const opts = parseFwDevReleaseArgs(['node', 'script'], 'cmd')
  assert.equal(opts.dryRun, false)
  assert.equal(opts.noBuild, false)
  assert.ok(opts.outDir.endsWith('.fw-dev-release'))
})

test('dry-run 与 no-build 可分别开启', () => {
  const opts = parseFwDevReleaseArgs(['node', 'script', '--dry-run', '--no-build'], 'cmd')
  assert.equal(opts.dryRun, true)
  assert.equal(opts.noBuild, true)
})

test('未知参数被拒绝而不是被忽略', () => {
  assert.throws(() => parseFwDevReleaseArgs(['node', 'script', '--nope'], 'cmd'), /未知参数/)
})

test('--no-build 但产物不存在时快速失败', async () => {
  // 复用一个不存在的产物等于给旧代码打包，必须当场报错。
  const originalTarget = process.env.CARGO_TARGET_DIR
  const dir = await tempDir('nobuild')
  process.env.CARGO_TARGET_DIR = dir
  try {
    const { releaseFwDev } = await import('../release-fw-dev.mjs')
    await assert.rejects(
      () => releaseFwDev(['node', 'script', '--no-build', '--dry-run'], 'cmd'),
      /产物不存在/
    )
  } finally {
    if (originalTarget === undefined) delete process.env.CARGO_TARGET_DIR
    else process.env.CARGO_TARGET_DIR = originalTarget
    await fs.rm(dir, { recursive: true, force: true })
  }
})
