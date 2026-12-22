import assert from 'node:assert/strict'
import test from 'node:test'
import { createCiRouter, parseArgs, parseLsRemoteSHA, shortSHA } from '../router.mjs'

function createBufferWriter() {
  let text = ''
  return {
    write(chunk) {
      text += String(chunk)
    },
    toString() {
      return text
    },
  }
}

function createFakeRunner({ captures = {}, streamCode = 0, ghMissing = false } = {}) {
  const queues = new Map()
  for (const [key, list] of Object.entries(captures)) {
    queues.set(key, [...list])
  }
  const calls = []
  const keyOf = (name, args) => `${name} ${args.join(' ')}`

  return {
    calls,
    keyOf,
    capture(_dir, name, args = []) {
      calls.push({ kind: 'capture', name, args: [...args] })
      const key = keyOf(name, args)
      const queue = queues.get(key)
      if (!queue || queue.length === 0) {
        return { stdout: '', stderr: `unexpected command: ${key}`, exitCode: 1, error: null }
      }
      const res = queue.length > 1 ? queue.shift() : queue[0]
      return { stdout: '', stderr: '', exitCode: 0, error: null, ...res }
    },
    async stream(_dir, stdout, _stderr, name, args = []) {
      calls.push({ kind: 'stream', name, args: [...args] })
      stdout.write('watching...\n')
      return { exitCode: streamCode, error: null }
    },
    lookPath(name) {
      if (ghMissing && name === 'gh') return null
      return `/usr/bin/${name}`
    },
  }
}

function createTestHarness(runner, env = {}, clock = null) {
  const stdout = createBufferWriter()
  const stderr = createBufferWriter()
  let nowMs = 0
  const router = createCiRouter({
    root: '/tmp/repo',
    stdout,
    stderr,
    runner,
    getenv: (key) => env[key] ?? '',
    wait: async (ms) => {
      nowMs += ms
    },
    now: clock ?? (() => nowMs),
  })
  return { router, stdout, stderr }
}

function syncedGitCaptures(branch, sha) {
  return {
    'git --no-optional-locks status --porcelain=v1 --untracked-files=all': [{ stdout: '' }],
    'git symbolic-ref --short -q HEAD': [{ stdout: `${branch}\n` }],
    'git rev-parse HEAD': [{ stdout: `${sha}\n` }],
    [`git ls-remote --heads origin refs/heads/${branch}`]: [{ stdout: `${sha}\trefs/heads/${branch}\n` }],
  }
}

const SAMPLE_SHA = 'abcdef1234567890abcdef1234567890abcdef12'

test('parseArgs 支持单横线与双横线参数、钳制最小间隔并拒绝非法输入', () => {
  assert.deepEqual(
    parseArgs(['-action', 'verify-instances', '-local-action', 'verify-instances-local', '-interval', '5', '-rerun']),
    {
      root: '.',
      action: 'verify-instances',
      localAction: 'verify-instances-local',
      workflow: 'ci.yml',
      intervalSec: 10,
      forceRerun: true,
      help: false,
    },
  )
  assert.deepEqual(parseArgs(['--action=verify-all', '--workflow=custom.yml']), {
    root: '.',
    action: 'verify-all',
    localAction: 'verify-all-local',
    workflow: 'custom.yml',
    intervalSec: 30,
    forceRerun: false,
    help: false,
  })
  assert.throws(() => parseArgs(['--unknown']), /未知参数/)
  assert.throws(() => parseArgs(['positional']), /不接受位置参数/)
  assert.throws(() => parseArgs(['-interval', 'abc']), /整数秒数/)
  assert.equal(shortSHA(SAMPLE_SHA), 'abcdef1')
  assert.equal(parseLsRemoteSHA(`${SAMPLE_SHA}\trefs/heads/main\n`), SAMPLE_SHA)
})

test('防递归守卫：GITHUB_ACTIONS=true 或 CI=true 时拦截并提示 *-local（退出码 2）', async () => {
  for (const env of [{ GITHUB_ACTIONS: 'true' }, { CI: 'TRUE' }]) {
    const runner = createFakeRunner()
    const { router, stderr } = createTestHarness(runner, env)
    const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
    assert.equal(code, 2)
    assert.match(stderr.toString(), /verify-all-local/)
    assert.equal(runner.calls.length, 0)
  }
})

test('脏工作区时拦截，不擅自推送草稿（退出码 2）', async () => {
  const runner = createFakeRunner({
    captures: {
      'git --no-optional-locks status --porcelain=v1 --untracked-files=all': [{ stdout: ' M src/App.tsx\n' }],
    },
  })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
  assert.equal(code, 2)
  assert.match(stderr.toString(), /未提交改动/)
  assert.match(stderr.toString(), /verify-all-local/)
})

