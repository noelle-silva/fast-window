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

// 宿主后端在所有受管启动路径统一注入平台服务连接环境变量，前端无需按应用特判。
function launchRequest(app: RegisteredApp, action: AppActivationAction, command?: string) {
  return { appId: app.id, exePath: app.path, args: buildLaunchArgs(app, action, command) }
}

export function formatAppLaunchError(error: unknown, fallback = '启动应用失败'): string {
  if (error instanceof Error && error.message.trim()) return error.message.trim()
  if (typeof error === 'object' && error !== null && 'message' in error) {
    const message = String((error as { message?: unknown }).message ?? '').trim()
    if (message) return message
  }
  if (typeof error === 'string' && error.trim()) return error.trim()
  return fallback
}

export async function launchApp(
  app: RegisteredApp,
  action: AppActivationAction = 'toggle',
  command?: string,
): Promise<void> {
  await invoke('app_launch', launchRequest(app, action, command))
}

/**
 * 统一的界面启动入口：无论桌面应用、服务类应用还是快捷入口，启动失败均统一向用户展示错误提示。
 */
export async function launchAppWithFeedback(
  app: RegisteredApp,
  action: AppActivationAction,
  onError: (message: string) => void | Promise<void>,
  options?: { command?: string; fallbackMessage?: string },
): Promise<boolean> {
  try {
    await launchApp(app, action, options?.command)
    return true
  } catch (error) {
    console.warn('[app] launch failed:', error)
    await onError(formatAppLaunchError(error, options?.fallbackMessage))
    return false
  }
}

export async function restartApp(app: RegisteredApp, action: AppActivationAction = 'show'): Promise<AppStopResult> {
  return invoke<AppStopResult>('app_restart', launchRequest(app, action))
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
