/**
 * bulk-random：固定种子、批次隔离的合成应用批量生成。
 *
 * 种子与批次共同决定内容；批次号写进应用 id，
 * 因此 --append 只会新增下一批，绝不会覆盖或重复上一批。
 */
import { buildAppPackage, buildBulkApps } from '../app-packages.mjs'
import { createRandom, deriveSeed } from '../rng.mjs'

export function apply({ outputDir, seed, count, batch }) {
  const random = createRandom(deriveSeed(seed, batch))
  const specs = buildBulkApps({ count, batch, random })
  const files = new Map()
  const records = []
  for (const spec of specs) {
    const built = buildAppPackage(outputDir, spec)
    for (const [relative, content] of built.files) {
      files.set(relative, content)
    }
    records.push(built.record)
  }
  return { files, records, wantsRegistry: true }
}
