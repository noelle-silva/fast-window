/**
 * 写盘编排：新建 / 防重追加 / 校验标记后重建。
 *
 * 三条硬纪律：
 * 1. 主题文件一旦存在就绝不覆盖（追加只补缺）；
 * 2. app.json 与登记表按「既有内容优先」合并，绝不抹掉真实宿主写入的状态；
 * 3. 重建只能发生在带本生成器标记文件的目录上。
 */
import fs from 'node:fs'
import path from 'node:path'

import {
  GENERATOR_NAME,
  SCHEMA_VERSION,
  normalizeTopics,
} from './catalog.mjs'
import { RuntimeError, UsageError } from './errors.mjs'
import { resolveOptions } from './options.mjs'
import { buildPlan } from './plan.mjs'
import {
  assertMarkerForReset,
  markerPath,
  readMarker,
  validateOutputDir,
} from './paths.mjs'
import { ensureDir, jsonText, readJsonFile, writeFile } from './tree.mjs'

const CONFIG_RELATIVE = 'data/__app/app.json'
const REGISTRY_RELATIVE = 'data/__app/storage/registeredApps.json'

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function readExistingConfig(outputDir) {
  const value = readJsonFile(path.join(outputDir, CONFIG_RELATIVE))
  if (value === null) return null
  if (value === undefined || !isPlainObject(value)) {
    throw new RuntimeError(`现有宿主配置不是合法 JSON 对象，拒绝追加：${CONFIG_RELATIVE}`)
  }
  return value
}

function readExistingRegistry(outputDir) {
  const value = readJsonFile(path.join(outputDir, REGISTRY_RELATIVE))
  if (value === null) return []
  if (value === undefined || !Array.isArray(value)) {
    throw new RuntimeError(`现有应用注册表不是合法 JSON 数组，拒绝追加：${REGISTRY_RELATIVE}`)
  }
  return value
}

function readPreviousMarker(outputDir) {
  const marker = readMarker(outputDir)
  if (!marker) return null
  if (marker.schemaVersion !== SCHEMA_VERSION) {
    throw new UsageError(
      `标记文件 schemaVersion=${marker.schemaVersion} 与当前生成器 ${SCHEMA_VERSION} 不一致，拒绝追加`,
    )
  }
  if (!Array.isArray(marker.topics)) {
    throw new UsageError('标记文件缺少 topics 数组，拒绝追加')
  }
  if (!Number.isInteger(marker.batch) || marker.batch < 1) {
    throw new UsageError(`标记文件 batch 不合法：${marker.batch}，拒绝追加`)
  }
  return marker
}

function mergeConfig(existing, planned) {
  if (planned === null) return null
  if (existing === null) return planned
  const merged = { ...existing }
  for (const [key, value] of Object.entries(planned)) {
    if (!(key in merged)) merged[key] = value
  }
  return merged
}

function mergeRegistry(existing, planned) {
  const merged = existing.slice()
  const seen = new Set(
    existing
      .map(record => (isPlainObject(record) ? record.id : undefined))
      .filter(id => typeof id === 'string'),
  )
  let added = 0
  for (const record of planned) {
    if (seen.has(record.id)) continue
    seen.add(record.id)
    merged.push(record)
    added += 1
  }
  return { merged, added }
}

function markerPayload({ options, batch, topics, base }) {
  return {
    generator: GENERATOR_NAME,
    schemaVersion: SCHEMA_VERSION,
    preset: options.preset,
    base,
    topics,
    seed: options.seed,
    count: options.count,
    batch,
  }
}

