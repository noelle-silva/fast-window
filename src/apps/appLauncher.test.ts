import { beforeEach, describe, expect, it, vi } from 'vitest'
import { launchApp, restartApp } from './appLauncher'
import type { RegisteredApp } from './types'

const invoke = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({ invoke }))

function app(id: string): RegisteredApp {
  return {
    id, name: id, path: `${id}.exe`, icon: '', displayMode: 'default', commands: [], autoStart: false,
  }
}

describe('宿主启动与能力平台的边界', () => {
  beforeEach(() => { invoke.mockReset() })

  it('普通快捷入口通过启动参数执行，不请求能力服务', async () => {
    const target = app('demo')
    await launchApp(target, 'show', 'open')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('app_launch', {
      appId: target.id,
      exePath: target.path,
      args: ['--fw-launched', '--fw-action', 'show', '--fw-mode', 'default', '--fw-command', 'open'],
      options: undefined,
    })
  })

  it.each(['app_launch', 'app_restart'])('Quick Bar 在 %s 时获得平台连接参数', async command => {
    const target = app('quick-bar')
    const environment = [['FW_HOST_CAPABILITY_URL', 'http://localhost']]
    invoke.mockResolvedValueOnce(environment)
    if (command === 'app_launch') await launchApp(target, 'show')
    else await restartApp(target)
    expect(invoke).toHaveBeenCalledTimes(2)
    expect(invoke).toHaveBeenNthCalledWith(1, 'app_capability_env_vars')
    expect(invoke).toHaveBeenNthCalledWith(2, command, expect.objectContaining({
      appId: target.id,
      options: { extraEnvs: environment },
    }))
  })
})
