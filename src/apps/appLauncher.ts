import { invoke } from '@tauri-apps/api/core'
import type { AppActivationAction, AppStatus, AppStopResult, RegisteredApp } from './types'

function buildLaunchArgs(app: RegisteredApp, action: AppActivationAction, command?: string): string[] {
  const args: string[] = ['--fw-launched']

  args.push('--fw-action', action)

  args.push('--fw-mode', app.displayMode ?? 'default')

  if (command) {
    args.push('--fw-command', command)
  }

  if (app.windowWidth != null) args.push('--fw-width', String(app.windowWidth))
  if (app.windowHeight != null) args.push('--fw-height', String(app.windowHeight))
  if (app.windowX != null) args.push('--fw-x', String(app.windowX))
  if (app.windowY != null) args.push('--fw-y', String(app.windowY))

  return args
}

// Quick Bar 通过启动环境连接平台，主页无需读取或保存能力清单。
async function launchRequest(app: RegisteredApp, action: AppActivationAction, command?: string) {
  const options = app.id === 'quick-bar'
    ? { extraEnvs: await invoke<Array<[string, string]>>('app_capability_env_vars') }
    : undefined
  return { appId: app.id, exePath: app.path, args: buildLaunchArgs(app, action, command), options }
}

export async function launchApp(
  app: RegisteredApp,
  action: AppActivationAction = 'toggle',
  command?: string,
): Promise<void> {
  await invoke('app_launch', await launchRequest(app, action, command))
}

export async function restartApp(app: RegisteredApp, action: AppActivationAction = 'show'): Promise<AppStopResult> {
  return invoke<AppStopResult>('app_restart', await launchRequest(app, action))
}

export async function openAppFolder(app: RegisteredApp): Promise<void> {
  await invoke('app_open_folder', { exePath: app.path })
}

export async function stopApp(id: string): Promise<AppStopResult> {
  return invoke<AppStopResult>('app_stop', { appId: id })
}

export async function forceStopApp(id: string): Promise<AppStopResult> {
  return invoke<AppStopResult>('app_force_stop', { appId: id })
}

export async function getAppStatus(id: string): Promise<AppStatus> {
  return invoke<AppStatus>('app_status', { appId: id })
}

export async function getAppStatuses(ids: string[]): Promise<Record<string, AppStatus>> {
  return invoke<Record<string, AppStatus>>('app_status_many', { appIds: ids })
}
