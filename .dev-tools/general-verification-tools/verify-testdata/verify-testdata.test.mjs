import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'

import { isHostUiWindow } from '../lib/process-probe.mjs'
import {
  assertShowcaseListed,
  buildRegisterNegativeCases,
  findAncestorManifest,
  hashTree,
  parseAppsCount,
  parseVerifyArgs,
  sampleHasTraversalMember,
} from './lib/invariants.mjs'

function makeTempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'fw-verify-testdata-unit-'))
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }))
  return dir
}

test('parseVerifyArgs：默认值、managed 与 skip-build', () => {
  assert.deepEqual(parseVerifyArgs([]), { managed: false, skipBuild: false, help: false })
  assert.deepEqual(parseVerifyArgs(['--managed', '--skip-build']), {
    managed: true,
    skipBuild: true,
    help: false,
  })
  assert.equal(parseVerifyArgs(['--help']).help, true)
  assert.throws(() => parseVerifyArgs(['--unknown']), /不认识的参数/)
})

test('parseAppsCount：只认标准清单头', () => {
  assert.equal(parseAppsCount('已注册 6 个应用，其中 0 个运行中'), 6)
  assert.equal(parseAppsCount('暂无已注册应用'), null)
  assert.equal(parseAppsCount('乱码'), null)
})

test('assertShowcaseListed：数量、id、名称全部命中才通过', () => {
  const records = [
    { id: 'showcase-notes', name: '灵感速记 🧪' },
    { id: 'showcase-indexer', name: '知识索引服务 📚' },
  ]
  const output = [
    '已注册 2 个应用，其中 0 个运行中',
    '',
    '  ○ 灵感速记 🧪    showcase-notes  未运行',
    '  ○ 知识索引服务 📚  showcase-indexer  未运行',
  ].join('\n')

  assert.equal(assertShowcaseListed(output, records), 2)
  assert.throws(() => assertShowcaseListed(output, [...records, { id: 'x', name: 'X' }]), /数量/)
  assert.throws(() => assertShowcaseListed(output.replace('showcase-notes', 'other'), records), /id/)
  assert.throws(() => assertShowcaseListed(output.replace('灵感速记 🧪', '改名'), records), /名称/)
})

test('buildRegisterNegativeCases：四个坏包样本各就各位', (t) => {
  const root = makeTempDir(t)
  const cases = buildRegisterNegativeCases(root)
  assert.deepEqual(cases.map(item => item.label), [
    'missing-manifest',
    'invalid-type',
    'identity-mismatch',
    'path-traversal-zip',
  ])
  for (const item of cases) {
    assert.ok(path.isAbsolute(item.path))
    assert.ok(item.expected.length > 0)
  }
})

test('findAncestorManifest：命中最近的祖先清单', (t) => {
  const root = makeTempDir(t)
  const deep = path.join(root, 'deep', 'deeper')
  fs.mkdirSync(deep, { recursive: true })
  fs.writeFileSync(path.join(root, 'fw-app.json'), '{}', 'utf8')
  assert.equal(findAncestorManifest(deep), path.join(root, 'fw-app.json'))

  fs.writeFileSync(path.join(root, 'deep', 'fw-app.json'), '{}', 'utf8')
  assert.equal(findAncestorManifest(deep), path.join(root, 'deep', 'fw-app.json'))
})

test('isHostUiWindow：过滤运行时辅助窗口，保留真实宿主窗口', () => {
  assert.equal(isHostUiWindow({ className: 'Tao Thread Event Target' }), false)
  assert.equal(isHostUiWindow({ className: 'UAC Input Indicator' }), false)
  assert.equal(isHostUiWindow({ className: 'UAC_InputIndicatorOverlayWnd' }), false)
  assert.equal(isHostUiWindow({ className: 'Window Class' }), true)
  assert.equal(isHostUiWindow({ className: 'Chrome_WidgetWin_1' }), true)
})

test('sampleHasTraversalMember：识别 STORE 样本中的 ../ 成员', () => {
  const malicious = Buffer.from('PK\x03\x04  ../escaped-traversal.txt  data', 'utf8')
  const benign = Buffer.from('PK\x03\x04  safe.txt  data', 'utf8')
  assert.equal(sampleHasTraversalMember(malicious), true)
  assert.equal(sampleHasTraversalMember(benign), false)
})

test('hashTree：同内容同哈希，内容变化即变化', (t) => {
  const root = makeTempDir(t)
  fs.mkdirSync(path.join(root, 'nested'))
  fs.writeFileSync(path.join(root, 'nested', 'a.txt'), 'alpha', 'utf8')
  const first = hashTree(root)
  assert.equal(hashTree(root), first)
  fs.writeFileSync(path.join(root, 'nested', 'a.txt'), 'beta', 'utf8')
  assert.notEqual(hashTree(root), first)
})
