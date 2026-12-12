/**
 * 参数语义裁决：预设、主题、种子与数量在进入计划阶段前一次定死。
 */
import {
  DEFAULT_COUNT,
  DEFAULT_PRESET,
  DEFAULT_SEED,
  PRESETS,
  isPreset,
  isTopic,
  normalizeTopics,
  presetIds,
  topicIds,
} from './catalog.mjs'
import { UsageError } from './errors.mjs'

export function resolveOptions(parsed) {
  const presetId = parsed.preset ?? DEFAULT_PRESET
  if (!isPreset(presetId)) {
    throw new UsageError(`不认识的预设「${presetId}」，可用：${presetIds().join(' / ')}`)
  }
  for (const topic of parsed.topics) {
    if (!isTopic(topic)) {
      throw new UsageError(`不认识的主题「${topic}」，可用：${topicIds().join(' / ')}`)
    }
  }

  const preset = PRESETS[presetId]
  const topics = normalizeTopics([...preset.topics, ...parsed.topics])
  const mode = parsed.reset ? 'reset' : parsed.append ? 'append' : 'fresh'

  return {
    preset: presetId,
    base: preset.base,
    topics,
    seed: parsed.seed ?? DEFAULT_SEED,
    count: parsed.count ?? preset.defaultCount ?? DEFAULT_COUNT,
    mode,
    outputDirInput: parsed.out,
  }
}
