import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')

const FORBIDDEN_LEGACY_SYMBOLS = [
  'FW_HOST_CAPABILITY_URL',
  'FW_HOST_CAPABILITY_TOKEN',
  '/capability/invoke',
  '/capability/query-options',
  '/v1/capabilities/',
  'describeCapabilities',
  'invokeCapability',
  'queryCapabilityOptions',
  'app_capability_env_vars',
  'fw-host-capability-server-ready',
  'CAPABILITY_TIMEOUT',
]

const FORBIDDEN_LEGACY_PATHS = [
  'src-tauri/src/capability_server.rs',
  'src-tauri/src/capability_server',
  'src-tauri/src/app_capabilities.rs',
  'src-tauri/src/cli_control/handlers/capabilities.rs',
]

function walkFiles(dir, extensions, { excludeDirs = [] } = {}) {
  const results = []
  if (!fs.existsSync(dir)) return results
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name)
    const rel = path.relative(REPO_ROOT, full).replaceAll('\\', '/')
    if (entry.isDirectory()) {
      if (excludeDirs.some(excluded => rel === excluded || rel.startsWith(`${excluded}/`))) {
        continue
      }
      results.push(...walkFiles(full, extensions, { excludeDirs }))
      continue
    }
    if (extensions.some(ext => entry.name.endsWith(ext))) {
      results.push({ full, rel })
    }
  }
  return results
}

function activeHostSourceFiles() {
  return [
    ...walkFiles(path.join(REPO_ROOT, 'src-tauri', 'src'), ['.rs']),
    ...walkFiles(path.join(REPO_ROOT, 'fastwindow-cli', 'src'), ['.rs']),
    ...walkFiles(path.join(REPO_ROOT, 'src'), ['.ts', '.tsx'], {
      excludeDirs: ['src/plugins'],
    }),
  ]
}

test('旧能力代理模块已彻底退役，无残留目录或源文件', () => {
  const leftovers = FORBIDDEN_LEGACY_PATHS.filter(rel =>
    fs.existsSync(path.join(REPO_ROOT, rel)),
  )
  assert.deepEqual(leftovers, [], `存在未退役的旧能力代理路径: ${leftovers.join(', ')}`)
})

test('现役宿主源码、前端与 fwin 不含旧能力协议路由、旧环境变量与运行时枚举符号', () => {
  const violations = []
  for (const file of activeHostSourceFiles()) {
    const isTestFile = file.rel.endsWith('.test.ts')
      || file.rel.endsWith('.test.tsx')
      || file.rel.endsWith('/tests.rs')
      || file.rel.includes('/tests/')
    // 测试文件允许显式构造旧路由/旧变量作为负向反证样例，现役生产代码严禁出现
    if (isTestFile) continue

    const content = fs.readFileSync(file.full, 'utf8')
    const prodSection = file.rel.endsWith('.rs')
      ? content.split(/#\[cfg\([^\]]*\btest\b[^\]]*\)\]/)[0]
      : content
    for (const symbol of FORBIDDEN_LEGACY_SYMBOLS) {
      if (symbol === 'FW_HOST_CAPABILITY_URL' || symbol === 'FW_HOST_CAPABILITY_TOKEN') {
        // 允许在单一环境清洗常量处定义旧变量名以从子进程环境中强制剥离
        if (file.rel === 'src-tauri/src/service_platform/mod.rs') continue
      }
      if (prodSection.includes(symbol)) {
        violations.push(`${file.rel}: 包含已退役符号 "${symbol}"`)
      }
    }
  }
  assert.deepEqual(violations, [], violations.join('\n'))
})

test('宿主启动路径不含 Quick Bar 应用 ID 特判', () => {
  const launchFiles = [
    'src/apps/appLauncher.ts',
    'src-tauri/src/app_autostart.rs',
    'src-tauri/src/app_lifecycle/manager.rs',
    'src-tauri/src/host_actions/mod.rs',
  ]
  const violations = []
  for (const rel of launchFiles) {
    const full = path.join(REPO_ROOT, rel)
    if (!fs.existsSync(full)) continue
    const content = fs.readFileSync(full, 'utf8')
    const prodSection = rel.endsWith('.rs') ? content.split('#[cfg(test)]')[0] : content
    if (/quick-bar|QUICK_BAR/i.test(prodSection)) {
      violations.push(`${rel}: 存在 Quick Bar 特判`)
    }
  }
  assert.deepEqual(violations, [], violations.join('\n'))
})

test('宿主对外文档严禁引用内部管理区或私有知识库', () => {
  const docFiles = [
    { full: path.join(REPO_ROOT, 'README.md'), rel: 'README.md' },
    ...walkFiles(path.join(REPO_ROOT, 'docs'), ['.md']),
  ]
  const violations = []
  for (const file of docFiles) {
    const content = fs.readFileSync(file.full, 'utf8')
    if (/(?:\.\.\/)?management\/|开发规范仓库|note_id=|hyp\s+-r/i.test(content)) {
      violations.push(`${file.rel}: 存在越界引用（management 或私有知识库）`)
    }
  }
  assert.deepEqual(violations, [], violations.join('\n'))
})

test('前端所有受管应用启动入口均统一反馈失败提示，不得对桌面应用静默吞错', () => {
  const uiLaunchFiles = [
    'src/App.tsx',
    'src/apps/AppBackgroundPanel.tsx',
    'src/apps/AppActivationView.tsx',
  ]
  const violations = []
  for (const rel of uiLaunchFiles) {
    const content = fs.readFileSync(path.join(REPO_ROOT, rel), 'utf8')
    if (/catch\s*\([^)]*\)\s*\{[\s\S]{0,220}appKind\s*===\s*['"]service-app['"]/m.test(content)) {
      violations.push(`${rel}: 启动失败提示仍按 service-app 过滤，导致桌面应用静默吞错`)
    }
    if (/\blaunchApp\s*\(/.test(content)) {
      violations.push(`${rel}: 直接调用裸 launchApp 而未通过统一的失败反馈入口 launchAppWithFeedback`)
    }
  }
  assert.deepEqual(violations, [], violations.join('\n'))
})
