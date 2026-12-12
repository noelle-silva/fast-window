import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import { applyCandidate, suggestAppCandidates, type CommandCandidate } from './commandSuggest'

const SAFE_ID = fc.stringMatching(/^[A-Za-z0-9_-]{1,16}$/)
const APP = fc.record({ id: SAFE_ID, name: fc.string({ maxLength: 16 }) })
const APPS = fc.uniqueArray(APP, { selector: app => app.id, maxLength: 6 })
const HOSTILE_INPUT = fc.constantFrom(
  '',
  ' ',
  '\t\n',
  'stop',
  'stop ',
  'stop  ',
  ' stop ',
  'stop --all',
  'stop --',
  'stop 🚀',
  'status 浏览器',
  '__proto__ constructor',
  'list',
  'x'.repeat(10_000),
)
const INPUT = fc.oneof(
  fc.string(),
  HOSTILE_INPUT,
  fc.tuple(fc.string({ maxLength: 10 }), fc.string({ maxLength: 10 })).map(([action, fragment]) => `${action} ${fragment}`),
)

/// 候选规则的独立模型：只描述「动作词 + 目标片段」的切分口径。
function splitInput(input: string): { hasAction: boolean; action: string; fragment: string } {
  const trimmed = input.trimStart()
  const separator = trimmed.search(/\s/)
  if (separator < 0) return { hasAction: false, action: trimmed, fragment: '' }
  return { hasAction: true, action: trimmed.slice(0, separator), fragment: trimmed.slice(separator + 1).trim() }
}

function includesNeedle(candidate: CommandCandidate, needle: string): boolean {
  return candidate.id.toLowerCase().includes(needle) || candidate.name.toLowerCase().includes(needle)
}

describe('Dev 控制台命令补全属性', () => {
  it('任意输入不崩溃，候选不重复且必定来自输入应用清单', () => {
    fc.assert(
      fc.property(INPUT, APPS, (input, apps) => {
        const suggestions = suggestAppCandidates(input, apps)
        expect(suggestions.length).toBeLessThanOrEqual(8)
        expect(new Set(suggestions.map(app => app.id)).size).toBe(suggestions.length)
        for (const suggestion of suggestions) expect(apps).toContain(suggestion)
      }),
    )
  })

  it('只有动作词写完才提示；-- 开头的目标片段与空动作不产生候选', () => {
    fc.assert(
      fc.property(INPUT, APPS, (input, apps) => {
        const { hasAction, fragment } = splitInput(input)
        const suggestions = suggestAppCandidates(input, apps)

        if (!hasAction || fragment.startsWith('--')) {
          expect(suggestions).toEqual([])
          return
        }
        if (fragment === '') {
          expect(suggestions).toEqual(apps.slice(0, 8))
          return
        }
        expect(suggestions.length).toBeLessThanOrEqual(Math.min(apps.length, 8))
      }),
    )
  })

  it('非空目标片段的每个候选都真实命中 id 或名称', () => {
    fc.assert(
      fc.property(INPUT, APPS, (input, apps) => {
        const { fragment } = splitInput(input)
        const needle = fragment.toLowerCase()
        if (!needle || fragment.startsWith('--')) return
        for (const suggestion of suggestAppCandidates(input, apps)) {
          expect(includesNeedle(suggestion, needle)).toBe(true)
        }
      }),
    )
  })

  it('补全保留动作词、结果幂等，且补全后的目标可再次被提示', () => {
    fc.assert(
      fc.property(INPUT, APPS, SAFE_ID, (input, apps, appId) => {
        const applied = applyCandidate(input, appId)
        const { hasAction, action } = splitInput(input)
        const appliedParts = splitInput(applied)

        if (hasAction) {
          expect(appliedParts.hasAction).toBe(true)
          expect(appliedParts.action).toBe(action)
          expect(appliedParts.fragment).toBe(appId)
        } else {
          expect(applied).toBe(appId)
        }

        // 补全必须二次收敛：无论输入有没有动作词，重复补全都不得再改变文本。
        expect(applyCandidate(applied, appId)).toBe(applied)

        // `--` 开头的片段是选项保留形态，本就不会出现在候选里；其余目标应能被再次提示。
        if (hasAction && !appId.startsWith('--')) {
          const allApps = apps.some(app => app.id === appId)
            ? apps
            : apps.concat([{ id: appId, name: appId }])
          expect(suggestAppCandidates(applied, allApps).some(app => app.id === appId)).toBe(true)
        }
      }),
    )
  })

  it('高危语料走确定性分支：--all 不提示、纯动作词不提示、空目标给全量', () => {
    const apps: CommandCandidate[] = [
      { id: 'demo', name: 'Demo' },
      { id: 'ledger', name: 'Ledger' },
    ]
    expect(suggestAppCandidates('stop --all', apps)).toEqual([])
    expect(suggestAppCandidates('stop --', apps)).toEqual([])
    expect(suggestAppCandidates('list', apps)).toEqual([])
    expect(suggestAppCandidates('stop ', apps)).toEqual(apps)
    expect(suggestAppCandidates('stop 🚀', apps)).toEqual([])
    expect(applyCandidate('stop demo', 'ledger')).toBe('stop ledger')
    expect(applyCandidate('', 'demo')).toBe('demo')
  })
})
