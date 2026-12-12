/**
 * host-preferences：固化宿主现役偏好的合法取值。
 *
 * 只写宿主持久化层真正会读取的字段：
 * - app.json：焦点模式、快捷键、窗口几何、WebView 视频设置、Dev 控制台端口；
 * - storage/wallpaper.json：壁纸外观与视图参数，并附一张合法 PNG 占位图。
 */
import { jsonText } from '../tree.mjs'

/** 1x1 透明 PNG：合法图片，保证壁纸协议与前端 <img> 都能正常加载。 */
const WALLPAPER_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='

export const PREFERENCES_PATCH = {
  mainWindowFocusMode: 'normal',
  wakeShortcut: 'Control+Alt+Space',
  mainWindowModeShortcut: 'Control+Alt+M',
  autoStart: false,
  mainWindowBounds: { x: 240, y: 160, width: 1120, height: 720 },
  browserWindowBounds: { x: 260, y: 180, width: 1180, height: 605 },
  devConsolePort: 47821,
  webview: {
    video: {
      defaultRate: 1.25,
      maxRate: 4,
      presets: [
        { label: '1x', rate: 1 },
        { label: '1.5x', rate: 1.5 },
        { label: '2x', rate: 2 },
      ],
    },
  },
}

export const WALLPAPER_CONFIG = {
  enabled: true,
  opacity: 0.55,
  blur: 8,
  titlebarOpacity: 0.7,
  titlebarBlur: 10,
  items: [
    {
      id: 'showcase',
      path: 'wallpapers/showcase.png',
      view: { x: 50, y: 50, scale: 1 },
    },
  ],
  activeId: 'showcase',
  path: 'wallpapers/showcase.png',
}

export function apply() {
  return {
    configPatch: PREFERENCES_PATCH,
    files: new Map([
      ['data/__app/storage/wallpaper.json', jsonText(WALLPAPER_CONFIG)],
      ['data/wallpapers/showcase.png', Buffer.from(WALLPAPER_PNG_BASE64, 'base64')],
    ]),
  }
}
