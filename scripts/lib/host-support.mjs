import crypto from 'node:crypto'
import fs from 'node:fs/promises'
import fssync from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'

// 宿主开发链共享底座：目录定位、进程运行、摘要与通用校验。
const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)

export const rootDir = path.resolve(__dirname, '..', '..')

export function isSafeId(id) {
  return /^[A-Za-z0-9_-]+$/.test(String(id || '').trim())
}

export function parseSemverStrict(raw) {
  const s = String(raw || '').trim()
  return /^\d+\.\d+\.\d+$/.test(s) ? s : ''
}

export function compareSemverStrict(aRaw, bRaw) {
  const a = String(aRaw || '').trim().split('.').map(Number)
  const b = String(bRaw || '').trim().split('.').map(Number)
  if (a.length !== 3 || b.length !== 3 || !parseSemverStrict(aRaw) || !parseSemverStrict(bRaw)) {
    throw new Error(`版本号必须是 x.y.z 格式: ${aRaw} / ${bRaw}`)
  }
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1
  }
  return 0
}

export async function readJson(filePath) {
  return JSON.parse(await fs.readFile(filePath, 'utf8'))
}

export function scriptArgs(argv) {
  return argv.slice(2).filter(arg => arg !== '--')
}

/// 读取透传型脚本（如 tauri.mjs）收到的参数。
///
/// pnpm 与 npm 在这里的语义不同：`npm run x -- a b` 只把 a b 交给脚本，
/// 而 `pnpm run x -- a b` 会把分隔符本身也一并传进来（argv 变成 ['--', 'a', 'b']）。
/// 分隔符是「调用者用来分隔命令与参数」的记号，不属于脚本要处理的参数；
/// 这里只剥离开头的那一个，脚本内部的 `--`（如 tauri 自身的参数分隔）保持原样。
export function passthroughArgs(argv) {
  const args = argv.slice(2)
  return args[0] === '--' ? args.slice(1) : args
}

function cmdQuote(value) {
  const raw = String(value)
  if (!raw) return '""'
  if (!/[\s"^&|<>%]/.test(raw)) return raw
  return `"${raw.replaceAll('%', '%%').replace(/["^]/g, match => `^${match}`)}"`
}

/// 把一次启动交给命令行解释器。
///
/// 名字查找、扩展名顺序、批处理与可执行文件的区别，全部由它按系统规则处理。
/// 这里只负责把参数拼成一行——所以转义必须保守，宁可多包引号。
function commandShellSpec(command, args) {
  return {
    command: process.env.ComSpec || 'cmd.exe',
    args: ['/d', '/s', '/c', [command, ...args].map(cmdQuote).join(' ')],
  }
}

function spawnSpec(spec, cwd, opts) {
  return new Promise((resolve, reject) => {
    const child = spawn(spec.command, spec.args, { cwd, stdio: 'inherit', shell: false, ...opts })
    child.on('error', reject)
    child.on('exit', code => {
      if ((code ?? 0) === 0) resolve()
      else reject(new Error(`${spec.command} ${spec.args.join(' ')} failed with exit ${code}`))
    })
  })
}

/// 直接启动失败是否值得改走命令行解释器。
///
/// 只有「进程没起来」才重试：ENOENT（找不到）与 EINVAL（不是可执行文件）。
/// 这两种情况下进程从未执行，重试不会重复干活。
/// 反过来，命令跑了但退出码非零属于业务失败，重试只会把真实的错盖掉。
function shouldRetryThroughCommandShell(error) {
  if (process.platform !== 'win32') return false
  return error?.code === 'ENOENT' || error?.code === 'EINVAL'
}

/// 运行一个外部程序。
///
/// 先按「可执行文件」直接启动；跑不起来再交给命令行解释器。
/// 这样不必在脚本里复制一套系统的名字查找规则——那套规则属于操作系统，
/// 复制一份迟早会与它不一致——同时也让批处理包装的工具（如本机的 pnpm、eucli-release）
/// 与真正的可执行文件走同一条调用路径，不需要按工具名维护名单。
export async function run(command, args, cwd, opts = {}) {
  try {
    await spawnSpec({ command, args }, cwd, opts)
  } catch (error) {
    if (!shouldRetryThroughCommandShell(error)) throw error
    try {
      await spawnSpec(commandShellSpec(command, args), cwd, opts)
    } catch (shellError) {
      // 解释器只会说「不是内部或外部命令」，那不带命令名，排错时不够用。
      // 把第一次的失败原因附上：它才指明了是哪个名字没找到、为什么不能直接启动。
      throw new Error(`${shellError.message}（直接启动的失败原因: ${error.code})`)
    }
  }
}

export async function sha256FileHex(filePath) {
  return await new Promise((resolve, reject) => {
    const hash = crypto.createHash('sha256')
    const stream = fssync.createReadStream(filePath)
    stream.on('error', reject)
    stream.on('data', chunk => hash.update(chunk))
    stream.on('end', () => resolve(hash.digest('hex')))
  })
}
