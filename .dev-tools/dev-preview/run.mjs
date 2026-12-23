#!/usr/bin/env node
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { samePath } from '../common/localinst/index.mjs'
import { CliUsageError, USAGE_TEXT, parseArgs } from './args.mjs'
import { runDevPreview } from './runner.mjs'

export async function main(argv = process.argv.slice(2)) {
  let options
  try {
    options = parseArgs(argv)
  } catch (error) {
    if (error instanceof CliUsageError) {
      process.stderr.write(`[dev-preview] 参数错误：${error.message}\n`)
      return 2
    }
    throw error
  }

  if (options.help) {
    process.stdout.write(USAGE_TEXT)
    return 0
  }

  return await runDevPreview(options)
}

const isDirectRun =
  process.argv[1] !== undefined &&
  samePath(process.argv[1], fileURLToPath(import.meta.url))

if (isDirectRun) {
  main(process.argv.slice(2))
    .then((code) => {
      process.exitCode = code
    })
    .catch((error) => {
      process.stderr.write(`[dev-preview] 运行失败：${error instanceof Error ? error.message : String(error)}\n`)
      process.exitCode = 1
    })
}
