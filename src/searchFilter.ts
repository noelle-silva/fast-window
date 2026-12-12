import type { Plugin } from './constants'

/// 列表搜索的唯一谓词。
///
/// 空查询返回原列表（保持引用，避免无意义重渲染）；其余按名称与关键字做
/// 大小写不敏感的包含匹配。搜索栏与属性测试共用同一份实现，禁止各自维护规则。
export function filterListItems(items: Plugin[], query: string): Plugin[] {
  const needle = query.trim().toLowerCase()
  if (!needle) return items
  return items.filter(item => {
    const keyword = item.keyword?.toLowerCase() || ''
    return item.name.toLowerCase().includes(needle) || keyword.includes(needle)
  })
}
