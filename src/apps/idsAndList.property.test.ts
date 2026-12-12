import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import type { Plugin } from '../constants'
import type { RegisteredApp, RegisteredAppCapabilitySelection } from './types'
import { generateSafeId } from './ids'
import {
  buildRegisteredAppListItems,
  parseRegisteredAppListItemId,
  registeredAppCapabilityListItemId,
  registeredAppListItemId,
  registeredAppShortcutListItemId,
} from './listItems'
import { filterListItems } from '../searchFilter'

const StubView = () => null
const SAFE_ID = fc.stringMatching(/^[A-Za-z0-9_-]{1,16}$/)
const TEXT = fc.string({ maxLength: 24 }).map(value => `n${value}`)
const HOSTILE_TEXT = fc.constantFrom(
  '',
  ' ',
  '\t\n',
  '__proto__',
  'constructor',
  'prototype',
  '..\\..\\etc\\passwd',
  'a/b/c',
  'C:\\Program Files\\App',
  '🚀 emoji 应用',
  'İstanbul',
  'ＡＢＣ',
  'a'.repeat(31) + '-b',
  'x'.repeat(10_000),
)
const SHORTCUT = fc.record({
  id: SAFE_ID,
  title: TEXT,
  icon: fc.option(fc.constant('△'), { nil: undefined }),
  hotkey: fc.option(fc.constant('Alt+O'), { nil: undefined }),
})
const APP = fc.record({
  id: SAFE_ID,
  name: TEXT,
  path: fc.string({ maxLength: 40 }),
  icon: fc.option(fc.constant('△'), { nil: undefined }),
  commands: fc.uniqueArray(SHORTCUT, { selector: shortcut => shortcut.id, maxLength: 4 }),
})
const SELECTION = fc.record({
  appId: SAFE_ID,
  capabilityId: SAFE_ID,
  title: TEXT,
  icon: fc.option(fc.constant('◇'), { nil: undefined }),
})

function toRegisteredApp(raw: {
  id: string
  name: string
  path: string
  icon: string | undefined
  commands: Array<{ id: string; title: string; icon?: string; hotkey?: string }>
}): RegisteredApp {
  return {
    id: raw.id,
    name: raw.name,
    path: raw.path,
    icon: raw.icon ?? '',
    displayMode: 'default',
    commands: raw.commands,
    autoStart: false,
  }
}

function toPlugin(raw: { id: string; name: string; keyword: string | undefined }): Plugin {
  return {
    id: raw.id,
    name: raw.name,
    description: raw.name,
    icon: 'x',
    keyword: raw.keyword,
    disabled: false,
    component: StubView,
  }
}

const FILTER_ITEM = fc.record({
  id: SAFE_ID,
  name: fc.string({ maxLength: 20 }),
  keyword: fc.option(fc.string({ maxLength: 20 }), { nil: undefined }),
})

describe('应用 ID 归一属性', () => {
  it('任意文本生成的 ID 都是合法、可复现且幂等的安全标识', () => {
    fc.assert(
      fc.property(fc.oneof(fc.string(), HOSTILE_TEXT), name => {
        const id = generateSafeId(name)
        expect(id.length).toBeGreaterThan(0)
        expect(id.length).toBeLessThanOrEqual(32)
        // 字符集本身已排除路径分隔符、点号、冒号与非 ASCII 字符。
        expect(id).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/)
        expect(generateSafeId(id)).toBe(id)
        expect(generateSafeId(name)).toBe(id)
      }),
    )
  })

  it('空串与纯符号文本回落到默认 ID，不产生路径或原型污染键', () => {
    expect(generateSafeId('')).toBe('untitled')
    expect(generateSafeId('   ')).toBe('untitled')
    expect(generateSafeId('🚀🚀')).toBe('untitled')
    expect(generateSafeId('__proto__')).toBe('proto')
    expect(generateSafeId('constructor')).toBe('constructor')
    expect(generateSafeId('a'.repeat(31) + '-b')).toBe('a'.repeat(31))
    expect(({} as Record<string, unknown>).polluted).toBeUndefined()
  })
})

