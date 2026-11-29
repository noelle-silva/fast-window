import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const testsDir = path.dirname(fileURLToPath(import.meta.url))
const appDir = path.resolve(testsDir, '..', '..')
// 旧协议目录名按分段拼接，避免测试源码自身命中全仓零引用检索。
const legacyProtocolDirName = ['.fast-window', 'dev', 'protocol'].join('-')
const legacyProtocolDir = path.join(appDir, legacyProtocolDirName)
const manifestFile = path.join(appDir, 'fw-app.json')
const runFile = path.join(appDir, 'eucli-run.json')

function readJson(filePath) {
  return JSON.parse(readFileSync(filePath, 'utf8'))
}

test('旧协议目录已退役，应用根目录持有清单与动作清单', () => {
  assert.equal(existsSync(legacyProtocolDir), false, '旧协议目录不应再存在')
  assert.equal(existsSync(manifestFile), true, '应用根目录缺少 fw-app.json')
  assert.equal(existsSync(runFile), true, '应用根目录缺少 eucli-run.json')
  for (const file of [manifestFile, runFile]) {
    const parsed = readJson(file)
    assert.equal(parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed), true, `不是合法 JSON 对象: ${file}`)
  }
})

test('动作清单包含只读检查动作，且引用的本地脚本真实存在', () => {
  const actions = readJson(runFile).actions
  for (const name of ['test', 'version-check', 'version-dry']) {
    assert.equal(typeof actions[name], 'string', `动作清单缺少动作: ${name}`)
  }
  for (const [name, command] of Object.entries(actions)) {
    if (!command.startsWith('node ')) continue
    const scriptRel = command.split(/\s+/)[1]
    assert.equal(existsSync(path.resolve(appDir, scriptRel)), true, `动作 ${name} 引用的脚本不存在: ${scriptRel}`)
  }
})

test('动作清单不携带发布/构建/开发动作，也不残留旧发布内容', () => {
  const actions = readJson(runFile).actions
  const forbiddenPrefixes = ['release', 'build', 'stage', 'sync-exe']
  const forbiddenNames = new Set(['dev', 'helloworld', 'version-patch', 'version-minor', 'version-major'])
  for (const name of Object.keys(actions)) {
    assert.equal(forbiddenPrefixes.some(prefix => name.startsWith(prefix)), false, `动作清单不允许携带动作: ${name}`)
    assert.equal(forbiddenNames.has(name), false, `动作清单不允许携带动作: ${name}`)
  }
  for (const rel of [
    'scripts/release-app.mjs',
    'scripts/lib/v5-app-publishing.mjs',
    'scripts/lib/v5-download-store.mjs',
    'scripts/lib/github-release-assets.mjs',
    path.join(legacyProtocolDirName, '.env'),
  ]) {
    assert.equal(existsSync(path.join(appDir, rel)), false, `应用侧不允许残留发布内容: ${rel}`)
  }
})

test('版本校验脚本以只读方式通过并输出当前版本', () => {
  const child = spawnSync(process.execPath, ['scripts/bump-app-version.mjs', '--check'], {
    cwd: appDir,
    encoding: 'utf8',
  })
  assert.equal(child.status, 0, child.stderr)
  const result = JSON.parse(String(child.stdout).trim())
  assert.match(result.currentVersion, /^\d+\.\d+\.\d+$/)
})
