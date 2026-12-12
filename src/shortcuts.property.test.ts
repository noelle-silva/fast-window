import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import { buildShortcutFromEvent } from './shortcuts'
import { blockShortcutActivationLeak, isShortcutActivationLeak } from './shortcutActivationGuard'

const MODIFIER_CODES = [
  'ShiftLeft',
  'ShiftRight',
  'ControlLeft',
  'ControlRight',
  'AltLeft',
  'AltRight',
  'MetaLeft',
  'MetaRight',
] as const

const KEY = fc.oneof(
  fc.string(),
  fc.constantFrom(' ', 'Spacebar', 'Enter', 'Escape', 'a', '__proto__', '🚀'),
)
const CODE = fc.oneof(
  fc.string(),
  fc.constantFrom('Space', 'Enter', 'NumpadEnter', 'KeyA', 'Escape', '', 'Unidentified', ...MODIFIER_CODES),
)
const EVENT = fc.record({
  key: KEY,
  code: CODE,
  ctrlKey: fc.boolean(),
  altKey: fc.boolean(),
  shiftKey: fc.boolean(),
  metaKey: fc.boolean(),
  isComposing: fc.boolean(),
})
// 按 `+` 分段核对修饰键时，code 自身不能含 `+`，否则无法切出「末段 code」。
const EVENT_WITHOUT_PLUS = EVENT.filter(shape => !(shape.code || '').includes('+'))

type EventShape = {
  key?: string
  code?: string
  ctrlKey?: boolean
  altKey?: boolean
  shiftKey?: boolean
  metaKey?: boolean
  isComposing?: boolean
}

type EventCalls = {
  preventDefault: number
  stopPropagation: number
  stopImmediatePropagation: number
}

function makeEvent(shape: EventShape): { event: KeyboardEvent; calls: EventCalls } {
  const calls: EventCalls = { preventDefault: 0, stopPropagation: 0, stopImmediatePropagation: 0 }
  const event = {
    ...shape,
    preventDefault: () => {
      calls.preventDefault += 1
    },
    stopPropagation: () => {
      calls.stopPropagation += 1
    },
    nativeEvent: {
      stopImmediatePropagation: () => {
        calls.stopImmediatePropagation += 1
      },
    },
  }
  return { event: event as unknown as KeyboardEvent, calls }
}

function expectedShortcut(shape: EventShape): string | null {
  const code = typeof shape.code === 'string' ? shape.code : ''
  if (!code || code === 'Unidentified' || (MODIFIER_CODES as readonly string[]).includes(code)) return null
  const parts: string[] = []
  if (shape.ctrlKey) parts.push('control')
  if (shape.altKey) parts.push('alt')
  if (shape.shiftKey) parts.push('shift')
  if (shape.metaKey) parts.push('super')
  parts.push(code)
  return parts.join('+')
}

function isActivationKey(shape: EventShape): boolean {
  return (
    shape.key === ' ' ||
    shape.key === 'Spacebar' ||
    shape.code === 'Space' ||
    shape.key === 'Enter' ||
    shape.code === 'Enter' ||
    shape.code === 'NumpadEnter'
  )
}

function expectedLeak(shape: EventShape): boolean {
  if (shape.isComposing) return false
  if (!isActivationKey(shape)) return false
  return shape.ctrlKey === true || shape.altKey === true || shape.metaKey === true
}

describe('快捷键构建属性', () => {
  it('修饰键顺序固定为 control/alt/shift/super，末段永远是原始 code', () => {
    fc.assert(
      fc.property(EVENT, shape => {
        const { event } = makeEvent(shape)
        expect(buildShortcutFromEvent(event)).toBe(expectedShortcut(shape))
      }),
    )
  })

  it('纯修饰键、空 code 与 Unidentified 永不构成快捷键', () => {
    fc.assert(
      fc.property(EVENT, fc.boolean(), fc.boolean(), fc.boolean(), fc.boolean(), (shape, ctrl, alt, shift, meta) => {
        for (const code of ['', 'Unidentified', ...MODIFIER_CODES]) {
          const { event } = makeEvent({ ...shape, code, ctrlKey: ctrl, altKey: alt, shiftKey: shift, metaKey: meta })
          expect(buildShortcutFromEvent(event)).toBeNull()
        }
      }),
    )
  })

  it('任意事件不崩溃且输出只含已按下的修饰键', () => {
    fc.assert(
      fc.property(EVENT_WITHOUT_PLUS, shape => {
        const shortcut = buildShortcutFromEvent(makeEvent(shape).event)
        if (shortcut === null) return
        const tokens = shortcut.split('+')
        const expectedModifiers: string[] = []
        if (shape.ctrlKey) expectedModifiers.push('control')
        if (shape.altKey) expectedModifiers.push('alt')
        if (shape.shiftKey) expectedModifiers.push('shift')
        if (shape.metaKey) expectedModifiers.push('super')
        expect(tokens.slice(0, -1)).toEqual(expectedModifiers)
        expect(tokens[tokens.length - 1]).toBe(shape.code)
      }),
    )
  })
})

describe('快捷键激活守卫属性', () => {
  it('泄漏判定精确等价于「非输入法组合 + 空格/回车 + 控制/Alt/Meta」', () => {
    fc.assert(
      fc.property(EVENT, shape => {
        const { event } = makeEvent(shape)
        expect(isShortcutActivationLeak(event)).toBe(expectedLeak(shape))
      }),
    )
  })

  it('只在泄漏时拦截，且三处阻止只各调用一次', () => {
    fc.assert(
      fc.property(EVENT, shape => {
        const { event, calls } = makeEvent(shape)
        const blocked = blockShortcutActivationLeak(event)
        expect(blocked).toBe(expectedLeak(shape))
        const expectedCalls = blocked ? 1 : 0
        expect(calls.preventDefault).toBe(expectedCalls)
        expect(calls.stopPropagation).toBe(expectedCalls)
        expect(calls.stopImmediatePropagation).toBe(expectedCalls)
        // 守卫本身无状态：重复调用得到同一结论。
        expect(blockShortcutActivationLeak(event)).toBe(blocked)
      }),
    )
  })

  it('Shift 单独按下、输入法组合中与普通按键都不构成泄漏', () => {
    for (const shape of [
      { key: ' ', code: 'Space', shiftKey: true },
      { key: 'Enter', code: 'Enter', shiftKey: true },
      { key: ' ', code: 'Space', ctrlKey: true, isComposing: true },
      { key: 'Enter', code: 'Enter', altKey: true, isComposing: true },
      { key: 'a', code: 'KeyA', ctrlKey: true },
      { key: 'Escape', code: 'Escape', metaKey: true },
      { key: '__proto__', code: '🚀', ctrlKey: true },
    ] satisfies EventShape[]) {
      const { event, calls } = makeEvent(shape)
      expect(isShortcutActivationLeak(event)).toBe(false)
      expect(blockShortcutActivationLeak(event)).toBe(false)
      expect(calls.preventDefault).toBe(0)
    }
  })

  it('没有 nativeEvent 的宿主事件同样能被安全拦截', () => {
    let prevented = 0
    const event = {
      key: ' ',
      code: 'Space',
      ctrlKey: true,
      preventDefault: () => {
        prevented += 1
      },
      stopPropagation: () => {},
    } as unknown as KeyboardEvent
    expect(blockShortcutActivationLeak(event)).toBe(true)
    expect(prevented).toBe(1)
  })
})
