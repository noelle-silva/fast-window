export function generateSafeId(name: string, fallback = 'untitled'): string {
  // 先截断再收边：先收边后截断可能把连字符截在末尾，留下 `xxx-` 这类半成品 ID。
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .slice(0, 32)
    .replace(/^-|-$/g, '') || fallback
}
