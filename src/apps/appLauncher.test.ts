import { beforeEach, describe, expect, it, vi } from 'vitest'
import { formatAppLaunchError, launchApp, launchAppWithFeedback, restartApp } from './appLauncher'
import type { RegisteredApp } from './types'

const invoke = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({ invoke }))

function app(id: string, appKind?: RegisteredApp['appKind']): RegisteredApp {
  return {
    id, name: id, path: `${id}.exe`, icon: '', displayMode: 'default', commands: [], autoStart: false,
    ...(appKind ? { appKind } : {}),
  }
}

describe('宿主受管启动统一边界', () => {
  beforeEach(() => { invoke.mockReset() })

  it('普通应用与快捷命令通过标准启动参数执行，不额外查询能力环境变量', async () => {
    const target = app('demo')
    await launchApp(target, 'show', 'open')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('app_launch', {
      appId: target.id,
      exePath: target.path,
      args: ['--fw-launched', '--fw-action', 'show', '--fw-mode', 'default', '--fw-command', 'open'],
    })
  })

  it.each(['app_launch', 'app_restart'])('Quick Bar 与其他受管应用在 %s 时完全一致，不做特判', async command => {
    const target = app('quick-bar')
    if (command === 'app_launch') await launchApp(target, 'show')
    else await restartApp(target)
    expect(invoke).toHaveBeenCalledExactlyOnceWith(command, {
      appId: target.id,
      exePath: target.path,
      args: ['--fw-launched', '--fw-action', 'show', '--fw-mode', 'default'],
    })
  })

  it.each<[string, RegisteredApp['appKind']]>([
    ['普通桌面应用（缺省 appKind）', undefined],
    ['普通桌面应用（desktop-app）', 'desktop-app'],
    ['服务类应用（service-app）', 'service-app'],
  ])('%s 启动失败时均统一反馈错误提示，不静默吞错', async (_label, appKind) => {
    const conflict = '应用 demo 当前正在运行旧程序，与已注册目标路径不一致；请先手动停止或重启该应用'
    invoke.mockRejectedValueOnce(conflict)
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const onError = vi.fn()

    const ok = await launchAppWithFeedback(app('demo', appKind), 'show', onError)

    warnSpy.mockRestore()
    expect(ok).toBe(false)
    expect(onError).toHaveBeenCalledExactlyOnceWith(conflict)
  })

  it('快捷入口启动失败时使用定制兜底文案并透传实际错误', async () => {
    invoke.mockRejectedValueOnce('   ')
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const onError = vi.fn()

    const ok = await launchAppWithFeedback(app('demo', 'desktop-app'), 'show', onError, {
      command: 'open',
      fallbackMessage: '打开快捷入口失败',
    })

    warnSpy.mockRestore()
    expect(ok).toBe(false)
    expect(onError).toHaveBeenCalledExactlyOnceWith('打开快捷入口失败')
    expect(formatAppLaunchError(new Error('文件不存在'))).toBe('文件不存在')
    expect(formatAppLaunchError({ message: '路径冲突' })).toBe('路径冲突')
    expect(formatAppLaunchError(null)).toBe('启动应用失败')
  })
})
