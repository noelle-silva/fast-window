// run() 的启动策略：先直接启动，跑不起来再交给命令行解释器。
//
// 这里不测「某个具体工具能不能用」，那依赖本机装了什么；
// 要保证的是这条策略本身的两个承诺：
//   1. 批处理包装的工具与真正可执行文件走同一条调用路径；
//   2. 命令跑了但失败时不会被重试，真实错误不会被盖掉。
import assert from 'node:assert/strict'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { passthroughArgs, run } from '../lib/host-support.mjs'

async function tempDir(name) {
  return fs.mkdtemp(path.join(os.tmpdir(), `host-support-${name}-`))
}

const isWindows = process.platform === 'win32'
const nodeExe = process.execPath

test('能直接启动真正的可执行文件', async () => {
  await run(nodeExe, ['-e', 'process.exit(0)'], process.cwd(), { stdio: 'ignore' })
})

test('拒绝执行时不吞掉错误', async () => {
  // 命令跑了但退出码非零属于业务失败：必须把退出码带出来。
  await assert.rejects(
    () => run(nodeExe, ['-e', 'process.exit(3)'], process.cwd(), { stdio: 'ignore' }),
    /failed with exit 3/
  )
})

test('失败的命令不会被重试成两次', async () => {
  // 用一个会写文件的命令：真被重试，文件里就会有两行。
  const dir = await tempDir('once')
  try {
    const marker = path.join(dir, 'marker.txt')
    const script = `require('node:fs').appendFileSync(${JSON.stringify(marker)}, 'x\\n'); process.exit(1)`
    await assert.rejects(() => run(nodeExe, ['-e', script], process.cwd(), { stdio: 'ignore' }))
    const lines = (await fs.readFile(marker, 'utf8')).trim().split('\n')
    assert.equal(lines.length, 1, '业务失败不应被重试')
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('只在 Windows 上对批处理包装的工具回退到命令行解释器', { skip: !isWindows }, async () => {
  // 造一个批处理垫片：直接启动必然失败，只能靠解释器跑。
  const dir = await tempDir('shim')
  try {
    const shim = path.join(dir, 'probe-tool.cmd')
    await fs.writeFile(shim, '@echo off\r\nexit /b 0\r\n')
    await run(shim, [], process.cwd(), { stdio: 'ignore' })
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('名字能被直接解析时不必经过解释器', { skip: !isWindows }, async () => {
  // 同一个工具以不带扩展名的名字调用：直接启动能成，就不该走解释器。
  const dir = await tempDir('shim-name')
  try {
    const shim = path.join(dir, 'probe-tool.cmd')
    await fs.writeFile(shim, '@echo off\r\nexit /b 0\r\n')
    const originalPath = process.env.PATH
    process.env.PATH = `${dir}${path.delimiter}${originalPath || ''}`
    try {
      await run('probe-tool', [], process.cwd(), { stdio: 'ignore' })
    } finally {
      process.env.PATH = originalPath
    }
  } finally {
    await fs.rm(dir, { recursive: true, force: true })
  }
})

test('不存在的工具会报错而不是静默通过', async () => {
  const error = await run('definitely-not-a-real-tool-xyz', [], process.cwd(), {
    stdio: 'ignore',
  }).catch(err => err)
  assert.ok(error instanceof Error, '找不到工具时必须报错')
  // 解释器只会说「不是内部或外部命令」，那不带命令名：
  // 报错里必须留下第一次直接启动的原因，才看得出是哪个名字没找到。
  assert.match(error.message, /definitely-not-a-real-tool-xyz/)
  if (isWindows) assert.match(error.message, /ENOENT/, 'Windows 上应附带直接启动的失败原因')
})

// passthroughArgs 抹平 pnpm 与 npm 的参数传递差异。
//
// pnpm run x -- a b 会把分隔符本身传进来，npm 不会；
// 两种入口必须得到同一份参数，否则切换包管理器就会改变脚本收到的输入。
test('透传参数忽略 pnpm 保留的分隔符', () => {
  assert.deepEqual(passthroughArgs(['node', 's', '--', 'dev']), ['dev'])
})

test('透传参数与 npm 的传递结果一致', () => {
  assert.deepEqual(passthroughArgs(['node', 's', 'dev', '--fast']), ['dev', '--fast'])
})

test('透传参数保留脚本内部的参数分隔符', () => {
  // tauri 自身用 -- 分隔 wrapper 参数与透传参数，剥掉的只能是最外层那一个。
  assert.deepEqual(
    passthroughArgs(['node', 's', '--', 'build', '--', '--port', '1']),
    ['build', '--', '--port', '1'],
  )
})

test('透传参数没有分隔符时原样返回', () => {
  assert.deepEqual(passthroughArgs(['node', 's']), [])
  assert.deepEqual(passthroughArgs(['node', 's', '--keep-version']), ['--keep-version'])
})
