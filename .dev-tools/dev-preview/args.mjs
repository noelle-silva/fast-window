import path from 'node:path'
import { presetIds } from '../eucli-testdata/lib/catalog.mjs'

export const DEFAULT_PRESET = 'showcase'
export const PRESETS = Object.freeze([...presetIds(), 'none'])

const INSTANCE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]*$/u
const MIN_USABLE_PORT = 1024
const MAX_PORT = 65535

export class CliUsageError extends Error {
  constructor(message) {
    super(message)
    this.name = 'CliUsageError'
  }
}

export const USAGE_TEXT = `fast-window dev-preview 本地隔离预览启动器

用法：
  node .dev-tools/dev-preview/run.mjs [选项]

选项：
  --preset <name>                 测试数据预设（${PRESETS.join(' | ')}）
                                  缺省：${DEFAULT_PRESET}
  --instance <id>                 显式实例 ID（缺省自动生成）
  --data-dir <absPath>            显式隔离实例根目录（退出时绝不删除）
  --keep-data                     退出时保留自动创建的临时实例目录
  --no-build                      跳过前端与宿主构建，复用已有 debug fast-window.exe
  --exe <absPath>                 显式指定 fast-window.exe 路径（跳过构建）
  --headless                      静默隐藏窗口启动（0 可见顶层窗口）
  --cdp-port <0|1024-65535>       WebView2 CDP 端口（默认 0，自动分配空闲回环端口）
  --control-port <0|1024-65535>   宿主 HTTP 控制端口（默认 0，自动分配空闲回环端口）
  --ready-file <absPath>          原子写入 JSON 就绪信息到指定路径
  --stop-on-stdin-eof             监听 stdin EOF 或 'stop' 行以优雅退出
  -h, --help                      显示本帮助
`

function splitFlagToken(token) {
  const eqIndex = token.indexOf('=')
  if (eqIndex === -1) return { flag: token, inlineValue: null }
  return { flag: token.slice(0, eqIndex), inlineValue: token.slice(eqIndex + 1) }
}

function readFlagValue(argv, index, flag, inlineValue) {
  if (inlineValue !== null) {
    if (inlineValue === '') {
      throw new CliUsageError(`参数 ${flag} 缺少取值`)
    }
    return { value: inlineValue, nextIndex: index }
  }
  const value = argv[index + 1]
  if (value === undefined || value === '' || value.startsWith('--')) {
    throw new CliUsageError(`参数 ${flag} 缺少取值`)
  }
  return { value, nextIndex: index + 1 }
}

function validatePort(raw, flag) {
  const trimmed = String(raw).trim()
  if (!/^\d+$/u.test(trimmed)) {
    throw new CliUsageError(`${flag} 必须是 0 或 ${MIN_USABLE_PORT}-${MAX_PORT} 的整数，实际为：${raw}`)
  }
  const port = Number.parseInt(trimmed, 10)
  if (!Number.isSafeInteger(port) || (port !== 0 && (port < MIN_USABLE_PORT || port > MAX_PORT))) {
    throw new CliUsageError(`${flag} 必须是 0 或 ${MIN_USABLE_PORT}-${MAX_PORT}，实际为：${raw}`)
  }
  return port
}

function validateInstance(raw) {
  const trimmed = String(raw).trim()
  if (!INSTANCE_PATTERN.test(trimmed)) {
    throw new CliUsageError(
      `--instance 不合法（${raw}）：只能以字母或数字开头，且仅含字母、数字、点、下划线、连字符`,
    )
  }
  return trimmed
}

function validatePathValue(raw, flag) {
  const trimmed = String(raw).trim()
  if (!trimmed) {
    throw new CliUsageError(`参数 ${flag} 不能为空`)
  }
  return path.resolve(trimmed)
}

export function parseArgs(argv = []) {
  let help = false
  let explicitPreset = null
  let instance = ''
  let dataDir = ''
  let keepData = false
  let noBuild = false
  let exe = ''
  let headless = false
  let cdpPort = 0
  let controlPort = 0
  let readyFile = ''
  let stopOnStdinEof = false

  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index]
    const { flag, inlineValue } = splitFlagToken(token)

    if (flag === '-h' || flag === '--help') {
      if (inlineValue !== null) throw new CliUsageError(`参数 ${flag} 不接受取值`)
      help = true
      continue
    }
    if (flag === '--keep-data') {
      if (inlineValue !== null) throw new CliUsageError('参数 --keep-data 不接受取值')
      keepData = true
      continue
    }
    if (flag === '--no-build') {
      if (inlineValue !== null) throw new CliUsageError('参数 --no-build 不接受取值')
      noBuild = true
      continue
    }
    if (flag === '--headless') {
      if (inlineValue !== null) throw new CliUsageError('参数 --headless 不接受取值')
      headless = true
      continue
    }
    if (flag === '--stop-on-stdin-eof') {
      if (inlineValue !== null) throw new CliUsageError('参数 --stop-on-stdin-eof 不接受取值')
      stopOnStdinEof = true
      continue
    }
    if (flag === '--preset') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      const presetName = read.value.trim()
      if (!PRESETS.includes(presetName)) {
        throw new CliUsageError(`未知预设：${read.value}；可选值：${PRESETS.join('、')}`)
      }
      explicitPreset = presetName
      index = read.nextIndex
      continue
    }
    if (flag === '--instance') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      instance = validateInstance(read.value)
      index = read.nextIndex
      continue
    }
    if (flag === '--data-dir') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      dataDir = validatePathValue(read.value, flag)
      index = read.nextIndex
      continue
    }
    if (flag === '--exe') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      exe = validatePathValue(read.value, flag)
      index = read.nextIndex
      continue
    }
    if (flag === '--cdp-port') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      cdpPort = validatePort(read.value, flag)
      index = read.nextIndex
      continue
    }
    if (flag === '--control-port') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      controlPort = validatePort(read.value, flag)
      index = read.nextIndex
      continue
    }
    if (flag === '--ready-file') {
      const read = readFlagValue(argv, index, flag, inlineValue)
      readyFile = validatePathValue(read.value, flag)
      index = read.nextIndex
      continue
    }

    throw new CliUsageError(`未知参数：${token}；使用 --help 查看用法`)
  }

  if (cdpPort !== 0 && controlPort !== 0 && cdpPort === controlPort) {
    throw new CliUsageError(`--cdp-port 与 --control-port 不能相同：${cdpPort}`)
  }

  return {
    help,
    preset: explicitPreset ?? DEFAULT_PRESET,
    presetExplicit: explicitPreset !== null,
    instance,
    dataDir,
    keepData,
    noBuild,
    exe,
    headless,
    cdpPort,
    controlPort,
    readyFile,
    stopOnStdinEof,
  }
}
