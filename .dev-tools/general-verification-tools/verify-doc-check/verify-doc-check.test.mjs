import test from 'node:test'
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {
  REPO_ROOT,
  assertRepoRoot,
  buildCheckArgs,
  parseArgs,
  resolveEdmBin,
} from './run.mjs'

function createTempDir(t, prefix = 'fw-verify-doc-check-unit-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix))
  t.after(() => {
    fs.rmSync(dir, { recursive: true, force: true })
  })
  return dir
}

test('parseArgs 解析默认值与显式参数，并拦截未知或缺失参数', () => {
  assert.deepEqual(parseArgs([]), {
    help: false,
    root: '',
    edmBin: '',
    mode: 'source',
    maxDepth: null,
    strict: true,
  })
  assert.deepEqual(
    parseArgs(['--root', 'fixture', '--edm-bin', 'custom-edm', '--mode', 'auto', '--max-depth', '2', '--no-strict']),
    {
      help: false,
      root: 'fixture',
      edmBin: 'custom-edm',
      mode: 'auto',
      maxDepth: 2,
      strict: false,
    },
  )
  assert.equal(parseArgs(['--help']).help, true)
  assert.equal(parseArgs(['-h']).help, true)

  assert.throws(() => parseArgs(['--root']), /参数 --root 缺少取值/u)
  assert.throws(() => parseArgs(['--mode', '--root']), /参数 --mode 缺少取值/u)
  assert.throws(() => parseArgs(['--mode', 'wiki']), /未知扫描模式：wiki/u)
  assert.throws(() => parseArgs(['--max-depth', '-1']), /非法最大跳数：-1/u)
  assert.throws(() => parseArgs(['--unknown']), /未知参数：--unknown/u)
})

test('resolveEdmBin 按 CLI 参数 > EDM_BIN > PATH 三级优先级定位', () => {
  const cli = resolveEdmBin({
    cliValue: 'cli-edm',
    env: { EDM_BIN: 'env-edm', PATH: '/tools' },
    platform: 'linux',
    fileExists: () => true,
  })
  assert.deepEqual(cli, { bin: 'cli-edm', source: 'cli' })

  const env = resolveEdmBin({
    env: { EDM_BIN: 'env-edm', PATH: '/tools' },
    platform: 'linux',
    fileExists: () => true,
  })
  assert.deepEqual(env, { bin: 'env-edm', source: 'env' })

  const pathBin = path.posix.join('/tools', 'edm')
  const fromPath = resolveEdmBin({
    env: { PATH: ['/empty', '/tools'].join(':') },
    platform: 'linux',
    fileExists: (candidate) => candidate === pathBin,
  })
  assert.deepEqual(fromPath, { bin: pathBin, source: 'path' })
})

test('resolveEdmBin 在三级来源均缺失时给出可操作的定位提示', () => {
  assert.throws(
    () => resolveEdmBin({ env: { PATH: '' }, platform: 'linux', fileExists: () => false }),
    /无法定位 edm[\s\S]*--edm-bin[\s\S]*EDM_BIN[\s\S]*PATH/u,
  )
})

test('buildCheckArgs 正确组装默认严格命令与自定义跳数覆盖参数', () => {
  assert.deepEqual(
    buildCheckArgs({ mode: 'source', maxDepth: null, strict: true }, 'fixture'),
    ['check', '--mode', 'source', '--strict', 'fixture'],
  )
  assert.deepEqual(
    buildCheckArgs({ mode: 'auto', maxDepth: 2, strict: false }, 'fixture'),
    ['check', '--mode', 'auto', '--max-depth', '2', 'fixture'],
  )
  assert.throws(
    () => buildCheckArgs({ mode: 'source', maxDepth: -1, strict: true }, 'fixture'),
    /非法最大跳数/u,
  )
})

test('assertRepoRoot 显式拒绝缺少 package.json 或 README.md 的目录', (t) => {
  assert.doesNotThrow(() => assertRepoRoot(REPO_ROOT))

  const missingAll = createTempDir(t)
  assert.throws(
    () => assertRepoRoot(missingAll),
    /仓库根缺少必需文件（package\.json、README\.md）/u,
  )

  const missingReadme = createTempDir(t)
  fs.writeFileSync(path.join(missingReadme, 'package.json'), '{}\n')
  assert.throws(() => assertRepoRoot(missingReadme), /仓库根缺少必需文件（README\.md）/u)

  const complete = createTempDir(t)
  fs.writeFileSync(path.join(complete, 'package.json'), '{}\n')
  fs.writeFileSync(path.join(complete, 'README.md'), '# Demo\n')
  assert.doesNotThrow(() => assertRepoRoot(complete))

  assert.throws(() => assertRepoRoot(path.join(complete, 'missing')), /仓库根不存在或不是目录/u)
})

test('负向反证：真实 edm 必须拦下两跳文档（depth-exceeded）与死链（dead-link）', (t) => {
  const fixtureDir = createTempDir(t, 'fw-verify-doc-check-trap-')
  fs.mkdirSync(path.join(fixtureDir, 'docs'), { recursive: true })
  fs.writeFileSync(
    path.join(fixtureDir, 'README.md'),
    '# Root\n\n- [Docs](docs/README.md)\n- [Missing](missing.md)\n',
  )
  fs.writeFileSync(path.join(fixtureDir, 'docs', 'README.md'), '# Docs\n\n- [Deep](deep.md)\n')
  fs.writeFileSync(path.join(fixtureDir, 'docs', 'deep.md'), '# Deep\n')

  const { bin } = resolveEdmBin()
  const args = buildCheckArgs({ mode: 'source', maxDepth: null, strict: true }, fixtureDir)
  const result = spawnSync(bin, args, {
    cwd: fixtureDir,
    encoding: 'utf8',
    windowsHide: true,
  })

  assert.equal(result.error, undefined, `edm 无法执行：${result.error?.message || '未知原因'}`)
  assert.notEqual(result.status, 0, '真实 edm 未拦下两跳文档与死链')

  const output = `${result.stdout || ''}\n${result.stderr || ''}`
  assert.ok(output.includes('depth-exceeded'), `edm 输出缺少 depth-exceeded：\n${output}`)
  assert.ok(output.includes('dead-link'), `edm 输出缺少 dead-link：\n${output}`)
})
