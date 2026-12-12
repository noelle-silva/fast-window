import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'

import { SHOWCASE_APPS } from '../lib/app-packages.mjs'
import { TOPICS } from '../lib/catalog.mjs'
import { listZipEntries } from '../lib/zip.mjs'
import {
  appJsonPath,
  exists,
  makeTempDir,
  markerPath,
  readJson,
  registryPath,
  runCli,
} from './helpers.mjs'

const SAFE_ID = /^[A-Za-z0-9_-]+$/
const VERSION = /^\d+\.\d+\.\d+$/

function generate(t, args) {
  const root = makeTempDir(t)
  const out = path.join(root, 'dataset')
  const result = runCli(['generate', '--out', out, ...args])
  assert.equal(result.status, 0, `${result.stderr}\n${result.stdout}`)
  return out
}

test('minimal：只铺合法基底与空注册表', (t) => {
  const out = generate(t, ['--preset', 'minimal'])
  const config = readJson(appJsonPath(out))
  assert.equal(config.mainWindowFocusMode, 'autoHide')
  assert.equal(config.autoStart, false)
  assert.equal(typeof config.wakeShortcut, 'string')
  assert.ok(config.mainWindowBounds.width >= 200)
  assert.ok(config.browserWindowBounds.height >= 200)
  assert.deepEqual(readJson(registryPath(out)), [])

  const appsDir = path.join(out, 'apps')
  assert.ok(fs.statSync(appsDir).isDirectory())
  assert.deepEqual(fs.readdirSync(appsDir), [])

  const marker = readJson(markerPath(out))
  assert.equal(marker.generator, 'eucli-testdata')
  assert.equal(marker.preset, 'minimal')
  assert.equal(marker.base, true)
  assert.deepEqual(marker.topics, [])
  assert.equal(marker.batch, 1)
})

test('showcase：应用包、登记记录与宿主偏好全部符合真实契约', (t) => {
  const out = generate(t, ['--preset', 'showcase'])
  const records = readJson(registryPath(out))
  assert.equal(records.length, SHOWCASE_APPS.length)

  const kinds = new Set()
  for (const spec of SHOWCASE_APPS) {
    const packageDir = path.join(out, 'apps', spec.id, 'package')
    const manifest = readJson(path.join(packageDir, 'fw-app.json'))
    const exePath = path.join(packageDir, spec.executable)

    assert.ok(fs.existsSync(exePath), `缺少占位 exe：${exePath}`)
    assert.equal(manifest.type, spec.kind)
    assert.equal(manifest.id, spec.id)
    assert.equal(manifest.name, spec.name)
    assert.match(manifest.version, VERSION)
    assert.equal(manifest.package.windowsExecutable, spec.executable)
    assert.ok(Buffer.byteLength(manifest.package.icon, 'utf8') <= 8)
    assert.equal(manifest.commands.length, spec.commands.length)
    for (const command of manifest.commands) {
      assert.match(command.id, SAFE_ID)
      assert.ok(Buffer.byteLength(command.title, 'utf8') <= 80)
    }
    if (spec.kind === 'service-app') {
      assert.equal(manifest.service.ready.type, 'log')
      assert.ok(manifest.service.ready.match.length > 0)
      assert.equal(manifest.service.stop.type, 'terminate')
    } else {
      assert.equal(manifest.service, undefined)
    }
    kinds.add(spec.kind)
  }
  assert.deepEqual([...kinds].sort(), ['desktop-app', 'service-app'])

  const recordById = new Map(records.map(record => [record.id, record]))
  for (const spec of SHOWCASE_APPS) {
    const record = recordById.get(spec.id)
    assert.ok(record, `缺少登记记录：${spec.id}`)
    assert.equal(record.name, spec.name)
    assert.ok(path.isAbsolute(record.path))
    assert.ok(fs.existsSync(record.path), `登记路径不存在：${record.path}`)
    assert.equal(record.displayMode, spec.displayMode)
    assert.equal(record.autoStart, false)
    assert.equal(record.commands.length, spec.commands.length)
    // 登记记录只允许宿主 extract_persisted_app_record 认可的键。
    const allowed = new Set([
      'id', 'path', 'name', 'icon', 'displayMode', 'hotkey', 'hotkeyLaunchBehavior',
      'autoStart', 'windowX', 'windowY', 'windowWidth', 'windowHeight', 'commands',
    ])
    for (const key of Object.keys(record)) {
      assert.ok(allowed.has(key), `登记记录出现契约外字段：${spec.id}.${key}`)
    }
  }

  const config = readJson(appJsonPath(out))
  assert.equal(config.mainWindowFocusMode, 'normal')
  assert.equal(config.devConsolePort, 47821)
  assert.equal(config.webview.video.defaultRate, 1.25)
  assert.equal(config.webview.video.maxRate, 4)

  const wallpaper = readJson(path.join(out, 'data', '__app', 'storage', 'wallpaper.json'))
  assert.equal(wallpaper.enabled, true)
  assert.equal(wallpaper.activeId, 'showcase')
  const wallpaperFile = path.join(out, 'data', wallpaper.items[0].path)
  assert.ok(fs.existsSync(wallpaperFile))
  assert.equal(fs.readFileSync(wallpaperFile).subarray(0, 8).toString('hex'), '89504e470d0a1a0a')

  assert.ok(!readJson(markerPath(out)).topics.includes('bulk-random'))
})

