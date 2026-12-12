#!/usr/bin/env node
/**
 * eucli-testdata — fast-window 宿主测试数据生成器 CLI。
 *
 * 退出码：0 成功；1 写盘/运行期失败；2 参数或路径不合法。
 * 纯 Node ESM，零第三方依赖。
 */
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

import { parseArgs, usageText } from './lib/args.mjs'
import { listPayload } from './lib/catalog.mjs'
import { UsageError } from './lib/errors.mjs'
import { generate } from './lib/generate.mjs'

const MODE_LABELS = {
  fresh: '新建',
  append: '防重追加',
  reset: '标记校验后重建',
}

export function listText() {
  const payload = listPayload()
  const lines = [
    `${payload.name} schema ${payload.schemaVersion}`,
    `默认：preset=${payload.defaults.preset} seed=${payload.defaults.seed} count=${payload.defaults.count}`,
    '',
    '主题原子',
    ...payload.topics.map(topic => `  ${topic.id.padEnd(20)}${topic.description}`),
    '',
    '预设组合',
    ...payload.presets.map(preset => {
      const parts = [preset.base ? '含基底' : '不含基底']
      parts.push(preset.topics.length ? preset.topics.join(' + ') : '仅基底')
      if (preset.defaultCount) parts.push(`默认 ${preset.defaultCount} 个`)
      return `  ${preset.id.padEnd(20)}${preset.title}：${parts.join('，')}`
    }),
  ]
  return lines.join('\n')
}

export function generateText(summary) {
  return [
    '已生成 fast-window 测试数据',
    `  目录   ${summary.outputDir}`,
    `  预设   ${summary.preset}`,
    `  主题   ${summary.topics.length ? summary.topics.join(', ') : '(仅基底)'}`,
    `  模式   ${MODE_LABELS[summary.mode] ?? summary.mode}`,
    `  批次   ${summary.batch}`,
    `  应用   新增 ${summary.appsAdded} 个，登记 ${summary.registryRecords} 条`,
    `  文件   写入 ${summary.filesWritten} 个，跳过既有 ${summary.skippedExisting} 个`,
  ].join('\n')
}

/** 执行一次 CLI 调用，返回可测试的文本与退出码。 */
export function execute(argv, { repoRoot } = {}) {
  try {
    const parsed = parseArgs(argv)
    if (parsed.command === 'help') {
      return { code: 0, stdout: `${usageText()}\n`, stderr: '' }
    }
    if (parsed.command === 'list') {
      const payload = listPayload()
      return {
        code: 0,
        stdout: parsed.json ? `${JSON.stringify(payload, null, 2)}\n` : `${listText()}\n`,
        stderr: '',
      }
    }
    const summary = generate(parsed, { repoRoot })
    return {
      code: 0,
      stdout: parsed.json ? `${JSON.stringify(summary, null, 2)}\n` : `${generateText(summary)}\n`,
      stderr: '',
    }
  } catch (error) {
    if (error instanceof UsageError) {
      return { code: 2, stdout: '', stderr: `${error.message}\n使用 --help 查看用法。\n` }
    }
    return { code: 1, stdout: '', stderr: `${error?.stack || error?.message || error}\n` }
  }
}

const invokedDirectly = process.argv[1] !== undefined
  && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (invokedDirectly) {
  const result = execute(process.argv.slice(2))
  if (result.stdout) process.stdout.write(result.stdout)
  if (result.stderr) process.stderr.write(result.stderr)
  process.exitCode = result.code
}
