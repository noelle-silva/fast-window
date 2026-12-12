/**
 * v5 应用包与登记记录的构造器。
 *
 * 这里只产出与真实宿主契约一致的对象与文件内容：
 * - `fw-app.json` 走 app_installer 的严格字段集；
 * - 登记记录只包含 `extract_persisted_app_record` 认可的键；
 * - 占位 exe 是带 `MZ` 前缀的确定性文本文件，宿主注册只依赖其存在性。
 */
import path from 'node:path'

import { jsonText } from './tree.mjs'

export const SHOWCASE_APPS = [
  {
    id: 'showcase-notes',
    kind: 'desktop-app',
    name: '灵感速记 🧪',
    icon: '🧪',
    version: '1.2.0',
    executable: 'showcase-notes.exe',
    displayMode: 'default',
    windowBounds: { x: 240, y: 160, width: 960, height: 640 },
    commands: [
      { id: 'open', title: '打开速记', icon: '📝' },
      { id: 'capture', title: '捕捉灵感', icon: '✨' },
    ],
  },
  {
    id: 'showcase-gallery',
    kind: 'desktop-app',
    name: '光影画廊 🖼️',
    icon: '🖼️',
    version: '2.0.1',
    executable: 'showcase-gallery.exe',
    displayMode: 'top',
    windowBounds: { x: 280, y: 180, width: 1024, height: 700 },
    commands: [
      { id: 'browse', title: '浏览画廊', icon: '🖼️' },
      { id: 'slideshow', title: '播放幻灯片', icon: '▶️' },
    ],
  },
  {
    id: 'showcase-formatter',
    kind: 'desktop-app',
    name: '代码整形师 🛠️',
    icon: '🛠️',
    version: '0.9.3',
    executable: 'showcase-formatter.exe',
    displayMode: 'window',
    windowBounds: { x: 320, y: 200, width: 900, height: 620 },
    commands: [
      { id: 'format', title: '格式化剪贴板', icon: '🧹' },
      { id: 'preview', title: '预览结果', icon: '🔍' },
    ],
  },
  {
    id: 'showcase-translator',
    kind: 'desktop-app',
    name: '即时译站 🌐',
    icon: '🌐',
    version: '1.0.0',
    executable: 'showcase-translator.exe',
    displayMode: 'default',
    windowBounds: { x: 360, y: 220, width: 880, height: 600 },
    commands: [
      { id: 'translate', title: '翻译剪贴板', icon: '🔤' },
      { id: 'settings', title: '打开设置', icon: '⚙️' },
    ],
  },
  {
    id: 'showcase-indexer',
    kind: 'service-app',
    name: '知识索引服务 📚',
    icon: '📚',
    version: '3.1.0',
    executable: 'showcase-indexer.exe',
    displayMode: 'default',
    readyMatch: '知识索引服务已就绪',
    commands: [
      { id: 'reindex', title: '重建索引', icon: '🧭' },
      { id: 'status', title: '查询状态', icon: '📊' },
    ],
  },
  {
    id: 'showcase-sync',
    kind: 'service-app',
    name: '同步守护 🔄',
    icon: '🔄',
    version: '1.4.2',
    executable: 'showcase-sync.exe',
    displayMode: 'default',
    readyMatch: '同步守护已就绪',
    commands: [
      { id: 'sync', title: '立即同步', icon: '🔄' },
      { id: 'pause', title: '暂停同步', icon: '⏸️' },
    ],
  },
]

const ADJECTIVES = ['云端', '本地', '极速', '轻量', '沉浸', '离线', '量子', '协作']
const NOUNS = ['笔记', '图库', '终端', '时钟', '剪贴板', '索引', '同步', '播客', '词典', '雷达']
const EMOJIS = ['✨', '🛰️', '📦', '🧩', '🔮', '🎧', '🚀', '🧪']
const COMMAND_TITLES = ['打开主界面', '执行一次', '查看状态', '刷新数据', '导出快照', '切换模式']
const DISPLAY_MODES = ['default', 'window', 'top']

export function placeholderExe(appId) {
  return Buffer.from(`MZ eucli-testdata placeholder executable: ${appId}\n`, 'utf8')
}

export function buildManifest(spec) {
  const manifest = {
    type: spec.kind,
    id: spec.id,
    name: spec.name,
    version: spec.version,
    package: {
      windowsExecutable: spec.executable,
      icon: spec.icon,
    },
  }
  if (spec.kind === 'service-app') {
    manifest.service = {
      ready: { type: 'log', match: spec.readyMatch ?? `${spec.name} 已就绪` },
      stop: { type: 'terminate' },
    }
  }
  manifest.commands = spec.commands.map(command => {
    const item = { id: command.id, title: command.title }
    if (command.icon) item.icon = command.icon
    return item
  })
  return manifest
}

export function buildRegistryRecord(outDir, spec) {
  const exePath = path.join(outDir, 'apps', spec.id, 'package', spec.executable)
  const record = {
    id: spec.id,
    path: exePath,
    name: spec.name,
    icon: spec.icon,
    commands: spec.commands.map(command => {
      const item = { id: command.id, title: command.title }
      if (command.icon) item.icon = command.icon
      return item
    }),
    displayMode: spec.displayMode ?? 'default',
    autoStart: false,
  }
  if (spec.windowBounds) {
    record.windowX = spec.windowBounds.x
    record.windowY = spec.windowBounds.y
    record.windowWidth = spec.windowBounds.width
    record.windowHeight = spec.windowBounds.height
  }
  return record
}

/** 把一条应用规格展开成相对路径 → 内容，以及对应的宿主登记记录。 */
export function buildAppPackage(outDir, spec) {
  const packageRel = `apps/${spec.id}/package`
  const exeRel = `${packageRel}/${spec.executable}`
  return {
    files: [
      [`${packageRel}/fw-app.json`, jsonText(buildManifest(spec))],
      [exeRel, placeholderExe(spec.id)],
    ],
    record: buildRegistryRecord(outDir, spec),
  }
}

function formatIndex(index) {
  return String(index + 1).padStart(3, '0')
}

/** 固定种子批量应用：id 内嵌批次号，保证 --append 时批次之间绝不撞号。 */
export function buildBulkApps({ count, batch, random }) {
  const apps = []
  for (let index = 0; index < count; index += 1) {
    const kind = index % 2 === 0 ? 'desktop-app' : 'service-app'
    const commandCount = 1 + random.nextInt(2)
    const commands = []
    for (let commandIndex = 0; commandIndex < commandCount; commandIndex += 1) {
      commands.push({
        id: `action-${commandIndex + 1}`,
        title: `${random.pick(COMMAND_TITLES)} ${commandIndex + 1}`,
        icon: random.pick(EMOJIS),
      })
    }
    const windowBounds = kind === 'desktop-app'
      ? {
          x: 100 + random.nextInt(400),
          y: 80 + random.nextInt(300),
          width: 720 + random.nextInt(400),
          height: 520 + random.nextInt(300),
        }
      : null
    apps.push({
      id: `bulk-b${batch}-${formatIndex(index)}`,
      kind,
      name: `${random.pick(ADJECTIVES)}${random.pick(NOUNS)} ${random.pick(EMOJIS)} #${formatIndex(index)}`,
      icon: random.pick(EMOJIS),
      version: `1.${random.nextInt(10)}.${random.nextInt(20)}`,
      executable: `bulk-b${batch}-${formatIndex(index)}.exe`,
      displayMode: random.pick(DISPLAY_MODES),
      windowBounds,
      commands,
      readyMatch: `合成服务 bulk-b${batch}-${formatIndex(index)} 已就绪`,
    })
  }
  return apps
}
