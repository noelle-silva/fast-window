#!/usr/bin/env node
/**
 * eucli-run 动作薄封装串行执行器：读取仓根 eucli-run.json，按动作名依次执行并透传退出码。
 * 支持封装嵌套调用其他封装，并以环境变量调用栈阻止循环引用。
 * 纯 Node ESM，零第三方依赖。
 *
 * 用法：
 *   node scripts/run-eucli-actions.mjs --list
 *   node scripts/run-eucli-actions.mjs <动作名> [动作名...]
 */
import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath, pathToFileURL } from 'node:url'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
export const DEFAULT_ROOT = path.resolve(path.dirname(SCRIPT_PATH), '..')
export const DEFAULT_MANIFEST_PATH = path.join(DEFAULT_ROOT, 'eucli-run.json')
export const STACK_ENV = 'EUCLI_RUN_ACTION_STACK'
export const MAX_STACK_DEPTH = 16

const USAGE = `用法：
  node scripts/run-eucli-actions.mjs --list
  node scripts/run-eucli-actions.mjs <动作名> [动作名...]

选项：
  -l, --list             列出 eucli-run.json 中声明的全部动作名
  --manifest <path>      指定动作清单路径（默认仓根 eucli-run.json）
  -h, --help             显示本帮助

说明：
  按顺序执行 eucli-run.json 中声明的动作命令，任一失败立即以相同退出码结束。
  封装动作可以嵌套引用其他封装；循环引用与超深嵌套会被拒绝。
`

export function parseArgs(argv) {
  const options = {
    help: false,
    list: false,
    manifestPath: '',
    names: [],
  }

  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (arg === '-h' || arg === '--help') {
      options.help = true
      continue
    }
    if (arg === '-l' || arg === '--list') {
      options.list = true
      continue
    }
    if (arg === '--manifest') {
      const value = argv[index + 1]
      if (!value || value.startsWith('-')) {
        throw new Error('参数 --manifest 缺少取值')
      }
      options.manifestPath = value
      index += 1
      continue
    }
    if (arg.startsWith('--manifest=')) {
      const value = arg.slice('--manifest='.length)
      if (!value) throw new Error('参数 --manifest 缺少取值')
      options.manifestPath = value
      continue
    }
    if (arg.startsWith('-')) {
      throw new Error(`未知参数：${arg}；使用 --help 查看用法`)
    }
    options.names.push(arg)
  }

  return options
}

export function readActions(manifestPath = DEFAULT_MANIFEST_PATH) {
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'))
  if (
    !manifest ||
    typeof manifest !== 'object' ||
    !manifest.actions ||
    typeof manifest.actions !== 'object' ||
    Array.isArray(manifest.actions)
  ) {
    throw new Error('eucli-run.json 缺少 actions 对象')
  }
  return manifest.actions
}

export function resolveActionCommand(actions, name) {
  if (!Object.hasOwn(actions, name)) {
    throw new Error(`未知动作：${name}`)
  }
  const definition = actions[name]
  const command =
    typeof definition === 'string'
      ? definition
      : definition && typeof definition.command === 'string'
        ? definition.command
        : ''
  if (!command.trim()) {
    throw new Error(`动作缺少命令：${name}`)
  }
  return command
}

// 交给 Node 的 shell 选项统一处理跨平台命令解析：
// 手工拼接 cmd.exe /s /c 会让引号原样传给子进程，导致 `node --test "glob"` 静默匹配 0 个测试。
function runShellCommand(command, options) {
  return spawnSync(command, {
    ...options,
    shell: true,
  })
}

export function runActionNames(
  names,
  {
    rootDir = DEFAULT_ROOT,
    manifestPath = path.join(rootDir, 'eucli-run.json'),
    env = process.env,
    stdio = 'inherit',
  } = {},
) {
  const stack = String(env[STACK_ENV] || '')
    .split(',')
    .filter(Boolean)
  if (stack.length >= MAX_STACK_DEPTH) {
    console.error(
      `[run-eucli-actions] 封装嵌套过深（>${MAX_STACK_DEPTH}）：${stack.join(' -> ')}`,
    )
    return 2
  }

  let actions
  try {
    actions = readActions(manifestPath)
  } catch (error) {
    console.error(
      `[run-eucli-actions] 读取 eucli-run.json 失败：${error.message}`,
    )
    return 2
  }

  for (const name of names) {
    if (stack.includes(name)) {
      console.error(
        `[run-eucli-actions] 动作存在循环引用：${[...stack, name].join(' -> ')}`,
      )
      return 2
    }

    let command
    try {
      command = resolveActionCommand(actions, name)
    } catch (error) {
      console.error(`[run-eucli-actions] ${error.message}`)
      return 2
    }

    console.log(`[run-eucli-actions] 开始：${name} | ${command}`)
    const child = runShellCommand(command, {
      cwd: rootDir,
      stdio,
      windowsHide: true,
      env: { ...env, [STACK_ENV]: [...stack, name].join(',') },
    })
    if (child.error) {
      console.error(
        `[run-eucli-actions] 启动动作失败：${name} | ${child.error.message}`,
      )
      return 2
    }
    if (child.status !== 0) {
      console.error(
        `FAIL | ${name} | exit=${child.status ?? 'null'}${child.signal ? ` signal=${child.signal}` : ''}`,
      )
      return child.status ?? 1
    }
    console.log(`PASS | ${name}`)
  }

  return 0
}

export function main(argv = process.argv.slice(2)) {
  let options
  try {
    options = parseArgs(argv)
  } catch (error) {
    console.error(`[run-eucli-actions] ${error.message}`)
    return 2
  }

  if (options.help) {
    process.stdout.write(USAGE)
    return 0
  }

  const manifestPath = options.manifestPath
    ? path.resolve(process.cwd(), options.manifestPath)
    : DEFAULT_MANIFEST_PATH
  const rootDir = options.manifestPath
    ? path.dirname(manifestPath)
    : DEFAULT_ROOT

  if (options.list) {
    let actions
    try {
      actions = readActions(manifestPath)
    } catch (error) {
      console.error(
        `[run-eucli-actions] 读取 eucli-run.json 失败：${error.message}`,
      )
      return 2
    }
    for (const name of Object.keys(actions)) {
      process.stdout.write(`${name}\n`)
    }
    return 0
  }

  if (options.names.length === 0) {
    process.stdout.write(USAGE)
    return 2
  }

  return runActionNames(options.names, { rootDir, manifestPath })
}

const isDirectRun =
  process.argv[1] !== undefined &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectRun) {
  process.exitCode = main()
}
