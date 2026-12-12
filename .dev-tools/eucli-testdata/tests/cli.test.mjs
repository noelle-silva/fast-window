import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'

import { execute } from '../cli.mjs'
import { listPayload } from '../lib/catalog.mjs'
import { makeTempDir, runCli } from './helpers.mjs'

test('list：文本清单包含全部主题与预设', () => {
  const result = runCli(['list'])
  assert.equal(result.status, 0)
  const payload = listPayload()
  for (const topic of payload.topics) assert.match(result.stdout, new RegExp(topic.id))
  for (const preset of payload.presets) assert.match(result.stdout, new RegExp(preset.id))
  assert.match(result.stdout, /默认：preset=minimal seed=20261212 count=20/)
})

test('list --json：稳定字段与稳定顺序', () => {
  const first = runCli(['list', '--json'])
  const second = runCli(['list', '--json'])
  assert.equal(first.status, 0)
  assert.equal(first.stdout, second.stdout)
  const payload = JSON.parse(first.stdout)
  assert.equal(payload.ok, true)
  assert.equal(payload.name, 'eucli-testdata')
  assert.equal(payload.schemaVersion, 1)
  assert.equal(payload.marker, '.eucli-testdata.json')
  assert.deepEqual(payload.defaults, { preset: 'minimal', seed: 20261212, count: 20 })
  assert.deepEqual(payload.topics.map(topic => topic.id), [
    'registered-apps',
    'host-preferences',
    'bulk-random',
    'corrupt-config',
    'corrupt-packages',
  ])
  assert.deepEqual(payload.presets.map(preset => preset.id), ['minimal', 'showcase', 'stress', 'faults'])
  const stress = payload.presets.find(preset => preset.id === 'stress')
  assert.equal(stress.defaultCount, 60)
})

test('--help：退出码 0 且包含用法与路径防线', () => {
  for (const args of [['--help'], ['-h'], ['generate', '--help']]) {
    const result = runCli(args)
    assert.equal(result.status, 0, JSON.stringify(args))
    assert.match(result.stdout, /用法/)
    assert.match(result.stdout, /路径防线/)
  }
})

test('非法命令与非法参数统一返回退出码 2', () => {
  const cases = [
    [],
    ['explode'],
    ['list', '--unknown'],
    ['list', 'extra'],
    ['generate'],
    ['generate', '--out'],
    ['generate', '--out', '--json'],
    ['generate', '--out', 'x', '--unknown'],
    ['generate', '--out', 'x', '--preset', 'nope'],
    ['generate', '--out', 'x', '--topic', 'nope'],
    ['generate', '--out', 'x', '--seed', '-1'],
    ['generate', '--out', 'x', '--seed', '1.5'],
    ['generate', '--out', 'x', '--count', '0'],
    ['generate', '--out', 'x', '--count', '501'],
    ['generate', '--out', 'x', '--append', '--reset'],
    ['generate', '--out', 'x', '--out', 'y'],
    ['generate', '--out', 'x', '--json=1'],
  ]
  for (const args of cases) {
    assert.equal(execute(args).code, 2, `args=${JSON.stringify(args)}`)
  }
})

test('generate --json：输出机器可读摘要', (t) => {
  const out = makeTempDir(t)
  const target = path.join(out, 'data')
  const result = runCli(['generate', '--out', target, '--preset', 'minimal', '--json'])
  assert.equal(result.status, 0)
  const summary = JSON.parse(result.stdout)
  assert.equal(summary.ok, true)
  assert.equal(summary.outputDir, target)
  assert.equal(summary.preset, 'minimal')
  assert.equal(summary.mode, 'fresh')
  assert.equal(summary.batch, 1)
  assert.equal(summary.base, true)
  assert.ok(fs.existsSync(path.join(target, 'data', '__app', 'app.json')))
})
