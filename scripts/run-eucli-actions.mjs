#!/usr/bin/env node
/**
 * eucli-run 动作薄封装串行执行器：读取仓根 eucli-run.json，按动作名依次执行并透传退出码。
 * 支持封装嵌套调用其他封装，并以环境变量调用栈阻止循环引用。
 * 纯 Node ESM，零第三方依赖。
 *
 * 用法：node scripts/run-eucli-actions.mjs <动作名> [动作名...]
 */
import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const SCRIPT_PATH = fileURLToPath(import.meta.url)
const ROOT = path.resolve(path.dirname(SCRIPT_PATH), '..')
const MANIFEST_PATH = path.join(ROOT, 'eucli-run.json')
const STACK_ENV = 'EUCLI_RUN_ACTION_STACK'
const MAX_STACK_DEPTH = 16

const USAGE = `用法：node scripts/run-eucli-actions.mjs <动作名> [动作名...]

按顺序执行 eucli-run.json 中声明的动作命令，任一失败立即以相同退出码结束。
封装动作可以嵌套引用其他封装；循环引用会被拒绝。
`

function readActions() {
  const manifest = JSON.parse(fs.readFileSync(MANIFEST_PATH, 'utf8'))
  if (!manifest || typeof manifest !== 'object' || !manifest.actions || typeof manifest.actions !== 'object') {
    throw new Error('eucli-run.json 缺少 actions 对象')
  }
  return manifest.actions
}

function actionCommand(actions, name) {
  const definition = actions[name]
  if (definition === undefined) throw new Error(`未知动作：${name}`)
  const command = typeof definition === 'string'
    ? definition
    : definition && typeof definition.command === 'string'
      ? definition.command
      : ''
  if (!command.trim()) throw new Error(`动作缺少命令：${name}`)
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

function main() {
  const names = process.argv.slice(2)
  if (names.length === 0 || names.includes('-h') || names.includes('--help')) {
    console.log(USAGE)
    if (names.length === 0) process.exitCode = 2
    return
  }

  const stack = String(process.env[STACK_ENV] || '').split(',').filter(Boolean)
  if (stack.length >= MAX_STACK_DEPTH) {
    console.error(`[run-eucli-actions] 封装嵌套过深（>${MAX_STACK_DEPTH}）：${stack.join(' -> ')}`)
    process.exitCode = 2
    return
  }

  let actions
  try {
    actions = readActions()
  } catch (error) {
    console.error(`[run-eucli-actions] 读取 eucli-run.json 失败：${error.message}`)
    process.exitCode = 2
    return
  }

  for (const name of names) {
    if (stack.includes(name)) {
      console.error(`[run-eucli-actions] 动作存在循环引用：${[...stack, name].join(' -> ')}`)
      process.exitCode = 2
      return
    }

    let command
    try {
      command = actionCommand(actions, name)
    } catch (error) {
      console.error(`[run-eucli-actions] ${error.message}`)
      process.exitCode = 2
      return
    }

    console.log(`[run-eucli-actions] 开始：${name} | ${command}`)
    const child = runShellCommand(command, {
      cwd: ROOT,
      stdio: 'inherit',
      windowsHide: true,
      env: { ...process.env, [STACK_ENV]: [...stack, name].join(',') },
    })
    if (child.error) {
      console.error(`[run-eucli-actions] 启动动作失败：${name} | ${child.error.message}`)
      process.exitCode = 2
      return
    }
    if (child.status !== 0) {
      console.error(`FAIL | ${name} | exit=${child.status ?? 'null'}${child.signal ? ` signal=${child.signal}` : ''}`)
      process.exitCode = child.status ?? 1
      return
    }
    console.log(`PASS | ${name}`)
  }
}

main()
