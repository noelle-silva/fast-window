#!/usr/bin/env node
/**
 * ci-route CLI 入口：把重型验证动作默认路由到 GitHub Actions 云端 CI。
 */
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { HELP_TEXT, createCiRouter, parseArgs } from './router.mjs'

export async function runCLI(argv, { stdout = process.stdout, stderr = process.stderr, cwd = process.cwd() } = {}) {
  let options
  try {
    options = parseArgs(argv)
  } catch (error) {
    stderr.write(`[ci-route] ${error.message}\n`)
    return 2
  }
  if (options.help) {
    stdout.write(HELP_TEXT)
    return 0
  }
  const absRoot = path.resolve(cwd, options.root)
  const router = createCiRouter({ root: absRoot, stdout, stderr })
  return router.run(options)
}

const isDirectRun =
  process.argv[1] !== undefined &&
  pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url

if (isDirectRun) {
  runCLI(process.argv.slice(2))
    .then((code) => {
      process.exitCode = code
    })
    .catch((error) => {
      process.stderr.write(`[ci-route] 未预期错误：${error?.message || error}\n`)
      process.exitCode = 1
    })
}
