import fc from 'fast-check'
import { describe, expect, it } from 'vitest'
import { cmpSemver, parseSemverStrict, type Semver } from './semver'

const safeInt = fc.integer({ min: 0, max: Number.MAX_SAFE_INTEGER })
const semverTuple = fc.tuple(safeInt, safeInt, safeInt)
const semverValue: fc.Arbitrary<Semver> = semverTuple.map(([major, minor, patch]) => ({ major, minor, patch }))
const semverText = semverTuple.map(([major, minor, patch]) => `${major}.${minor}.${patch}`)

// 高危语料：空串、残缺、非 ASCII 数字、超长文本、原型污染键与不安全整数。
const hostileText = fc.oneof(
  fc.string(),
  fc.constantFrom(
    '',
    ' ',
    '\n\t',
    '1',
    '1.2',
    '1.2.3.4',
    '01.2.3',
    '-1.2.3',
    '+1.2.3',
    '1.2.3-beta',
    '１.２.３',
    '١.٢.٣',
    '1.2.3\n',
    '__proto__',
    'constructor',
    '9007199254740992.0.0',
    '999999999999999999999999.0.0',
    '🚀.0.0',
    'x'.repeat(10_000),
  ),
  semverText,
)

function sign(value: number): number {
  return value < 0 ? -1 : value > 0 ? 1 : 0
}

describe('semver 属性', () => {
  it('合法三段文本可无损解析为安全整数', () => {
    fc.assert(
      fc.property(semverText, text => {
        const parsed = parseSemverStrict(text)
        expect(parsed).not.toBeNull()
        if (!parsed) return
        expect(Number.isSafeInteger(parsed.major)).toBe(true)
        expect(Number.isSafeInteger(parsed.minor)).toBe(true)
        expect(Number.isSafeInteger(parsed.patch)).toBe(true)
        expect(`${parsed.major}.${parsed.minor}.${parsed.patch}`).toBe(text)
      }),
    )
  })

  it('解析幂等：重复解析与首尾空白不改变结果', () => {
    fc.assert(
      fc.property(fc.oneof(semverText, hostileText), text => {
        const first = parseSemverStrict(text)
        expect(parseSemverStrict(text)).toEqual(first)
        expect(parseSemverStrict(`  ${text}\t`)).toEqual(first)
        if (first) {
          const canonical = `${first.major}.${first.minor}.${first.patch}`
          expect(parseSemverStrict(canonical)).toEqual(first)
          expect(parseSemverStrict(` ${canonical} `)).toEqual(first)
        }
      }),
    )
  })

  it('比较满足全序公理：自反、反对称、传递', () => {
    fc.assert(
      fc.property(semverValue, semverValue, semverValue, (a, b, c) => {
        expect(cmpSemver(a, a)).toBe(0)

        const forward = sign(cmpSemver(a, b))
        const backward = sign(cmpSemver(b, a))
        expect(forward + backward).toBe(0)
        expect([-1, 0, 1]).toContain(forward)

        if (cmpSemver(a, b) <= 0 && cmpSemver(b, c) <= 0) {
          expect(cmpSemver(a, c)).toBeLessThanOrEqual(0)
        }
        if (cmpSemver(a, b) === 0) {
          expect(cmpSemver(a, c)).toBe(cmpSemver(b, c))
        }
      }),
    )
  })

  it('高危文本不崩溃，接受值必然满足严格三段与安全整数上限', () => {
    fc.assert(
      fc.property(hostileText, raw => {
        const parsed = parseSemverStrict(raw)
        if (!parsed) return
        expect(raw.trim()).toMatch(/^\d+\.\d+\.\d+$/)
        expect(Number.isSafeInteger(parsed.major)).toBe(true)
        expect(Number.isSafeInteger(parsed.minor)).toBe(true)
        expect(Number.isSafeInteger(parsed.patch)).toBe(true)
        expect(parsed.major).toBeGreaterThanOrEqual(0)
        expect(parsed.minor).toBeGreaterThanOrEqual(0)
        expect(parsed.patch).toBeGreaterThanOrEqual(0)
      }),
    )
  })

  it('拒绝残缺、非 ASCII 数字与不安全整数', () => {
    for (const raw of [
      '',
      ' ',
      '1',
      '1.2',
      '1.2.3.4',
      '-1.2.3',
      '1.2.3-beta',
      '１.２.３',
      '١.٢.٣',
      '9007199254740992.0.0',
      '999999999999999999999999.0.0',
      '🚀.0.0',
    ]) {
      expect(parseSemverStrict(raw), raw).toBeNull()
    }
    expect(parseSemverStrict(' 2026.12.12 ')).toEqual({ major: 2026, minor: 12, patch: 12 })
  })
})