test('游离 HEAD 时拦截并提示切分支或改用 *-local（退出码 2）', async () => {
  const runner = createFakeRunner({
    captures: {
      'git --no-optional-locks status --porcelain=v1 --untracked-files=all': [{ stdout: '' }],
      'git symbolic-ref --short -q HEAD': [{ stdout: '', exitCode: 1 }],
    },
  })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-instances', localAction: 'verify-instances-local' })
  assert.equal(code, 2)
  assert.match(stderr.toString(), /游离 HEAD/)
  assert.match(stderr.toString(), /verify-instances-local/)
})

test('分支尚未推送到 origin 时拦截并给出 git push -u 指引（退出码 2）', async () => {
  const runner = createFakeRunner({
    captures: {
      'git --no-optional-locks status --porcelain=v1 --untracked-files=all': [{ stdout: '' }],
      'git symbolic-ref --short -q HEAD': [{ stdout: 'feat/demo\n' }],
      'git rev-parse HEAD': [{ stdout: `${SAMPLE_SHA}\n` }],
      'git ls-remote --heads origin refs/heads/feat/demo': [{ stdout: '' }],
    },
  })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-instances', localAction: 'verify-instances-local' })
  assert.equal(code, 2)
  assert.match(stderr.toString(), /git push -u origin feat\/demo/)
  assert.match(stderr.toString(), /verify-instances-local/)
})

test('本地 HEAD 与远端 origin/<branch> 不一致时拦截并提示推送（退出码 2）', async () => {
  const remoteSha = 'bbbbbbb222222233333334444444555555566666'
  const runner = createFakeRunner({
    captures: {
      'git --no-optional-locks status --porcelain=v1 --untracked-files=all': [{ stdout: '' }],
      'git symbolic-ref --short -q HEAD': [{ stdout: 'feat/demo\n' }],
      'git rev-parse HEAD': [{ stdout: `${SAMPLE_SHA}\n` }],
      'git ls-remote --heads origin refs/heads/feat/demo': [{ stdout: `${remoteSha}\trefs/heads/feat/demo\n` }],
    },
  })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
  assert.equal(code, 2)
  assert.match(stderr.toString(), /不一致/)
  assert.match(stderr.toString(), /git push origin feat\/demo/)
})

test('缺少 gh CLI 时拦截并给出 *-local 离线兜底提示（退出码 2）', async () => {
  const runner = createFakeRunner({
    captures: syncedGitCaptures('feat/demo', SAMPLE_SHA),
    ghMissing: true,
  })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
  assert.equal(code, 2)
  assert.match(stderr.toString(), /GitHub CLI/)
  assert.match(stderr.toString(), /verify-all-local/)
})

test('当前 HEAD 已有已完成的 success 记录时直接复用并返回 0（零重复触发）', async () => {
  const caps = {
    ...syncedGitCaptures('feat/demo', SAMPLE_SHA),
    'gh run list --workflow ci.yml --branch feat/demo --limit 10 --json databaseId,headSha,status,conclusion,url,event': [
      {
        stdout: JSON.stringify([
          {
            databaseId: 999,
            headSha: SAMPLE_SHA,
            status: 'completed',
            conclusion: 'success',
            url: 'https://example.test/runs/999',
            event: 'push',
          },
        ]),
      },
    ],
    'gh run view 999': [{ stdout: '✓ Verify & Package (Windows)\n' }],
  }
  const runner = createFakeRunner({ captures: caps })
  const { router, stdout } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
  assert.equal(code, 0)
  assert.match(stdout.toString(), /Verify & Package/)
  assert.match(stdout.toString(), /云端 CI 已通过/)
  assert.equal(
    runner.calls.some((c) => c.args[0] === 'workflow'),
    false,
  )
})

test('当前 HEAD 已有已完成的失败记录时输出 --log-failed 末尾并返回 1', async () => {
  const caps = {
    ...syncedGitCaptures('feat/demo', SAMPLE_SHA),
    'gh run list --workflow ci.yml --branch feat/demo --limit 10 --json databaseId,headSha,status,conclusion,url,event': [
      {
        stdout: JSON.stringify([
          {
            databaseId: 888,
            headSha: SAMPLE_SHA,
            status: 'completed',
            conclusion: 'failure',
            url: 'https://example.test/runs/888',
            event: 'push',
          },
        ]),
      },
    ],
    'gh run view 888': [{ stdout: 'X Verify & Package (Windows)\n' }],
    'gh run view 888 --log-failed': [{ stdout: 'FAIL | verify-isolation\n' }],
  }
  const runner = createFakeRunner({ captures: caps })
  const { router, stderr } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local' })
  assert.equal(code, 1)
  assert.match(stderr.toString(), /FAIL \| verify-isolation/)
})