describe('列表项 ID 属性', () => {
  it('应用、快捷入口与能力条目 ID 组合后解析回原选择', () => {
    fc.assert(
      fc.property(SAFE_ID, SAFE_ID, SAFE_ID, (appId, shortcutId, capabilityId) => {
        expect(parseRegisteredAppListItemId(registeredAppListItemId(appId))).toEqual({ type: 'app', appId })
        expect(parseRegisteredAppListItemId(registeredAppShortcutListItemId(appId, shortcutId))).toEqual({
          type: 'appShortcut',
          appId,
          shortcutId,
        })
        expect(parseRegisteredAppListItemId(registeredAppCapabilityListItemId(appId, capabilityId))).toEqual({
          type: 'appCapability',
          appId,
          capabilityId,
        })
      }),
    )
  })

  it('任意条目 ID 文本都不崩溃且落在四类选择之内', () => {
    fc.assert(
      fc.property(fc.oneof(fc.string(), HOSTILE_TEXT), itemId => {
        const selection = parseRegisteredAppListItemId(itemId)
        expect(['app', 'appShortcut', 'appCapability', 'plugin']).toContain(selection.type)
        if (selection.type === 'app') expect(itemId.startsWith('app:')).toBe(true)
        if (selection.type === 'appShortcut') expect(itemId.startsWith('app-shortcut:')).toBe(true)
        if (selection.type === 'appCapability') expect(itemId.startsWith('app-capability:')).toBe(true)
      }),
    )
  })
})

describe('注册应用列表构建属性', () => {
  it('条目顺序恒为「应用本体 → 快捷入口 → 能力」，且数量与内容完整', () => {
    fc.assert(
      fc.property(
        fc.uniqueArray(APP, { selector: app => app.id, maxLength: 5 }),
        fc.array(SELECTION, { maxLength: 5 }),
        (rawApps, rawSelections) => {
          const apps = rawApps.map(toRegisteredApp)
          const selections: RegisteredAppCapabilitySelection[] = rawSelections
          const items = buildRegisteredAppListItems(apps, {}, selections)

          const expectedCount =
            apps.length +
            apps.reduce((total, app) => total + app.commands.length, 0) +
            selections.filter(selection => apps.some(app => app.id === selection.appId)).length
          expect(items).toHaveLength(expectedCount)

          let cursor = 0
          for (const app of apps) {
            const appItem = items[cursor]
            expect(appItem.id).toBe(registeredAppListItemId(app.id))
            expect(parseRegisteredAppListItemId(appItem.id)).toEqual({ type: 'app', appId: app.id })
            cursor += 1

            for (const shortcut of app.commands) {
              const shortcutItem = items[cursor]
              expect(shortcutItem.id).toBe(registeredAppShortcutListItemId(app.id, shortcut.id))
              expect(parseRegisteredAppListItemId(shortcutItem.id)).toEqual({
                type: 'appShortcut',
                appId: app.id,
                shortcutId: shortcut.id,
              })
              cursor += 1
            }

            for (const selection of selections.filter(candidate => candidate.appId === app.id)) {
              const capabilityItem = items[cursor]
              expect(capabilityItem.id).toBe(registeredAppCapabilityListItemId(app.id, selection.capabilityId))
              expect(parseRegisteredAppListItemId(capabilityItem.id)).toEqual({
                type: 'appCapability',
                appId: app.id,
                capabilityId: selection.capabilityId,
              })
              cursor += 1
            }
          }
          expect(cursor).toBe(items.length)
          expect(buildRegisteredAppListItems(apps, {}, selections).map(item => item.id)).toEqual(
            items.map(item => item.id),
          )
        },
      ),
    )
  })
})

describe('列表搜索过滤属性', () => {
  it('空查询保持原列表引用，非空查询保持输入顺序的子序列', () => {
    fc.assert(
      fc.property(fc.array(FILTER_ITEM, { maxLength: 10 }), fc.oneof(fc.string(), HOSTILE_TEXT), (rawItems, query) => {
        const items = rawItems.map(toPlugin)
        expect(filterListItems(items, '')).toBe(items)

        const filtered = filterListItems(items, query)
        let lastIndex = -1
        for (const item of filtered) {
          const index = items.indexOf(item)
          expect(index).toBeGreaterThan(lastIndex)
          lastIndex = index
        }
      }),
    )
  })

  it('过滤是大小写与首尾空白不敏感的幂等谓词', () => {
    fc.assert(
      fc.property(fc.array(FILTER_ITEM, { maxLength: 10 }), fc.oneof(fc.string(), HOSTILE_TEXT), (rawItems, query) => {
        const items = rawItems.map(toPlugin)
        const filtered = filterListItems(items, query)
        const needle = query.trim().toLowerCase()

        expect(filterListItems(items, query.trim())).toEqual(filtered)
        expect(filterListItems(items, needle)).toEqual(filtered)
        expect(filterListItems(filtered, query)).toEqual(filtered)

        const expected = items.filter(item => {
          const keyword = item.keyword?.toLowerCase() || ''
          return needle === '' || item.name.toLowerCase().includes(needle) || keyword.includes(needle)
        })
        expect(filtered).toEqual(expected)
      }),
    )
  })
})
