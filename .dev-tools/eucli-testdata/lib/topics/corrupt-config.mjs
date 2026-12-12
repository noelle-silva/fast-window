/**
 * corrupt-config：单独冻结的损坏宿主配置样本。
 *
 * 每个样本独占一个子目录，绝不混入基底或真实运行目录：
 * - broken-json：无法解析的 app.json；
 * - invalid-registry-types：登记记录数组里混入非对象与错误字段类型；
 * - out-of-range-window-bounds：窗口坐标与尺寸全部越界的登记记录。
 */
import { jsonText } from '../tree.mjs'

const BROKEN_APP_JSON = '{ "wakeShortcut": "Control+Alt+Space", "mainWindowFocusMode": '

const INVALID_REGISTRY_TYPES = [
  { id: 42, path: ['not', 'a', 'path'], name: null },
  'not-an-object',
  { id: 'corrupt-types', path: 123, name: 456, commands: 'not-an-array' },
]

const OUT_OF_RANGE_WINDOW_BOUNDS = [
  {
    id: 'corrupt-bounds',
    path: 'Z:\\definitely-missing\\corrupt-bounds.exe',
    name: '越界窗口样本',
    icon: '⚠️',
    displayMode: 'default',
    autoStart: false,
    windowX: -99999,
    windowY: 120000,
    windowWidth: 1,
    windowHeight: 0,
    commands: [],
  },
]

export function apply() {
  return {
    files: new Map([
      ['corrupt-config/broken-json/app.json', `${BROKEN_APP_JSON}`],
      ['corrupt-config/invalid-registry-types/registeredApps.json', jsonText(INVALID_REGISTRY_TYPES)],
      ['corrupt-config/out-of-range-window-bounds/registeredApps.json', jsonText(OUT_OF_RANGE_WINDOW_BOUNDS)],
    ]),
  }
}