test('运行中的 CI 以 30 秒低频间隔接管，失败时补打 --log-failed 末尾', async () => {
  const caps = {
    ...syncedGitCaptures('feat/demo', SAMPLE_SHA),
    'gh run list --workflow ci.yml --branch feat/demo --limit 10 --json databaseId,headSha,status,conclusion,url,event': [
      {
        stdout: JSON.stringify([
          {
            databaseId: 777,
            headSha: SAMPLE_SHA,
            status: 'in_progress',
            conclusion: '',
            url: 'https://example.test/runs/777',
            event: 'push',
          },
        ]),
      },
    ],
    'gh run view 777 --log-failed': [{ stdout: 'boom on windows\n' }],
  }
  const runnerPass = createFakeRunner({ captures: caps, streamCode: 0 })
  const harnessPass = createTestHarness(runnerPass)
  assert.equal(
    await harnessPass.router.run({ action: 'verify-all', localAction: 'verify-all-local', intervalSec: 30 }),
    0,
  )
  const watchCall = runnerPass.calls.find((c) => c.kind === 'stream')
  assert.equal(runnerPass.keyOf(watchCall.name, watchCall.args), 'gh run watch 777 --interval 30 --exit-status')

  const runnerFail = createFakeRunner({ captures: caps, streamCode: 1 })
  const harnessFail = createTestHarness(runnerFail)
  assert.equal(
    await harnessFail.router.run({ action: 'verify-all', localAction: 'verify-all-local', intervalSec: 30 }),
    1,
  )
  assert.match(harnessFail.stderr.toString(), /boom on windows/)
})

test('当前提交尚未入队时等待复查并自动触发 workflow_dispatch 后接管', async () => {
  const listKey =
    'gh run list --workflow ci.yml --branch topic/custom --limit 10 --json databaseId,headSha,status,conclusion,url,event'
  const caps = {
    ...syncedGitCaptures('topic/custom', SAMPLE_SHA),
    [listKey]: [
      { stdout: '[]' },
      { stdout: '[]' },
      {
        stdout: JSON.stringify([
          {
            databaseId: 555,
            headSha: SAMPLE_SHA,
            status: 'queued',
            conclusion: '',
            url: 'https://example.test/runs/555',
            event: 'workflow_dispatch',
          },
        ]),
      },
    ],
    'gh workflow run ci.yml --ref topic/custom': [{ stdout: '' }],
  }
  const runner = createFakeRunner({ captures: caps, streamCode: 0 })
  const { router, stdout } = createTestHarness(runner)
  const code = await router.run({ action: 'verify-all', localAction: 'verify-all-local', intervalSec: 30 })
  assert.equal(code, 0)
  assert.match(stdout.toString(), /正在手动触发 ci\.yml/)
  assert.match(stdout.toString(), /Run #555/)
})

test('-rerun 时跳过既有完成记录，强制触发新 Run 并排除旧 databaseId', async () => {
  const listKey =
    'gh run list --workflow ci.yml --branch feat/demo --limit 10 --json databaseId,headSha,status,conclusion,url,event'
  const caps = {
    ...syncedGitCaptures('feat/demo', SAMPLE_SHA),
    [listKey]: [
      {
        stdout: JSON.stringify([
          {
            databaseId: 900,
            headSha: SAMPLE_SHA,
            status: 'completed',
            conclusion: 'success',
            url: 'https://example.test/runs/900',
            event: 'push',
          },
        ]),
      },
      {
        stdout: JSON.stringify([
          {
            databaseId: 901,
            headSha: SAMPLE_SHA,
            status: 'queued',
            conclusion: '',
            url: 'https://example.test/runs/901',
            event: 'workflow_dispatch',
          },
          {
            databaseId: 900,
            headSha: SAMPLE_SHA,
            status: 'completed',
            conclusion: 'success',
            url: 'https://example.test/runs/900',
            event: 'push',
          },
        ]),
      },
    ],
    'gh workflow run ci.yml --ref feat/demo': [{ stdout: '' }],
  }
  const runner = createFakeRunner({ captures: caps, streamCode: 0 })
  const { router, stdout } = createTestHarness(runner)
  const code = await router.run({
    action: 'verify-all',
    localAction: 'verify-all-local',
    intervalSec: 30,
    forceRerun: true,
  })
  assert.equal(code, 0)
  assert.match(stdout.toString(), /Run #901/)
})
