import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { parseArgs, resolveActionCommand } from '../run-eucli-actions.mjs'

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(TESTS_DIR, '..', '..')
const RUNNER_PATH = path.join(REPO_ROOT, 'scripts', 'run-eucli-actions.mjs')

function runCli(args, options = {}) {
  return spawnSync(process.execPath, [RUNNER_PATH, ...args], {
    cwd: options.cwd ?? REPO_ROOT,
    encoding: 'utf8',
    windowsHide: true,
    env: options.env ?? process.env,
  })
}

function withTempManifest(actions, fn) {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'run-eucli-actions-'))
  const manifestPath = path.join(tempDir, 'eucli-run.json')
  fs.writeFileSync(manifestPath, `${JSON.stringify({ actions }, null, 2)}\n`, 'utf8')
  try {
    return fn(tempDir, manifestPath)
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true })
  }
}

test('parseArgs 解析 --list、--manifest 与动作名列表', () => {
  assert.deepEqual(parseArgs(['--list']), {
    help: false,
    list: true,
    manifestPath: '',
    names: [],
  })
  assert.deepEqual(parseArgs(['--manifest', 'custom.json', 'verify-static', 'verify-unit']), {
    help: false,
    list: false,
    manifestPath: 'custom.json',
    names: ['verify-static', 'verify-unit'],
  })
  assert.throws(() => parseArgs(['--unknown']), /未知参数/)
})

test('resolveActionCommand 支持字符串与对象命令，拒绝未知和空动作', () => {
  const actions = {
    simple: 'echo ok',
    package: { command: 'pnpm run --silent build:app:package', artifact: {} },
    empty: '   ',
  }
  assert.equal(resolveActionCommand(actions, 'simple'), 'echo ok')
  assert.equal(resolveActionCommand(actions, 'package'), 'pnpm run --silent build:app:package')
  assert.throws(() => resolveActionCommand(actions, 'missing'), /未知动作/)
  assert.throws(() => resolveActionCommand(actions, 'empty'), /动作缺少命令/)
})

test('--list 输出仓根 eucli-run.json 声明的全部核心动作', () => {
  const result = runCli(['--list'])
  assert.equal(result.status, 0, result.stderr)
  const names = result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
  for (const required of [
    'verify-static',
    'verify-unit',
    'verify-fast',
    'atom-test-ci-route',
    'atom-verify-isolation',
    'verify-instances',
    'verify-instances-local',
    'verify-all',
    'verify-all-local',
    'ci-status',
    'ci-watch',
  ]) {
    assert.ok(names.includes(required), `缺少动作：${required}`)
  }
})

test('支持串行执行与嵌套组合动作', () => {
  const runnerQuoted = JSON.stringify(RUNNER_PATH)
  withTempManifest(
    {
      stepA: `${JSON.stringify(process.execPath)} -e "require('node:fs').appendFileSync('trace.txt','A\\n')"`,
      stepB: {
        command: `${JSON.stringify(process.execPath)} -e "require('node:fs').appendFileSync('trace.txt','B\\n')"`,
      },
      composite: `${JSON.stringify(process.execPath)} ${runnerQuoted} --manifest eucli-run.json stepA stepB`,
    },
    (tempDir, manifestPath) => {
      const result = runCli(['--manifest', manifestPath, 'composite'], { cwd: tempDir })
      assert.equal(result.status, 0, result.stderr)
      const trace = fs.readFileSync(path.join(tempDir, 'trace.txt'), 'utf8')
      assert.equal(trace, 'A\nB\n')
    },
  )
})

test('动作失败时立即透传退出码并阻断后续动作', () => {
  withTempManifest(
    {
      failStep: `${JSON.stringify(process.execPath)} -e "process.exit(7)"`,
      afterFail: `${JSON.stringify(process.execPath)} -e "require('node:fs').writeFileSync('ran.txt','yes')"`,
    },
    (tempDir, manifestPath) => {
      const result = runCli(['--manifest', manifestPath, 'failStep', 'afterFail'], { cwd: tempDir })
      assert.equal(result.status, 7)
      assert.equal(fs.existsSync(path.join(tempDir, 'ran.txt')), false)
    },
  )
})

test('检测到循环引用时拒绝执行并返回退出码 2', () => {
  const runnerQuoted = JSON.stringify(RUNNER_PATH)
  withTempManifest(
    {
      loopA: `${JSON.stringify(process.execPath)} ${runnerQuoted} --manifest eucli-run.json loopB`,
      loopB: `${JSON.stringify(process.execPath)} ${runnerQuoted} --manifest eucli-run.json loopA`,
    },
    (tempDir, manifestPath) => {
      const result = runCli(['--manifest', manifestPath, 'loopA'], { cwd: tempDir })
      assert.equal(result.status, 2)
      assert.match(result.stderr, /循环引用/)
    },
  )
})
