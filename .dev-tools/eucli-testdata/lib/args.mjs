/**
 * CLI 参数解析：只做语法层，不做语义裁决。
 *
 * 语法约定与仓内其它脚本一致：值参数同时接受 `--flag value` 与 `--flag=value`；
 * 未知命令、未知参数、缺失取值一律抛 UsageError（退出码 2）。
 */
import { DEFAULT_COUNT, DEFAULT_PRESET, DEFAULT_SEED, PRESETS, TOPICS } from './catalog.mjs'
import { UsageError } from './errors.mjs'

const VALUE_FLAGS = new Set(['--out', '--preset', '--topic', '--seed', '--count'])
const BOOLEAN_FLAGS = new Set(['--json', '--append', '--reset'])

export function usageText() {
  return [
    'eucli-testdata — fast-window 宿主测试数据生成器',
    '',
    '用法',
    '  node .dev-tools/eucli-testdata/cli.mjs list [--json]',
    '  node .dev-tools/eucli-testdata/cli.mjs generate --out <目录> [选项]',
    '  node .dev-tools/eucli-testdata/cli.mjs --help',
    '',
    '命令',
    '  list                 列出主题原子、预设组合与默认值',
    '  generate             在目标目录生成测试数据',
    '',
    'generate 选项',
    '  --out <目录>         目标目录（必填，必须位于源码树之外）',
    `  --preset <预设>      ${Object.keys(PRESETS).join(' | ')}（默认 ${DEFAULT_PRESET}）`,
    '  --topic <主题>       追加主题原子，可重复',
    `  --seed <整数>        随机种子（默认 ${DEFAULT_SEED}）`,
    `  --count <整数>       bulk-random 应用数量（默认 ${DEFAULT_COUNT}，stress 预设默认 60）`,
    '  --append             向已有目录防重追加（批次递增）',
    '  --reset              校验标记文件后清空本生成器目标并重建',
    '  --json               输出机器可读结果',
    '',
    '主题原子',
    ...TOPICS.map(topic => `  ${topic.id.padEnd(20)}${topic.description}`),
    '',
    '路径防线',
    '  拒绝空路径、源码树内部或包含仓库根的目录、磁盘根目录、系统目录、',
    '  宿主机用户主目录 / AppData 本身，以及已存在的普通文件路径。',
    '  --append 与 --reset 互斥；--reset 只清理带本生成器标记文件的目录。',
  ].join('\n')
}

/**
 * @param {string[]} argv
 * @returns {{command: 'help'|'list'|'generate', json: boolean, out: string|null,
 *   preset: string|null, topics: string[], seed: number|null, count: number|null,
 *   append: boolean, reset: boolean}}
 */
export function parseArgs(argv) {
  const args = argv.slice()
  if (args.includes('-h') || args.includes('--help')) {
    return emptyParsed('help')
  }

  if (args.length === 0) {
    throw new UsageError('缺少命令：list 或 generate')
  }

  const [rawCommand, ...rest] = args
  if (rawCommand.startsWith('-')) {
    throw new UsageError(`缺少命令，收到参数「${rawCommand}」`)
  }
  if (rawCommand !== 'list' && rawCommand !== 'generate') {
    throw new UsageError(`不认识的命令「${rawCommand}」`)
  }

  if (rawCommand === 'list') {
    return parseList(rest)
  }
  return parseGenerate(rest)
}

function emptyParsed(command) {
  return {
    command,
    json: false,
    out: null,
    preset: null,
    topics: [],
    seed: null,
    count: null,
    append: false,
    reset: false,
  }
}

function parseList(args) {
  const parsed = emptyParsed('list')
  for (let index = 0; index < args.length; index += 1) {
    const token = args[index]
    if (token === '--json') {
      parsed.json = true
      continue
    }
    throw new UsageError(`list 不支持参数「${token}」`)
  }
  return parsed
}

function parseGenerate(args) {
  const parsed = emptyParsed('generate')
  let out = null
  let preset = null
  let seed = null
  let count = null
  const topics = []

  for (let index = 0; index < args.length; index += 1) {
    const token = args[index]
    const { flag, value: inlineValue } = splitFlag(token)

    if (BOOLEAN_FLAGS.has(flag)) {
      if (inlineValue !== null) {
        throw new UsageError(`${flag} 不接受取值`)
      }
      applyBoolean(parsed, flag)
      continue
    }

    if (!VALUE_FLAGS.has(flag)) {
      throw new UsageError(`generate 不支持参数「${token}」`)
    }

    let value = inlineValue
    if (value === null) {
      value = args[index + 1]
      if (value === undefined || value.startsWith('--')) {
        throw new UsageError(`${flag} 缺少取值`)
      }
      index += 1
    }

    switch (flag) {
      case '--out':
        if (out !== null) throw new UsageError('--out 只能出现一次')
        out = value
        break
      case '--preset':
        if (preset !== null) throw new UsageError('--preset 只能出现一次')
        preset = value
        break
      case '--topic':
        topics.push(value)
        break
      case '--seed':
        if (seed !== null) throw new UsageError('--seed 只能出现一次')
        seed = parseSeed(value)
        break
      case '--count':
        if (count !== null) throw new UsageError('--count 只能出现一次')
        count = parseCount(value)
        break
      default:
        throw new UsageError(`generate 不支持参数「${token}」`)
    }
  }

  if (out === null) {
    throw new UsageError('generate 需要 --out <目录>')
  }
  if (parsed.append && parsed.reset) {
    throw new UsageError('--append 与 --reset 互斥，只能选择一种模式')
  }

  parsed.out = out
  parsed.preset = preset
  parsed.topics = topics
  parsed.seed = seed
  parsed.count = count
  return parsed
}

function splitFlag(token) {
  const equals = token.indexOf('=')
  if (!token.startsWith('--') || equals < 0) {
    return { flag: token, value: null }
  }
  return { flag: token.slice(0, equals), value: token.slice(equals + 1) }
}

function applyBoolean(parsed, flag) {
  if (flag === '--json') {
    parsed.json = true
  } else if (flag === '--append') {
    parsed.append = true
  } else {
    parsed.reset = true
  }
}

function parseSeed(raw) {
  if (!/^\d+$/.test(raw.trim())) {
    throw new UsageError(`--seed 必须是非负整数：${raw}`)
  }
  const seed = Number(raw)
  if (!Number.isSafeInteger(seed)) {
    throw new UsageError(`--seed 超出安全整数范围：${raw}`)
  }
  return seed
}

function parseCount(raw) {
  if (!/^\d+$/.test(raw.trim())) {
    throw new UsageError(`--count 必须是正整数：${raw}`)
  }
  const count = Number(raw)
  if (!Number.isSafeInteger(count) || count < 1) {
    throw new UsageError(`--count 必须是不小于 1 的整数：${raw}`)
  }
  if (count > 500) {
    throw new UsageError(`--count 不能超过 500：${raw}`)
  }
  return count
}
