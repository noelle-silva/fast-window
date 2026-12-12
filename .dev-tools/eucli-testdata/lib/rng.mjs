/**
 * 固定种子伪随机数：mulberry32。
 *
 * 只承诺「同一种子同批次字节级确定」，不承诺密码学质量；
 * 批次号参与种子派生，保证 --append 的每个批次内容不同且可复现。
 */
export function deriveSeed(seed, batch) {
  const mixed = (Number(seed) >>> 0) ^ Math.imul(Number(batch) >>> 0, 0x9e3779b1)
  return mixed >>> 0
}

export function createRandom(seed) {
  let state = Number(seed) >>> 0
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0
    let t = state
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return {
    nextFloat: next,
    nextInt(maxExclusive) {
      if (!Number.isInteger(maxExclusive) || maxExclusive <= 0) {
        throw new Error(`nextInt 需要正整数上界：${maxExclusive}`)
      }
      return Math.floor(next() * maxExclusive)
    },
    pick(items) {
      if (!Array.isArray(items) || items.length === 0) {
        throw new Error('pick 需要非空数组')
      }
      return items[Math.floor(next() * items.length)]
    },
  }
}
