import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import test from 'node:test'

import { findRepoRoot } from '../lib/paths.mjs'
import { makeTempDir, runCli } from './helpers.mjs'

const REPO_ROOT = findRepoRoot()

function rejected(rawPath, extraArgs = []) {
  const result = runCli(['generate', '--out', rawPath, '--preset', 'minimal', ...extraArgs])
  assert.equal(result.status, 2, `应当拒绝路径：${rawPath}\nstderr=${result.stderr}`)
  assert.ok(result.stderr.length > 0)
}

test('拒绝空路径', () => {
  rejected('')
  rejected('   ')
})

test('拒绝源码树内部目录', () => {
  rejected(REPO_ROOT)
  rejected(path.join(REPO_ROOT, '.dev-tools'))
  rejected(path.join(REPO_ROOT, '.dev-tools', 'eucli-testdata'))
  rejected(path.join(REPO_ROOT, 'src'))
})

test('拒绝包含仓库根的目录', () => {
  rejected(path.dirname(REPO_ROOT))
  rejected(path.dirname(path.dirname(REPO_ROOT)))
})

test('拒绝磁盘根目录', () => {
  rejected(path.parse(REPO_ROOT).root)
})

test('拒绝系统目录', () => {
  const systemRoot = process.env.SystemRoot || process.env.windir
  if (systemRoot) {
    rejected(systemRoot)
    rejected(path.join(systemRoot, 'Temp', 'fw-eucli-testdata-should-never-exist'))
  }
  if (process.env.ProgramFiles) {
    rejected(process.env.ProgramFiles)
  }
})

test('拒绝用户主目录与 AppData 本身', () => {
  rejected(os.homedir())
  for (const name of ['APPDATA', 'LOCALAPPDATA']) {
    const value = process.env[name]
    if (value) rejected(value)
  }
})

test('拒绝已存在的普通文件路径', (t) => {
  const dir = makeTempDir(t)
  const file = path.join(dir, 'not-a-directory.txt')
  fs.writeFileSync(file, 'x', 'utf8')
  rejected(file)
  assert.equal(fs.readFileSync(file, 'utf8'), 'x')
})

test('拒绝 UNC 网络路径（Windows）', () => {
  if (process.platform !== 'win32') return
  rejected('\\\\server\\share\\fw-testdata')
})

test('允许普通临时目录，并真实落盘', (t) => {
  const out = path.join(makeTempDir(t), 'dataset')
  const result = runCli(['generate', '--out', out, '--preset', 'minimal'])
  assert.equal(result.status, 0, result.stderr)
  assert.ok(fs.existsSync(path.join(out, 'data', '__app', 'app.json')))
})
