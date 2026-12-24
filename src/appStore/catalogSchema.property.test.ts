import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import { parseSemverStrict } from './semver'
import { parseStoreCatalog } from './catalogSchema'
import type { StoreCatalog } from './catalogTypes'

const SAFE_ID_RE = /^[A-Za-z0-9_-]+$/
const SHA256_RE = /^[a-f0-9]{64}$/
const SAFE_ID = fc.stringMatching(/^[A-Za-z0-9_-]{1,16}$/)
const TEXT = fc.string({ maxLength: 24 }).map(value => `x${value}`)
const SEMVER_TEXT = fc
  .tuple(fc.integer({ min: 0, max: 999 }), fc.integer({ min: 0, max: 999 }), fc.integer({ min: 0, max: 999 }))
  .map(([major, minor, patch]) => `${major}.${minor}.${patch}`)
const SHA256 = fc.stringMatching(/^[a-f0-9]{64}$/)
const HTTPS_URL = fc.string({ maxLength: 32 }).map(value => `https://example.test/${encodeURIComponent(value)}`)
const ASSET = fc.record({
  downloadUrl: HTTPS_URL,
  sha256: SHA256,
  sizeBytes: fc.option(fc.nat({ max: Number.MAX_SAFE_INTEGER }), { nil: undefined }),
})
const ICON = fc.oneof(
  HTTPS_URL.map(url => ({ type: 'url' as const, url })),
  fc.string({ maxLength: 32 }).map(value => ({ type: 'data' as const, dataUrl: `data:image/png;base64,${encodeURIComponent(value)}` })),
)
const COMMANDS = fc.uniqueArray(
  fc.record({
    id: SAFE_ID,
    title: TEXT,
    icon: fc.option(fc.constantFrom('△', '📦', 'x'), { nil: undefined }),
    hotkey: fc.option(fc.constantFrom('Alt+O', 'control+shift+K'), { nil: undefined }),
  }),
  { selector: command => command.id, maxLength: 4 },
)
const APP = fc
  .record({
    type: fc.constantFrom('desktop-app', 'service-app', undefined),
    id: SAFE_ID,
    name: TEXT,
    description: TEXT,
    version: SEMVER_TEXT,
    icon: ICON,
    windows: ASSET,
    commands: fc.option(COMMANDS, { nil: undefined }),
  })
  .map(({ windows, commands, ...app }) => ({
    ...app,
    platforms: { windows },
    ...(commands === undefined ? {} : { commands }),
  }))
const HOST = fc
  .record({
    id: fc.constant('fast-window'),
    name: TEXT,
    version: SEMVER_TEXT,
    windows: ASSET,
  })
  .map(({ windows, ...host }) => ({
    ...host,
    platforms: { windows: { ...windows, installerType: 'msi' } },
  }))
const CATALOG = fc
  .record({
    catalogVersion: fc.constant(2),
    generatedAt: fc.option(TEXT, { nil: undefined }),
    host: fc.option(HOST, { nil: undefined }),
    apps: fc.uniqueArray(APP, { selector: app => app.id, maxLength: 8 }),
  })
  .map(catalog => JSON.parse(JSON.stringify(catalog)) as Record<string, unknown>)

