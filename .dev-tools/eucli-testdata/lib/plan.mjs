/**
 * 生成计划：把「基底 + 主题原子」折叠成一份内存中的确定性文件清单。
 *
 * 主题只声明自己的文件、登记记录与配置补丁；写盘策略（新建 / 追加 / 重建）
 * 全部留给 generate 层，主题之间不感知彼此，也不直接碰磁盘。
 */
import { RuntimeError } from './errors.mjs'
import { BASE_HOST_CONFIG, apply as applyBase } from './topics/base.mjs'
import { apply as applyBulkRandom } from './topics/bulk-random.mjs'
import { apply as applyCorruptConfig } from './topics/corrupt-config.mjs'
import { apply as applyCorruptPackages } from './topics/corrupt-packages.mjs'
import { apply as applyHostPreferences } from './topics/host-preferences.mjs'
import { apply as applyRegisteredApps } from './topics/registered-apps.mjs'
import { jsonText } from './tree.mjs'

const TOPIC_APPLIERS = {
  'registered-apps': applyRegisteredApps,
  'host-preferences': applyHostPreferences,
  'bulk-random': applyBulkRandom,
  'corrupt-config': applyCorruptConfig,
  'corrupt-packages': applyCorruptPackages,
}

function cloneJson(value) {
  return JSON.parse(JSON.stringify(value))
}

function mergeFile(files, relative, content, topicId) {
  if (files.has(relative)) {
    throw new RuntimeError(`生成计划出现重复文件：${relative}（主题 ${topicId}）`)
  }
  files.set(relative, content)
}

export function buildPlan(options, { outputDir, batch }) {
  const files = new Map()
  const dirs = new Set()
  const records = []
  const recordIds = new Set()
  let config = options.base ? cloneJson(BASE_HOST_CONFIG) : null
  let wantsRegistry = false

  const collect = (result, topicId) => {
    for (const [relative, content] of result.files ?? []) {
      mergeFile(files, relative, content, topicId)
    }
    for (const record of result.records ?? []) {
      if (recordIds.has(record.id)) {
        throw new RuntimeError(`生成计划出现重复应用 id：${record.id}（主题 ${topicId}）`)
      }
      recordIds.add(record.id)
      records.push(record)
    }
    if (result.configPatch) {
      config = { ...(config ?? {}), ...result.configPatch }
    }
    for (const dir of result.dirs ?? []) {
      dirs.add(dir)
    }
    if (result.wantsRegistry) wantsRegistry = true
  }

  if (options.base) {
    collect(applyBase({ outputDir, seed: options.seed, count: options.count, batch }), 'base')
  }
  for (const topicId of options.topics) {
    collect(TOPIC_APPLIERS[topicId]({ outputDir, seed: options.seed, count: options.count, batch }), topicId)
  }

  if (config !== null) {
    files.set('data/__app/app.json', jsonText(config))
  }
  if (wantsRegistry) {
    files.set('data/__app/storage/registeredApps.json', jsonText(records))
  }

  return {
    files,
    dirs,
    records,
    config,
    base: options.base,
    topics: options.topics,
  }
}
