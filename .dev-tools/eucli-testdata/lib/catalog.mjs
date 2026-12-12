/**
 * 能力清单：主题原子与预设组合的唯一事实源。
 *
 * `list` 命令、CLI 校验、生成编排、文档与测试全部读这一份声明，
 * 禁止在别处再维护第二份主题名单。
 */
export const SCHEMA_VERSION = 1
export const GENERATOR_NAME = 'eucli-testdata'
export const MARKER_FILE = '.eucli-testdata.json'

export const DEFAULT_PRESET = 'minimal'
export const DEFAULT_SEED = 20261212
export const DEFAULT_COUNT = 20
export const MAX_COUNT = 500

/** 主题按此顺序参与生成，保证同参数同批次字节级确定。 */
export const TOPICS = [
  {
    id: 'registered-apps',
    title: '固化已注册应用',
    description:
      '生成 desktop-app / service-app 两种形态的合法 v5 应用、占位可执行文件与真实宿主登记记录。',
  },
  {
    id: 'host-preferences',
    title: '固化宿主偏好',
    description: '写入焦点模式、快捷键、窗口边界、WebView 视频设置、壁纸与 Dev 控制台端口等现役字段。',
  },
  {
    id: 'bulk-random',
    title: '固定种子批量合成应用',
    description: '按种子与批次确定性生成 N 个合成 v5 应用与登记记录，支持批次递增追加。',
  },
  {
    id: 'corrupt-config',
    title: '损坏宿主配置样本',
    description: '冻结损坏 JSON、非法类型登记记录与超范围窗口坐标样本，供宿主降级与拒收验证。',
  },
  {
    id: 'corrupt-packages',
    title: '损坏应用包样本',
    description: '冻结缺清单、非法类型、身份不匹配与含路径穿越成员的 zip 样本，供注册与安装负向验证。',
  },
]

export const PRESETS = {
  minimal: {
    id: 'minimal',
    title: '最小可启动基底',
    description: '仅生成宿主隔离实例可直接启动的合法骨架。',
    base: true,
    topics: [],
    defaultCount: null,
  },
  showcase: {
    id: 'showcase',
    title: '应用与偏好展示集',
    description: '基底加高质量已注册应用与宿主偏好，用于真实宿主装载验收。',
    base: true,
    topics: ['registered-apps', 'host-preferences'],
    defaultCount: null,
  },
  stress: {
    id: 'stress',
    title: '批量随机压力集',
    description: '基底加固定种子批量合成应用，默认生成 60 个。',
    base: true,
    topics: ['bulk-random'],
    defaultCount: 60,
  },
  faults: {
    id: 'faults',
    title: '故障样本集',
    description: '仅生成损坏配置与损坏应用包样本，不铺宿主基底。',
    base: false,
    topics: ['corrupt-config', 'corrupt-packages'],
    defaultCount: null,
  },
}

const TOPIC_IDS = TOPICS.map(topic => topic.id)
const PRESET_IDS = Object.keys(PRESETS)

export function isTopic(id) {
  return TOPIC_IDS.includes(id)
}

export function isPreset(id) {
  return PRESET_IDS.includes(id)
}

export function topicIds() {
  return TOPIC_IDS.slice()
}

export function presetIds() {
  return PRESET_IDS.slice()
}

/** 按主题声明顺序去重排序，保证计划与标记文件稳定。 */
export function normalizeTopics(ids) {
  const wanted = new Set(ids)
  return TOPICS.filter(topic => wanted.has(topic.id)).map(topic => topic.id)
}

export function listPayload() {
  return {
    ok: true,
    name: GENERATOR_NAME,
    schemaVersion: SCHEMA_VERSION,
    marker: MARKER_FILE,
    defaults: {
      preset: DEFAULT_PRESET,
      seed: DEFAULT_SEED,
      count: DEFAULT_COUNT,
    },
    topics: TOPICS.map(topic => ({ ...topic })),
    presets: PRESET_IDS.map(id => ({ ...PRESETS[id], topics: PRESETS[id].topics.slice() })),
  }
}
