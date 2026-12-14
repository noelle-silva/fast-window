import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { emptyAppRegistrationDraft, type AppRegistrationDraft } from './AppRegistrationEditor'
import AppRegistrationSaveButton from './AppRegistrationSaveButton'
import {
  applyPickedExecutableToDraft,
  draftFromRegisteredApp,
  isAppRegistrationDirty,
  normalizeHostShortcuts,
  resolveHostShortcutsToSave,
  syncDraftAfterSave,
} from './registrationDirty'
import type { InstalledAppInfo, RegisteredApp } from './types'

function sampleApp(overrides: Partial<RegisteredApp> = {}): RegisteredApp {
  return {
    id: 'demo-app',
    name: 'Demo App',
    path: 'D:\\Apps\\demo-app\\demo-app.exe',
    icon: 'D',
    hotkey: 'Alt+D',
    hotkeyLaunchBehavior: 'launch',
    displayMode: 'default',
    commands: [{ id: 'open', title: '打开主页', icon: 'O', hotkey: 'Alt+1' }],
    autoStart: false,
    ...overrides,
  }
}

function sampleInstalledInfo(overrides: Partial<InstalledAppInfo> = {}): InstalledAppInfo {
  return {
    id: 'fresh-app',
    name: 'Fresh App',
    version: '1.0.0',
    path: 'D:\\Apps\\fresh-app\\fresh-app.exe',
    icon: 'F',
    appKind: 'desktop-app',
    commands: [
      { id: 'open', title: '打开' },
      { id: 'search', title: '搜索', icon: 'S' },
    ],
    ...overrides,
  }
}

describe('应用注册未保存修改（黄点）判定', () => {
  it('刚选中已有应用时无未保存修改，异步补充元信息与候选快捷命令也不触发黄点', () => {
    const app = sampleApp()
    const draft = draftFromRegisteredApp(app)
    expect(isAppRegistrationDirty(draft, app, false)).toBe(false)

    const withAsyncMeta: AppRegistrationDraft = {
      ...draft,
      appKind: 'service-app',
      hostShortcutCandidates: [{ id: 'extra', title: '额外命令' }],
      hostShortcutsEdited: true,
    }
    expect(isAppRegistrationDirty(withAsyncMeta, app, false)).toBe(false)
  })

  it('未选中应用且非新建模式时不触发黄点', () => {
    expect(isAppRegistrationDirty(emptyAppRegistrationDraft(), null, false)).toBe(false)
  })

  it('仅首尾空白差异或无快捷键时的唤起行为差异不触发黄点', () => {
    const app = sampleApp({ hotkey: undefined, hotkeyLaunchBehavior: undefined })
    const draft: AppRegistrationDraft = {
      ...draftFromRegisteredApp(app),
      name: '  Demo App  ',
      path: '  D:\\Apps\\demo-app\\demo-app.exe  ',
      hotkey: '   ',
      hotkeyLaunchBehavior: 'runningOnly',
    }
    expect(isAppRegistrationDirty(draft, app, false)).toBe(false)
  })

  it.each<[string, (base: AppRegistrationDraft) => AppRegistrationDraft]>([
    ['名称变更', base => ({ ...base, name: 'Demo App Plus' })],
    ['路径变更', base => ({ ...base, path: 'D:\\Apps\\demo-app\\v2\\demo-app.exe' })],
    ['图标变更', base => ({ ...base, icon: 'data:image/png;base64,AAAA' })],
    ['快捷键变更', base => ({ ...base, hotkey: 'Alt+Shift+D' })],
    ['清空快捷键', base => ({ ...base, hotkey: '' })],
    ['有快捷键时切换唤起行为', base => ({ ...base, hotkeyLaunchBehavior: 'runningOnly' })],
    ['展示模式变更', base => ({ ...base, displayMode: 'top' })],
    ['开机自启变更', base => ({ ...base, autoStart: true })],
    ['新增宿主快捷命令', base => ({ ...base, hostShortcuts: [...base.hostShortcuts, { id: 'new', title: '新建' }] })],
    ['删除宿主快捷命令', base => ({ ...base, hostShortcuts: [] })],
    ['修改宿主快捷命令标题', base => ({ ...base, hostShortcuts: [{ ...base.hostShortcuts[0], title: '改名' }] })],
    ['修改宿主快捷命令快捷键', base => ({ ...base, hostShortcuts: [{ ...base.hostShortcuts[0], hotkey: 'Alt+9' }] })],
    ['修改宿主快捷命令图标', base => ({ ...base, hostShortcuts: [{ ...base.hostShortcuts[0], icon: 'X' }] })],
  ])('修改「%s」后立即判定为未保存，改回原值后恢复干净', (_label, mutate) => {
    const app = sampleApp()
    const clean = draftFromRegisteredApp(app)
    const dirty = mutate(clean)
    expect(isAppRegistrationDirty(dirty, app, false)).toBe(true)
    expect(isAppRegistrationDirty(clean, app, false)).toBe(false)
  })

  it('调整多个宿主快捷命令顺序也会触发未保存提醒', () => {
    const app = sampleApp({
      commands: [
        { id: 'first', title: '第一' },
        { id: 'second', title: '第二' },
      ],
    })
    const clean = draftFromRegisteredApp(app)
    const reordered: AppRegistrationDraft = {
      ...clean,
      hostShortcuts: [clean.hostShortcuts[1], clean.hostShortcuts[0]],
    }
    expect(isAppRegistrationDirty(reordered, app, false)).toBe(true)
  })

  it('新建应用模式下空表单无黄点，填写任意有效配置后亮起黄点', () => {
    const blank = emptyAppRegistrationDraft()
    expect(isAppRegistrationDirty(blank, null, true)).toBe(false)
    expect(isAppRegistrationDirty({ ...blank, name: '新应用' }, null, true)).toBe(true)
    expect(isAppRegistrationDirty({ ...blank, path: 'C:\\a.exe' }, null, true)).toBe(true)
    expect(isAppRegistrationDirty({ ...blank, displayMode: 'window' }, null, true)).toBe(true)
    expect(isAppRegistrationDirty({ ...blank, autoStart: true }, null, true)).toBe(true)
    expect(isAppRegistrationDirty({ ...blank, hostShortcuts: [{ id: 'a', title: 'A' }] }, null, true)).toBe(true)
  })

  it('保存成功后同步草稿立即消除黄点，即使保存阶段补齐了名称、图标或去除了首尾空白', () => {
    const original = sampleApp({ icon: '' })
    const dirtyDraft: AppRegistrationDraft = {
      ...draftFromRegisteredApp(original),
      name: '   ',
      icon: '',
      hotkey: '  Alt+K  ',
      hostShortcutsEdited: true,
    }
    const savedApp: RegisteredApp = {
      ...original,
      name: 'Resolved Name',
      icon: 'data:image/png;base64,ICON',
      hotkey: 'Alt+K',
      hotkeyLaunchBehavior: 'launch',
      commands: original.commands,
    }
    const synced = syncDraftAfterSave(dirtyDraft, savedApp, 'desktop-app')
    expect(synced.hostShortcutsEdited).toBe(false)
    expect(isAppRegistrationDirty(synced, savedApp, false)).toBe(false)
  })
})