/** 合并写盘：既有文件全部保留，只补缺失内容。 */
function writeAppend({ outputDir, options, plan, previous }) {
  const handleConfig = plan.files.has(CONFIG_RELATIVE)
  const handleRegistry = plan.files.has(REGISTRY_RELATIVE)
  const mergedConfig = handleConfig
    ? mergeConfig(readExistingConfig(outputDir), plan.config)
    : null
  const registry = handleRegistry
    ? mergeRegistry(readExistingRegistry(outputDir), plan.records)
    : { merged: [], added: 0 }

  let filesWritten = 0
  let skippedExisting = 0

  for (const dir of plan.dirs) {
    ensureDir(path.join(outputDir, dir))
  }

  for (const [relative, plannedContent] of plan.files) {
    const filePath = path.join(outputDir, relative)
    let content = plannedContent
    if (relative === CONFIG_RELATIVE) {
      content = jsonText(mergedConfig)
    } else if (relative === REGISTRY_RELATIVE) {
      content = jsonText(registry.merged)
    }

    if (fs.existsSync(filePath)) {
      const current = fs.readFileSync(filePath)
      const next = Buffer.isBuffer(content) ? content : Buffer.from(content, 'utf8')
      const mergeable = relative === CONFIG_RELATIVE || relative === REGISTRY_RELATIVE
      if (!mergeable || current.equals(next)) {
        skippedExisting += 1
        continue
      }
    }
    writeFile(filePath, content)
    filesWritten += 1
  }

  const batch = (previous?.batch ?? 0) + 1
  const topics = normalizeTopics([...(previous?.topics ?? []), ...plan.topics])
  const base = plan.base || previous?.base === true
  writeFile(markerPath(outputDir), jsonText(markerPayload({ options, batch, topics, base })))

  return {
    filesWritten,
    skippedExisting,
    appsAdded: registry.added,
    registryRecords: registry.merged.length,
    batch,
  }
}

/** 新建写盘：目录必须不存在或为空；标记先落，失败时仍可被 --reset 收尾。 */
function writeFresh({ outputDir, options, plan }) {
  const batch = 1
  const topics = normalizeTopics(plan.topics)
  writeFile(markerPath(outputDir), jsonText(markerPayload({ options, batch, topics, base: plan.base })))

  for (const dir of plan.dirs) {
    ensureDir(path.join(outputDir, dir))
  }

  let filesWritten = 0
  for (const [relative, content] of plan.files) {
    writeFile(path.join(outputDir, relative), content)
    filesWritten += 1
  }

  return {
    filesWritten,
    skippedExisting: 0,
    appsAdded: plan.records.length,
    registryRecords: plan.records.length,
    batch,
  }
}

function summarize({ options, outputDir, mode, ...rest }) {
  return {
    ok: true,
    generator: GENERATOR_NAME,
    schemaVersion: SCHEMA_VERSION,
    outputDir,
    preset: options.preset,
    base: options.base,
    topics: options.topics,
    seed: options.seed,
    count: options.count,
    mode,
    ...rest,
  }
}

/**
 * @param {ReturnType<import('./args.mjs').parseArgs>} parsed
 * @param {{repoRoot?: string}} [context]
 */
export function generate(parsed, { repoRoot } = {}) {
  const options = resolveOptions(parsed)
  const { outputDir, existed, isEmpty } = validateOutputDir(options.outputDirInput, { repoRoot })

  if (options.mode === 'reset') {
    if (!existed) {
      throw new UsageError(`--reset 目标目录不存在：${outputDir}`)
    }
    assertMarkerForReset(outputDir)
    fs.rmSync(outputDir, { recursive: true, force: true })
    const plan = buildPlan(options, { outputDir, batch: 1 })
    return summarize({ options, outputDir, mode: 'reset', ...writeFresh({ outputDir, options, plan }) })
  }

  if (options.mode === 'append' && existed) {
    const previous = readPreviousMarker(outputDir)
    const batch = (previous?.batch ?? 0) + 1
    const plan = buildPlan(options, { outputDir, batch })
    return summarize({
      options,
      outputDir,
      mode: 'append',
      ...writeAppend({ outputDir, options, plan, previous }),
    })
  }

  if (existed && !isEmpty) {
    throw new UsageError(
      `目标目录非空；如需防重追加请使用 --append，如需清空重建请使用 --reset：${outputDir}`,
    )
  }
  const plan = buildPlan(options, { outputDir, batch: 1 })
  const mode = options.mode === 'append' ? 'append' : 'fresh'
  return summarize({ options, outputDir, mode, ...writeFresh({ outputDir, options, plan }) })
}
