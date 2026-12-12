import fs from 'node:fs'
import path from 'node:path'
import ts from 'typescript'

// 治理棘轮的单一事实源读取与 AST 扫描实现。
//
// 1. 清单既声明存量文件分组，也声明历史排除范围与控制层白名单；
//    eslint.config.mjs 与契约测试共用同一份清单，禁止两处各维护一套名单。
// 2. 扫描基于 TypeScript AST，只统计真实调用与导入，注释和字符串不会误命中。
// 3. 历史遗留目录/文件（旧插件体系）不进入扫描，新文件严格为 0。

export type GovernanceRatchetManifest = {
  baselineCalls: {
    useEffect: number
    timer: number
  }
  legacyExcludedDirectories: string[]
  legacyExcludedFiles: string[]
  controlledTauriDirectories: string[]
  controlledTauriFiles: string[]
  complexityExemptFiles: string[]
  useEffectOnlyFiles: string[]
  timerOnlyFiles: string[]
  useEffectAndTimerFiles: string[]
  tauriImportFiles: string[]
}

export type TauriImportSite = {
  file: string
  line: number
  column: number
  specifier: string
  snippet: string
}

export type SourceUsage = {
  file: string
  useEffectCalls: number
  timerCalls: number
  tauriImports: TauriImportSite[]
}

const TIMER_CALL_NAMES = new Set([
  'setTimeout',
  'setInterval',
  'requestAnimationFrame',
  'requestIdleCallback',
])

const TEST_FILE_SUFFIXES = ['.test.ts', '.test.tsx', '.spec.ts', '.spec.tsx']
const TEST_DIR_NAMES = new Set(['__tests__', '__mocks__'])
const TAURI_SPECIFIER_PATTERN = /^@tauri-apps(\/|$)/u

export function toPosixPath(filePath: string): string {
  return filePath.split(path.sep).join('/')
}

export function isNonTestSource(relativePath: string): boolean {
  const posixPath = toPosixPath(relativePath)
  if (TEST_FILE_SUFFIXES.some(suffix => posixPath.endsWith(suffix))) return false
  return !posixPath.split('/').some(segment => TEST_DIR_NAMES.has(segment))
}

export function isLegacyExcluded(relativePath: string, manifest: GovernanceRatchetManifest): boolean {
  const posixPath = toPosixPath(relativePath)
  if (manifest.legacyExcludedFiles.includes(posixPath)) return true
  return manifest.legacyExcludedDirectories.some(directory => posixPath.startsWith(`${toPosixPath(directory)}/`))
}

export function isControlledTauriFile(
  relativePath: string,
  manifest: GovernanceRatchetManifest,
): boolean {
  const posixPath = toPosixPath(relativePath)
  if (manifest.controlledTauriFiles.includes(posixPath)) return true
  if (manifest.tauriImportFiles.includes(posixPath)) return true
  return manifest.controlledTauriDirectories.some(directory =>
    posixPath.startsWith(`${toPosixPath(directory)}/`),
  )
}

export function resolveHistoryFiles(manifest: GovernanceRatchetManifest): {
  useEffect: string[]
  timer: string[]
} {
  return {
    useEffect: [...manifest.useEffectOnlyFiles, ...manifest.useEffectAndTimerFiles].sort(),
    timer: [...manifest.timerOnlyFiles, ...manifest.useEffectAndTimerFiles].sort(),
  }
}

function collectSourceFiles(directory: string, output: string[]): void {
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const entryPath = path.join(directory, entry.name)
    if (entry.isDirectory()) {
      collectSourceFiles(entryPath, output)
      continue
    }
    if (!entry.name.endsWith('.ts') && !entry.name.endsWith('.tsx')) continue
    output.push(entryPath)
  }
}

function scriptKind(filePath: string): ts.ScriptKind {
  return filePath.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS
}

function callName(callee: ts.Expression): string {
  if (ts.isIdentifier(callee)) return callee.text
  if (ts.isPropertyAccessExpression(callee)) return callee.name.text
  return ''
}

function literalSpecifier(node: ts.Expression | undefined): string {
  return node && ts.isStringLiteralLike(node) ? node.text : ''
}

function tauriSpecifierOf(node: ts.Node): string {
  if (ts.isImportDeclaration(node) && ts.isStringLiteralLike(node.moduleSpecifier)) {
    return node.moduleSpecifier.text
  }
  if (ts.isExportDeclaration(node) && node.moduleSpecifier && ts.isStringLiteralLike(node.moduleSpecifier)) {
    return node.moduleSpecifier.text
  }
  if (
    ts.isCallExpression(node)
    && node.expression.kind === ts.SyntaxKind.ImportKeyword
    && node.arguments.length > 0
  ) {
    return literalSpecifier(node.arguments[0])
  }
  return ''
}

function importSite(
  node: ts.Node,
  sourceFile: ts.SourceFile,
  file: string,
  specifier: string,
): TauriImportSite {
  const start = node.getStart(sourceFile)
  const { line, character } = sourceFile.getLineAndCharacterOfPosition(start)
  const text = sourceFile.text.split(/\r?\n/)[line] ?? ''
  return {
    file,
    line: line + 1,
    column: character + 1,
    specifier,
    snippet: text.trim(),
  }
}

function readUsageFromFile(filePath: string, relativePath: string): SourceUsage {
  const sourceText = fs.readFileSync(filePath, 'utf8')
  const sourceFile = ts.createSourceFile(
    filePath,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
    scriptKind(filePath),
  )
  const usage: SourceUsage = { file: relativePath, useEffectCalls: 0, timerCalls: 0, tauriImports: [] }

  const visit = (node: ts.Node): void => {
    if (ts.isCallExpression(node)) {
      const name = callName(node.expression)
      if (name === 'useEffect') usage.useEffectCalls += 1
      if (TIMER_CALL_NAMES.has(name)) usage.timerCalls += 1
    }
    const specifier = tauriSpecifierOf(node)
    if (TAURI_SPECIFIER_PATTERN.test(specifier)) {
      usage.tauriImports.push(importSite(node, sourceFile, relativePath, specifier))
    }
    ts.forEachChild(node, visit)
  }

  visit(sourceFile)
  return usage
}

export function scanSourceUsage(rootDir: string, manifest: GovernanceRatchetManifest): SourceUsage[] {
  const sourceDir = path.join(rootDir, 'src')
  const files: string[] = []
  collectSourceFiles(sourceDir, files)

  return files
    .map(filePath => ({
      filePath,
      relativePath: toPosixPath(path.relative(rootDir, filePath)),
    }))
    .filter(({ relativePath }) =>
      isNonTestSource(relativePath) && !isLegacyExcluded(relativePath, manifest),
    )
    .map(({ filePath, relativePath }) => readUsageFromFile(filePath, relativePath))
    .sort((left, right) => left.file.localeCompare(right.file))
}

export function formatTauriImportSites(sites: readonly TauriImportSite[]): string {
  return sites
    .map(site => `  ${site.file}:${site.line}:${site.column} 导入 ${site.specifier}`)
    .join('\n')
}
