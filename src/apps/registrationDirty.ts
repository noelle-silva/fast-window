import { emptyAppRegistrationDraft, type AppRegistrationDraft } from './AppRegistrationEditor'
import type {
  AppHotkeyLaunchBehavior,
  InstalledAppInfo,
  RegisteredApp,
  RegisteredAppShortcut,
} from './types'

export function normalizeHostShortcuts(shortcuts: RegisteredAppShortcut[]): RegisteredAppShortcut[] {
  return shortcuts
    .map(shortcut => ({
      ...shortcut,
      id: shortcut.id.trim(),
      title: shortcut.title.trim(),
      icon: shortcut.icon?.trim() || undefined,
      hotkey: shortcut.hotkey?.trim() || undefined,
    }))
    .filter(shortcut => shortcut.id && shortcut.title)
}

export function draftFromRegisteredApp(app: RegisteredApp): AppRegistrationDraft {
  return {
    name: app.name,
    path: app.path,
    icon: app.icon || '',
    hotkey: app.hotkey ?? '',
    hotkeyLaunchBehavior: app.hotkeyLaunchBehavior ?? 'launch',
    displayMode: app.displayMode,
    autoStart: app.autoStart,
    hostShortcuts: Array.isArray(app.commands) ? app.commands : [],
    hostShortcutsEdited: false,
    hostShortcutCandidates: null,
    appKind: app.appKind ?? null,
  }
}

function normalizeHotkeyBehavior(
  hotkey: string,
  behavior: AppHotkeyLaunchBehavior | undefined,
): AppHotkeyLaunchBehavior | undefined {
  return hotkey.trim() ? (behavior ?? 'launch') : undefined
}

function hostShortcutsEqual(
  left: RegisteredAppShortcut[],
  right: RegisteredAppShortcut[],
): boolean {
  const a = normalizeHostShortcuts(left)
  const b = normalizeHostShortcuts(right)
  if (a.length !== b.length) return false
  return a.every((item, index) => {
    const other = b[index]
    return item.id === other.id
      && item.title === other.title
      && item.icon === other.icon
      && item.hotkey === other.hotkey
  })
}

function draftsMatch(draft: AppRegistrationDraft, baseline: AppRegistrationDraft): boolean {
  return draft.name.trim() === baseline.name.trim()
    && draft.path.trim() === baseline.path.trim()
    && (draft.icon || '') === (baseline.icon || '')
    && draft.hotkey.trim() === baseline.hotkey.trim()
    && normalizeHotkeyBehavior(draft.hotkey, draft.hotkeyLaunchBehavior)
      === normalizeHotkeyBehavior(baseline.hotkey, baseline.hotkeyLaunchBehavior)
    && draft.displayMode === baseline.displayMode
    && draft.autoStart === baseline.autoStart
    && hostShortcutsEqual(draft.hostShortcuts, baseline.hostShortcuts)
}

export function isAppRegistrationDirty(
  draft: AppRegistrationDraft,
  selectedApp: RegisteredApp | null,
  creating: boolean,
): boolean {
  if (creating) return !draftsMatch(draft, emptyAppRegistrationDraft())
  if (!selectedApp) return false
  return !draftsMatch(draft, draftFromRegisteredApp(selectedApp))
}

export function applyPickedExecutableToDraft(
  prev: AppRegistrationDraft,
  info: InstalledAppInfo,
  nextIcon: string,
): AppRegistrationDraft {
  return {
    ...prev,
    name: info.name,
    path: info.path,
    icon: nextIcon,
    hostShortcutCandidates: null,
    appKind: info.appKind ?? null,
  }
}

export function resolveHostShortcutsToSave(
  draft: AppRegistrationDraft,
  existingApp: RegisteredApp | null,
): RegisteredAppShortcut[] {
  if (draft.hostShortcutsEdited) return normalizeHostShortcuts(draft.hostShortcuts)
  return Array.isArray(existingApp?.commands) ? existingApp.commands : []
}

export function syncDraftAfterSave(
  prev: AppRegistrationDraft,
  savedApp: RegisteredApp,
  appKind: AppRegistrationDraft['appKind'],
): AppRegistrationDraft {
  return {
    ...prev,
    name: savedApp.name,
    path: savedApp.path,
    icon: savedApp.icon || '',
    hotkey: savedApp.hotkey ?? '',
    hotkeyLaunchBehavior: savedApp.hotkeyLaunchBehavior ?? 'launch',
    displayMode: savedApp.displayMode,
    autoStart: savedApp.autoStart,
    hostShortcuts: Array.isArray(savedApp.commands) ? savedApp.commands : [],
    hostShortcutsEdited: false,
    appKind,
  }
}