test('stress：默认 60 个合成应用，种子与批次写入标记', (t) => {
  const out = generate(t, ['--preset', 'stress'])
  const marker = readJson(markerPath(out))
  assert.equal(marker.preset, 'stress')
  assert.equal(marker.count, 60)
  assert.deepEqual(marker.topics, ['bulk-random'])

  const records = readJson(registryPath(out))
  assert.equal(records.length, 60)
  assert.equal(new Set(records.map(record => record.id)).size, 60)
  assert.ok(records.every(record => /^bulk-b1-\d{3}$/.test(record.id)))
  assert.ok(records.some(record => record.name.includes('✨') || record.name.includes('📦')))
  assert.ok(records.every(record => fs.existsSync(record.path)))
})

test('faults：只落故障样本，不混入基底', (t) => {
  const out = generate(t, ['--preset', 'faults'])
  assert.ok(!exists(path.join(out, 'data')))
  assert.ok(!exists(path.join(out, 'apps')))
  const marker = readJson(markerPath(out))
  assert.equal(marker.base, false)
  assert.deepEqual(marker.topics, ['corrupt-config', 'corrupt-packages'])

  const brokenJson = fs.readFileSync(path.join(out, 'corrupt-config', 'broken-json', 'app.json'), 'utf8')
  assert.throws(() => JSON.parse(brokenJson))

  const invalidRegistry = readJson(path.join(out, 'corrupt-config', 'invalid-registry-types', 'registeredApps.json'))
  assert.ok(invalidRegistry.some(item => typeof item !== 'object' || item === null))
  assert.ok(invalidRegistry.some(item => item && typeof item.id !== 'string'))

  const [corruptBounds] = readJson(path.join(out, 'corrupt-config', 'out-of-range-window-bounds', 'registeredApps.json'))
  assert.ok(corruptBounds.windowX <= -9000 || corruptBounds.windowY >= 100000)
  assert.ok(corruptBounds.windowWidth < 200 || corruptBounds.windowHeight < 150)

  const invalidTypeManifest = readJson(path.join(out, 'corrupt-packages', 'invalid-type', 'package', 'fw-app.json'))
  assert.equal(invalidTypeManifest.type, 'daemon-app')
  assert.ok(exists(path.join(out, 'corrupt-packages', 'missing-manifest', 'placeholder.exe')))
  assert.ok(exists(path.join(out, 'corrupt-packages', 'identity-mismatch', 'package', 'undeclared.exe')))
  assert.ok(exists(path.join(out, 'corrupt-packages', 'identity-mismatch', 'package', 'declared.exe')))

  const zipPath = path.join(out, 'corrupt-packages', 'path-traversal', 'path-traversal.zip')
  const entries = listZipEntries(fs.readFileSync(zipPath))
  assert.ok(entries.includes('../escaped-traversal.txt'))
  assert.ok(entries.includes('fw-app.json'))
})

test('主题原子可自由叠加：--topic 在预设之上追加', (t) => {
  const out = generate(t, ['--preset', 'minimal', '--topic', 'bulk-random', '--count', '3'])
  const records = readJson(registryPath(out))
  assert.equal(records.length, 3)
  const marker = readJson(markerPath(out))
  assert.deepEqual(marker.topics, ['bulk-random'])
  assert.ok(TOPICS.some(topic => topic.id === 'bulk-random'))
})
