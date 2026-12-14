import { describe, expect, it } from 'vitest'
import {
  formatCliControlEndpoint,
  isValidCliControlPort,
  maskControlToken,
  normalizeCliControlStatus,
} from './cliControl'

describe('cliControl 正式版命令行控制服务适配契约', () => {
  it('校验合法端口范围（1024-65535）并拒绝非法输入', () => {
    expect(isValidCliControlPort('47821')).toBe(true)
    expect(isValidCliControlPort('1024')).toBe(true)
    expect(isValidCliControlPort('65535')).toBe(true)
    expect(isValidCliControlPort('1023')).toBe(false)
    expect(isValidCliControlPort('0')).toBe(false)
    expect(isValidCliControlPort('65536')).toBe(false)
    expect(isValidCliControlPort('47821.5')).toBe(false)
    expect(isValidCliControlPort('abc')).toBe(false)
    expect(isValidCliControlPort('')).toBe(false)
  })

  it('格式化监听地址与令牌脱敏显示', () => {
    expect(formatCliControlEndpoint(47821)).toBe('127.0.0.1:47821')
    expect(maskControlToken('')).toBe('未启用令牌')
    expect(maskControlToken('short')).toBe('•••••')
    expect(maskControlToken('fwin_secret_token_123456')).toBe('fwin_sec…3456')
  })

  it('规范化宿主返回的控制服务视图', () => {
    const view = normalizeCliControlStatus({
      enabled: true,
      listening: true,
      port: 47821,
      activePort: 47821,
      defaultPort: 47821,
      portSource: 'hostConfig',
      pinnedByLaunchConfig: false,
      authRequired: true,
      tokenPreview: 'fwin_sec…3456',
    })
    expect(view.enabled).toBe(true)
    expect(view.listening).toBe(true)
    expect(view.authRequired).toBe(true)
    expect(view.tokenPreview).toBe('fwin_sec…3456')
  })
})
