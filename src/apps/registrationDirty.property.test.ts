import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import { emptyAppRegistrationDraft } from './AppRegistrationEditor'
import {
  applyPickedExecutableToDraft,
  draftFromRegisteredApp,
  isAppRegistrationDirty,
  resolveHostShortcutsToSave,
  syncDraftAfterSave,
} from './registrationDirty'
import type { AppDisplayMode, AppHotkeyLaunchBehavior, InstalledAppInfo, RegisteredApp } from './types'

const SAFE_ID = fc.stringMatching(/^[A-Za-z0-9_-]{1,16}$/)
const NON_EMPTY_TEXT = fc.stringMatching(/^[A-Za-z0-9 _-]{1,20}$/).filter(s => s.trim().length > 0)
const DISPLAY_MODE = fc.constantFrom<AppDisplayMode>('default', 'top', 'window')
const LAUNCH_BEHAVIOR = fc.constantFrom<AppHotkeyLaunchBehavior>('launch', 'runningOnly')
const SHORTCUT = fc.record({
  id: SAFE_ID,
  title: NON_EMPTY_TEXT,
  icon: fc.option(fc.constantFrom('△', '☆', 'data:image/png;base64,AA'), { nil: undefined }),
  hotkey: fc.option(fc.constantFrom('Alt+1', 'Alt+2', 'Ctrl+Shift+K'), { nil: undefined }),
})
const REGISTERED_APP: fc.Arbitrary<RegisteredApp> = fc.record({
  id: SAFE_ID,
  name: NON_EMPTY_TEXT,
  path: fc.stringMatching(/^[A-Za-z]:\\[A-Za-z0-9_\\-]{1,24}\.exe$/),
  icon: fc.constantFrom('', 'A', 'data:image/png;base64,AA'),
  hotkey: fc.option(fc.constantFrom('Alt+A', 'Alt+B', 'Ctrl+Alt+Z'), { nil: undefined }),
  hotkeyLaunchBehavior: fc.option(LAUNCH_BEHAVIOR, { nil: undefined }),
  displayMode: DISPLAY_MODE,
  commands: fc.uniqueArray(SHORTCUT, { selector: shortcut => shortcut.id, maxLength: 4 }),
  autoStart: fc.boolean(),
})

describe('应用注册脏状态与默认空快捷命令属性', () => {
  it('任意已注册应用载入草稿并叠加异步元信息后均保持干净，保存同步后也必然干净', () => {
    fc.assert(
      fc.property(
        REGISTERED_APP,
        fc.constantFrom<'desktop-app' | 'service-app' | null>(null, 'desktop-app', 'service-app'),
        fc.array(SHORTCUT, { maxLength: 4 }),
        (app, asyncKind, candidates) => {
          const loaded = {
            ...draftFromRegisteredApp(app),
            appKind: asyncKind,
            hostShortcutCandidates: candidates,
          }
          expect(isAppRegistrationDirty(loaded, app, false)).toBe(false)

          const modified = { ...loaded, autoStart: !app.autoStart }
          expect(isAppRegistrationDirty(modified, app, false)).toBe(true)

          const reverted = { ...modified, autoStart: app.autoStart }
          expect(isAppRegistrationDirty(reverted, app, false)).toBe(false)

          const synced = syncDraftAfterSave(modified, app, asyncKind)
          expect(isAppRegistrationDirty(synced, app, false)).toBe(false)
        },
      ),
    )
  })

  it('新建应用选取任意带快捷命令清单的包时，草稿与保存结果始终不自动添加快捷图标', () => {
    fc.assert(
      fc.property(
        SAFE_ID,
        NON_EMPTY_TEXT,
        fc.array(SHORTCUT, { minLength: 1, maxLength: 5 }),
        (id, name, manifestCommands) => {
          const info: InstalledAppInfo = {
            id,
            name,
            version: '1.0.0',
            path: `D:\\Apps\\${id}\\${id}.exe`,
            icon: 'I',
            appKind: 'desktop-app',
            commands: manifestCommands,
          }
          const picked = applyPickedExecutableToDraft(emptyAppRegistrationDraft(), info, 'I')
          expect(picked.hostShortcuts).toEqual([])
          expect(picked.hostShortcutsEdited).toBe(false)
          expect(resolveHostShortcutsToSave(picked, null)).toEqual([])
          expect(isAppRegistrationDirty(picked, null, true)).toBe(true)
        },
      ),
    )
  })
})