function expectValidCatalog(catalog: StoreCatalog): void {
  expect(catalog.catalogVersion).toBe(2)
  for (let index = 0; index < catalog.apps.length; index += 1) {
    const app = catalog.apps[index]
    expect(app.id).toMatch(SAFE_ID_RE)
    expect(parseSemverStrict(app.version)).not.toBeNull()
    expect(app.platforms.windows.downloadUrl).toMatch(/^https:\/\//i)
    expect(app.platforms.windows.sha256).toMatch(SHA256_RE)
    if (app.platforms.windows.sizeBytes !== undefined) {
      expect(Number.isSafeInteger(app.platforms.windows.sizeBytes)).toBe(true)
      expect(app.platforms.windows.sizeBytes).toBeGreaterThanOrEqual(0)
    }
    if (app.icon.type === 'url') expect(app.icon.url).toMatch(/^https:\/\//i)
    else expect(app.icon.dataUrl.startsWith('data:image/')).toBe(true)
    const commandIds = (app.commands ?? []).map(command => command.id)
    expect(new Set(commandIds).size).toBe(commandIds.length)
    if (index > 0) expect(catalog.apps[index - 1].name.localeCompare(app.name)).toBeLessThanOrEqual(0)
  }
}

function expectNoPrototypePollution(): void {
  expect(({} as Record<string, unknown>).polluted).toBeUndefined()
  expect(Object.prototype).not.toHaveProperty('polluted')
  expect(Object.prototype).not.toHaveProperty('injected')
}

describe('catalogSchema 属性', () => {
  it('合法目录解析后满足类型不变量且按名称稳定排序', () => {
    fc.assert(
      fc.property(CATALOG, raw => {
        const inputIds = (raw.apps as Array<{ id: string; name: string }>).map(app => app.id).sort()
        const inputIndex = new Map(
          (raw.apps as Array<{ id: string; name: string }>).map((app, index) => [app.id, index] as const),
        )

        const catalog = parseStoreCatalog(raw)
        expectValidCatalog(catalog)
        expect(catalog.apps.map(app => app.id).sort()).toEqual(inputIds)

        for (let index = 1; index < catalog.apps.length; index += 1) {
          const previous = catalog.apps[index - 1]
          const current = catalog.apps[index]
          if (previous.name === current.name) {
            expect(inputIndex.get(previous.id)!, previous.id).toBeLessThan(inputIndex.get(current.id)!)
          }
        }
      }),
    )
  })

  it('任意输入要么被拒绝，要么产出满足不变量的目录', () => {
    fc.assert(
      fc.property(fc.anything(), raw => {
        let catalog: StoreCatalog | null = null
        try {
          catalog = parseStoreCatalog(raw)
        } catch (error) {
          expect(error).toBeInstanceOf(Error)
        }
        if (catalog) expectValidCatalog(catalog)
        expectNoPrototypePollution()
      }),
    )
  })

  it('畸形缺失字段与超长/路径/原型污染键语料全部被拒绝且不污染原型', () => {
    const validApp = {
      type: 'desktop-app',
      id: 'demo-app',
      name: 'Demo',
      description: 'Demo app',
      version: '1.2.3',
      icon: { type: 'url', url: 'https://example.test/icon.png' },
      platforms: {
        windows: {
          downloadUrl: 'https://example.test/demo.zip',
          sha256: 'a'.repeat(64),
          sizeBytes: 1024,
        },
      },
    }

    const malformed: unknown[] = [
      {},
      { catalogVersion: 1, apps: [] },
      { catalogVersion: 3, apps: [] },
      { catalogVersion: '2', apps: [] },
      { catalogVersion: 2 },
      { catalogVersion: 2, apps: {} },
      { catalogVersion: 2, apps: [null] },
      { catalogVersion: 2, apps: [{ ...validApp, id: '' }] },
      { catalogVersion: 2, apps: [{ ...validApp, id: 'a/b' }] },
      { catalogVersion: 2, apps: [{ ...validApp, id: 'a b' }] },
      { catalogVersion: 2, apps: [{ ...validApp, name: '   ' }] },
      { catalogVersion: 2, apps: [{ ...validApp, version: '1.2' }] },
      { catalogVersion: 2, apps: [{ ...validApp, version: '01.2.3.4' }] },
      { catalogVersion: 2, apps: [{ ...validApp, icon: { type: 'url', url: 'http://example.test/icon.png' } }] },
      { catalogVersion: 2, apps: [{ ...validApp, icon: { type: 'file', path: 'x' } }] },
      {
        catalogVersion: 2,
        apps: [{ ...validApp, platforms: { windows: { ...validApp.platforms.windows, sha256: 'xyz' } } }],
      },
      {
        catalogVersion: 2,
        apps: [{ ...validApp, platforms: { windows: { ...validApp.platforms.windows, sizeBytes: -1 } } }],
      },
      {
        catalogVersion: 2,
        apps: [{ ...validApp, platforms: { windows: { ...validApp.platforms.windows, sizeBytes: 1.5 } } }],
      },
      {
        catalogVersion: 2,
        apps: [
          {
            ...validApp,
            commands: [
              { id: 'open', title: 'Open' },
              { id: 'open', title: 'Open again' },
            ],
          },
        ],
      },
      JSON.parse('{"catalogVersion":2,"apps":[{"__proto__":{"polluted":true},"constructor":{"prototype":{"polluted":true}}}]}'),
    ]

    for (const raw of malformed) {
      expect(() => parseStoreCatalog(raw)).toThrow()
      expectNoPrototypePollution()
    }
  })

  it('合法条目携带原型污染键时仍按白名单字段产出新对象', () => {
    // JSON.parse 会把 "__proto__" 建成自有属性而不是改写原型；
    // 解析器必须只挑白名单字段，绝不把危险键带进输出对象。
    const raw = JSON.parse(
      '{"__proto__":{"polluted":true},"catalogVersion":2,"apps":[' +
        '{"__proto__":{"polluted":true},"constructor":{"prototype":{"polluted":true}},' +
        '"type":"desktop-app","id":"demo-app","name":"Demo","description":"Demo app",' +
        '"version":"1.2.3","icon":{"type":"url","url":"https://example.test/icon.png"},' +
        '"platforms":{"windows":{"downloadUrl":"https://example.test/demo.zip","sha256":"' +
        'b'.repeat(64) +
        '"}}}]}',
    )
    const catalog = parseStoreCatalog(raw)
    expect(catalog.apps[0].id).toBe('demo-app')
    expect(Object.keys(catalog.apps[0])).not.toContain('__proto__')
    expectNoPrototypePollution()
  })

  it('超长文本与 Unicode/Emoji 不崩溃且保持白名单输出', () => {
    const catalog = parseStoreCatalog({
      catalogVersion: 2,
      generatedAt: `🕒 ${'x'.repeat(100_000)}`,
      apps: [
        {
          type: 'desktop-app',
          id: 'demo-app',
          name: `演示 🚀 ${'长'.repeat(50_000)}`,
          description: `路径 ..\\..\\ ${'描述'.repeat(10_000)}`,
          version: '1.2.3',
          icon: { type: 'data', dataUrl: `data:image/png;base64,${'A'.repeat(10_000)}` },
          platforms: {
            windows: {
              downloadUrl: `https://example.test/${encodeURIComponent('🚀'.repeat(1_000))}`,
              sha256: 'c'.repeat(64),
            },
          },
        },
      ],
    })
    expectValidCatalog(catalog)
    expect(catalog.apps[0].name.startsWith('演示 🚀')).toBe(true)
  })

  it('兼容 fast-window-release-workflows fw-host 生成的 catalog.host.versions 历史数组', () => {
    const latestSha = 'd'.repeat(64)
    const olderSha = 'e'.repeat(64)
    const catalog = parseStoreCatalog({
      catalogVersion: 2,
      generatedAt: '2026-12-24T09:00:00Z',
      host: {
        id: 'fast-window',
        name: 'Fast Window',
        version: '1.11.0',
        platforms: {
          windows: {
            installerType: 'msi',
            downloadUrl: 'https://github.com/eucli-projects/fast-window/releases/download/vhost-1.11.0/fast-window-1.11.0-windows-x64.msi',
            sha256: latestSha,
            sizeBytes: 12_345_678,
          },
        },
        versions: [
          {
            version: '1.11.0',
            tag: 'vhost-1.11.0',
            publishedAt: '2026-12-24T09:00:00Z',
            platforms: {
              windows: {
                installerType: 'msi',
                downloadUrl: 'https://github.com/eucli-projects/fast-window/releases/download/vhost-1.11.0/fast-window-1.11.0-windows-x64.msi',
                sha256: latestSha,
                sizeBytes: 12_345_678,
              },
            },
          },
          {
            version: '1.10.0',
            tag: 'vhost-1.10.0',
            publishedAt: '2026-12-20T09:00:00Z',
            platforms: {
              windows: {
                installerType: 'msi',
                downloadUrl: 'https://github.com/eucli-projects/fast-window/releases/download/vhost-1.10.0/fast-window-1.10.0-windows-x64.msi',
                sha256: olderSha,
                sizeBytes: 12_000_000,
              },
            },
          },
        ],
      },
      apps: [],
    })

    expectValidCatalog(catalog)
    expect(catalog.host).toEqual({
      id: 'fast-window',
      name: 'Fast Window',
      version: '1.11.0',
      platforms: {
        windows: {
          installerType: 'msi',
          downloadUrl: 'https://github.com/eucli-projects/fast-window/releases/download/vhost-1.11.0/fast-window-1.11.0-windows-x64.msi',
          sha256: latestSha,
          sizeBytes: 12_345_678,
        },
      },
    })
  })
})