describe('新应用默认不自动添加快捷图标（前端注册流）', () => {
  it('新建应用选择可执行文件时，不将清单中的 commands 自动填入宿主快捷命令', () => {
    const blank = emptyAppRegistrationDraft()
    const info = sampleInstalledInfo()
    const next = applyPickedExecutableToDraft(blank, info, 'F')

    expect(next.name).toBe('Fresh App')
    expect(next.path).toBe(info.path)
    expect(next.icon).toBe('F')
    expect(next.appKind).toBe('desktop-app')
    expect(next.hostShortcuts).toEqual([])
    expect(next.hostShortcutsEdited).toBe(false)
    expect(next.hostShortcutCandidates).toBeNull()
  })

  it('编辑已有应用并重新选择文件时，保留用户已登记的快捷命令而不被清单覆盖', () => {
    const existing = sampleApp()
    const draft = draftFromRegisteredApp(existing)
    const info = sampleInstalledInfo()
    const next = applyPickedExecutableToDraft(draft, info, 'F')

    expect(next.hostShortcuts).toEqual(existing.commands)
    expect(next.hostShortcutsEdited).toBe(false)
    expect(next.hostShortcutCandidates).toBeNull()
  })

  it('保存新建应用且用户未手动登记快捷命令时，落盘列表为空而非清单命令', () => {
    const draft: AppRegistrationDraft = {
      ...emptyAppRegistrationDraft(),
      name: 'Fresh App',
      path: 'D:\\Apps\\fresh-app\\fresh-app.exe',
    }
    expect(resolveHostShortcutsToSave(draft, null)).toEqual([])
  })

  it('保存已有应用且未改动快捷命令时保留原有命令，手动编辑后按规范化结果保存', () => {
    const existing = sampleApp()
    const untouched = draftFromRegisteredApp(existing)
    expect(resolveHostShortcutsToSave(untouched, existing)).toEqual(existing.commands)

    const edited: AppRegistrationDraft = {
      ...untouched,
      hostShortcutsEdited: true,
      hostShortcuts: [
        { id: '  quick  ', title: '  快速启动  ', icon: '  ', hotkey: ' Alt+Q ' },
        { id: '   ', title: '空 ID 应被过滤' },
      ],
    }
    expect(resolveHostShortcutsToSave(edited, existing)).toEqual([
      { id: 'quick', title: '快速启动', icon: undefined, hotkey: 'Alt+Q' },
    ])
    expect(normalizeHostShortcuts(edited.hostShortcuts)).toEqual([
      { id: 'quick', title: '快速启动', icon: undefined, hotkey: 'Alt+Q' },
    ])
  })
})

describe('保存按钮黄点渲染契约', () => {
  it('无未保存修改时不渲染黄点，存在未保存修改时展示带可访问提示的黄点', () => {
    const cleanHtml = renderToStaticMarkup(
      createElement(AppRegistrationSaveButton, {
        hasUnsavedChanges: false,
        saving: false,
        onSave: () => {},
      }),
    )
    expect(cleanHtml).toContain('data-testid="app-registration-save-btn"')
    expect(cleanHtml).toContain('data-unsaved-changes="false"')
    expect(cleanHtml).not.toContain('data-testid="app-registration-unsaved-dot"')
    expect(cleanHtml).toContain('保存')

    const dirtyHtml = renderToStaticMarkup(
      createElement(AppRegistrationSaveButton, {
        hasUnsavedChanges: true,
        saving: false,
        onSave: () => {},
      }),
    )
    expect(dirtyHtml).toContain('data-unsaved-changes="true"')
    expect(dirtyHtml).toContain('data-testid="app-registration-unsaved-dot"')
    expect(dirtyHtml).toContain('有未保存的修改')

    const savingHtml = renderToStaticMarkup(
      createElement(AppRegistrationSaveButton, {
        hasUnsavedChanges: true,
        saving: true,
        onSave: () => {},
      }),
    )
    expect(savingHtml).toContain('保存中…')
    expect(savingHtml).toContain('disabled')
  })
})
