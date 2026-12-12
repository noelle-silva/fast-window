/**
 * registered-apps：固化一组高质量 v5 应用包与登记记录。
 *
 * 覆盖 desktop-app / service-app 两种形态、中文与 Emoji 名称、宿主快捷命令；
 * 每条登记记录的 path 都指向本目录内真实存在的占位可执行文件。
 */
import { SHOWCASE_APPS, buildAppPackage } from '../app-packages.mjs'

export const appCount = SHOWCASE_APPS.length

export function apply({ outputDir }) {
  const files = new Map()
  const records = []
  for (const spec of SHOWCASE_APPS) {
    const built = buildAppPackage(outputDir, spec)
    for (const [relative, content] of built.files) {
      files.set(relative, content)
    }
    records.push(built.record)
  }
  return { files, records, wantsRegistry: true }
}
