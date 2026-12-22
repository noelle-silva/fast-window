import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import {
  DEFAULT_DEV_SERVER_PORT,
  DEV_SERVER_PORT_ENV,
  devServerPort,
  readLaunchConfig,
} from '../lib/launch-config.mjs'
import { syncDevLaunchConfig } from '../sync-launch-config.mjs'

test('missing launch config falls back to default port 1420', async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'fw-launch-missing-'))
  try {
    const missing = path.join(dir, 'launch.local.json')
    assert.equal(readLaunchConfig(missing), null)
    assert.equal(devServerPort(missing, {}), DEFAULT_DEV_SERVER_PORT)
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('reads valid devServerPort, applies env precedence, and rejects invalid values', async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'fw-launch-valid-'))
  try {
    const file = path.join(dir, 'launch.local.json')
    await fs.writeFile(file, JSON.stringify({ instance: '192-test', devServerPort: 20123 }), 'utf8')
    assert.equal(devServerPort(file, {}), 20123)
    assert.equal(devServerPort(file, { [DEV_SERVER_PORT_ENV]: '20222' }), 20222)
    assert.throws(() => devServerPort(file, { [DEV_SERVER_PORT_ENV]: '0' }), /devServerPort/)

    await fs.writeFile(file, JSON.stringify({ devServerPort: 0 }), 'utf8')
    assert.throws(() => devServerPort(file, {}), /devServerPort/)

    await fs.writeFile(file, 'not-json', 'utf8')
    assert.throws(() => readLaunchConfig(file), /合法 JSON/)
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('syncDevLaunchConfig copies existing config and removes stale copy when absent', async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), 'fw-launch-sync-'))
  try {
    const src = path.join(dir, 'launch.local.json')
    const out = path.join(dir, 'debug')
    const dest = path.join(out, 'launch.local.json')

    await fs.writeFile(src, '{"instance":"a","devServerPort":20124}\n', 'utf8')
    const copied = await syncDevLaunchConfig({ source: src, targetDir: out })
    assert.equal(copied.synced, true)
    assert.equal(await fs.readFile(dest, 'utf8'), '{"instance":"a","devServerPort":20124}\n')

    await fs.rm(src)
    const cleaned = await syncDevLaunchConfig({ source: src, targetDir: out })
    assert.equal(cleaned.synced, false)
    await assert.rejects(() => fs.access(dest))
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})
