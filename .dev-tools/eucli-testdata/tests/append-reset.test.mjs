import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'

import {
  appJsonPath,
  exists,
  makeTempDir,
  markerPath,
  readJson,
  registryPath,
  runCli,
} from './helpers.mjs'

function generate(out, args) {
  const result = runCli(['generate', '--out', out, ...args])
  assert.equal(result.status, 0, `${result.stderr}\n${result.stdout}`)
  return result
}

test('--append：同集重复追加不产生重复登记，批次递增', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'showcase'])
  const first = generate(out, ['--preset', 'showcase', '--append', '--json'])
  const summary = JSON.parse(first.stdout)
  assert.equal(summary.mode, 'append')
  assert.equal(summary.batch, 2)
  assert.equal(summary.appsAdded, 0)
  assert.equal(summary.filesWritten, 0)

  const records = readJson(registryPath(out))
  assert.equal(records.length, 6)
  assert.equal(new Set(records.map(record => record.id)).size, 6)
  assert.equal(readJson(markerPath(out)).batch, 2)
})

test('--append：批次隔离，不同批次新增不同应用', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'minimal'])
  generate(out, ['--preset', 'stress', '--count', '4', '--append'])
  generate(out, ['--preset', 'stress', '--count', '4', '--append'])

  const records = readJson(registryPath(out))
  assert.equal(records.length, 8)
  assert.deepEqual(records.map(record => record.id), [
    'bulk-b2-001', 'bulk-b2-002', 'bulk-b2-003', 'bulk-b2-004',
    'bulk-b3-001', 'bulk-b3-002', 'bulk-b3-003', 'bulk-b3-004',
  ])
  assert.equal(new Set(records.map(record => record.id)).size, 8)
})

test('--append：不覆盖用户改过的宿主配置，并补齐缺失键', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'minimal'])
  const configPath = appJsonPath(out)
  const config = readJson(configPath)
  config.mainWindowFocusMode = 'alwaysOnTop'
  config.userCustomKey = 'keep-me'
  fs.writeFileSync(configPath, `${JSON.stringify(config, null, 2)}\n`, 'utf8')

  generate(out, ['--preset', 'showcase', '--append'])
  const merged = readJson(configPath)
  assert.equal(merged.mainWindowFocusMode, 'alwaysOnTop')
  assert.equal(merged.userCustomKey, 'keep-me')
  assert.equal(merged.devConsolePort, 47821)
  // 既有 webview 顶层键优先：追加只补缺失键，不覆盖宿主已持久化的偏好。
  assert.equal(merged.webview.video.defaultRate, 1)
})

test('--reset：清空重建到确定状态，批次归 1', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'showcase'])
  generate(out, ['--preset', 'stress', '--count', '3', '--append'])
  assert.ok(fs.readdirSync(path.join(out, 'apps')).length > 6)

  generate(out, ['--preset', 'minimal', '--reset'])
  assert.deepEqual(readJson(registryPath(out)), [])
  assert.deepEqual(fs.readdirSync(path.join(out, 'apps')), [])
  const marker = readJson(markerPath(out))
  assert.equal(marker.batch, 1)
  assert.equal(marker.preset, 'minimal')
  assert.deepEqual(marker.topics, [])
})

test('--reset：陌生目录缺少标记文件时拒绝且不删除内容', (t) => {
  const out = path.join(makeTempDir(t), 'foreign')
  fs.mkdirSync(out)
  fs.writeFileSync(path.join(out, 'keep.txt'), 'precious', 'utf8')

  const result = runCli(['generate', '--out', out, '--preset', 'minimal', '--reset'])
  assert.equal(result.status, 2)
  assert.match(result.stderr, /标记文件/)
  assert.equal(fs.readFileSync(path.join(out, 'keep.txt'), 'utf8'), 'precious')
})

test('--reset：目标不存在时返回 2', (t) => {
  const out = path.join(makeTempDir(t), 'missing')
  const result = runCli(['generate', '--out', out, '--preset', 'minimal', '--reset'])
  assert.equal(result.status, 2)
  assert.match(result.stderr, /不存在/)
})

test('非空目录直接生成：拒绝并提示 --append / --reset', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'minimal'])
  const result = runCli(['generate', '--out', out, '--preset', 'showcase'])
  assert.equal(result.status, 2)
  assert.match(result.stderr, /--append/)
  assert.match(result.stderr, /--reset/)
})

test('空目录允许直接生成', (t) => {
  const out = path.join(makeTempDir(t), 'empty')
  fs.mkdirSync(out)
  generate(out, ['--preset', 'minimal'])
  assert.ok(exists(appJsonPath(out)))
})

test('--append：标记文件损坏或既有注册表非法时拒绝', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  generate(out, ['--preset', 'minimal'])

  const marker = readJson(markerPath(out))
  fs.writeFileSync(markerPath(out), '{ broken', 'utf8')
  const brokenMarker = runCli(['generate', '--out', out, '--preset', 'minimal', '--append'])
  assert.equal(brokenMarker.status, 2)
  assert.match(brokenMarker.stderr, /标记文件/)

  fs.writeFileSync(markerPath(out), `${JSON.stringify(marker, null, 2)}\n`, 'utf8')
  fs.writeFileSync(registryPath(out), '{"not":"an-array"}', 'utf8')
  const brokenRegistry = runCli(['generate', '--out', out, '--topic', 'registered-apps', '--append'])
  assert.equal(brokenRegistry.status, 1)
  assert.match(brokenRegistry.stderr, /注册表/)
})
