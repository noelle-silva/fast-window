/**
 * 必备基底：宿主隔离实例可直接启动的最小合法骨架。
 *
 * 作用域只有三件事：宿主配置、空注册表、apps/ 目录。
 * 主题原子在此之上追加内容，禁止各自重复维护这份骨架。
 */

export const BASE_HOST_CONFIG = {
  wakeShortcut: 'Control+Alt+Space',
  mainWindowModeShortcut: 'Control+Alt+M',
  mainWindowFocusMode: 'autoHide',
  autoStart: false,
  mainWindowBounds: { x: 180, y: 120, width: 1080, height: 720 },
  browserWindowBounds: { x: 200, y: 140, width: 1180, height: 605 },
  webview: {
    video: {
      defaultRate: 1,
      maxRate: 16,
      presets: [
        { label: '1x', rate: 1 },
        { label: '1.5x', rate: 1.5 },
        { label: '2x', rate: 2 },
      ],
    },
  },
}

export function apply() {
  return {
    dirs: ['apps'],
    wantsRegistry: true,
  }
}
