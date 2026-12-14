// fast-window 的 ESLint v9 Flat Config。
//
// 三条中心治理规则在此硬化为门禁：
//   1. 受控宿主适配隔离：仅 src/host/**、src/main.tsx 与棘轮清单登记的文件
//      可以直接导入 @tauri-apps/*，其余代码必须走受控宿主网关；
//   2. 禁止新增 useEffect 与原生命令式定时器：存量调用按 src/contracts/governanceRatchet.json
//      的精确文件清单登记，清单外任何文件一写就报错；
//   3. 通用质量基线：@eslint/js 与 typescript-eslint 推荐集 + no-empty +
//      no-unused-vars + max-depth + complexity。
//
// 历史排除（旧插件体系）与存量清单都从同一份棘轮清单读取，禁止在两处维护名单。
// 清单只能缩小、基线只能下调；新增文件严格为 0。
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import js from '@eslint/js'
import tseslint from 'typescript-eslint'

const rootDir = path.dirname(fileURLToPath(import.meta.url))
const ratchet = JSON.parse(
  fs.readFileSync(path.join(rootDir, 'src/contracts/governanceRatchet.json'), 'utf8'),
)

const SOURCE_FILES = ['src/**/*.{ts,tsx}']
const TEST_FILES = ['src/**/*.test.{ts,tsx}', 'src/**/__tests__/**', 'src/**/__mocks__/**']

const legacyIgnores = [
  ...ratchet.legacyExcludedDirectories.map(directory => `${directory}/**`),
  ...ratchet.legacyExcludedFiles,
]

const USE_EFFECT_GUIDANCE =
  '合规替代方向：渲染期派生计算、key 重置组件状态、事件回调、useSyncExternalStore，或受控底层封装；禁止用命令式副作用编排掩盖状态来源。'
const TIMER_GUIDANCE =
  '合规替代方向：事件驱动、状态流转，或受控底层调度封装；禁止在业务代码裸调原生调度 API。'
const TAURI_GUIDANCE =
  '仅允许 src/host/**、src/main.tsx 与棘轮清单登记的文件直接导入 @tauri-apps/*；其余代码必须走受控宿主网关（src/host/），不得直连宿主能力。'

const useEffectSelectors = [
  {
    selector: 'ImportDeclaration[source.value="react"] > ImportSpecifier[imported.name="useEffect"]',
    message: `禁止在业务代码中导入 React useEffect。${USE_EFFECT_GUIDANCE}`,
  },
  {
    selector: 'CallExpression[callee.name="useEffect"]',
    message: `禁止在业务代码中调用 useEffect。${USE_EFFECT_GUIDANCE}`,
  },
  {
    selector: 'CallExpression[callee.property.name="useEffect"]',
    message: `禁止在业务代码中调用 React.useEffect。${USE_EFFECT_GUIDANCE}`,
  },
]

const TIMER_NAMES = ['setTimeout', 'setInterval', 'requestAnimationFrame', 'requestIdleCallback']

const timerSelectors = TIMER_NAMES.flatMap(name => [
  {
    selector: `CallExpression[callee.name="${name}"]`,
    message: `禁止在业务代码中直接调用 ${name}。${TIMER_GUIDANCE}`,
  },
  {
    selector: `CallExpression[callee.property.name="${name}"]`,
    message: `禁止在业务代码中直接调用成员形式的 ${name}。${TIMER_GUIDANCE}`,
  },
])

const tauriImportRestriction = [
  'error',
  {
    patterns: [
      {
        group: ['@tauri-apps/**'],
        message: `违反受控宿主适配隔离：${TAURI_GUIDANCE}`,
      },
    ],
  },
]

function restrictionsFor({ allowUseEffect, allowTimers, allowTauri }) {
  const selectors = [
    ...(allowUseEffect ? [] : useEffectSelectors),
    ...(allowTimers ? [] : timerSelectors),
  ]
  return {
    'no-restricted-syntax': selectors.length ? ['error', ...selectors] : 'off',
    'no-restricted-imports': allowTauri ? 'off' : tauriImportRestriction,
  }
}

const useEffectFiles = new Set([...ratchet.useEffectOnlyFiles, ...ratchet.useEffectAndTimerFiles])
const timerFiles = new Set([...ratchet.timerOnlyFiles, ...ratchet.useEffectAndTimerFiles])
const tauriFiles = new Set(ratchet.tauriImportFiles)
const registeredFiles = [...new Set([
  ...ratchet.useEffectOnlyFiles,
  ...ratchet.timerOnlyFiles,
  ...ratchet.useEffectAndTimerFiles,
  ...ratchet.tauriImportFiles,
])]

export default tseslint.config(
  {
    ignores: [
      'node_modules/**',
      'dist/**',
      'dist-ssr/**',
      'src-tauri/**',
      'fastwindow-cli/**',
      'plugins/**',
      '.dev-tools/**',
      '.tmp/**',
      ...legacyIgnores,
    ],
  },
  {
    files: SOURCE_FILES,
    ...js.configs.recommended,
  },
  ...tseslint.configs.recommended.map(config => ({ ...config, files: SOURCE_FILES })),
  {
    files: SOURCE_FILES,
    linterOptions: {
      // 存量代码中的 disable 注释针对的是本配置未启用的规则，
      // 不报告未使用的 disable 指令，避免与治理无关的噪声。
      reportUnusedDisableDirectives: 'off',
    },
    rules: {
      // 存量组件的历史写法大量使用 any；收敛 any 不属于本阶段治理范围，
      // 先关闭该风格规则，避免把真实缺陷淹没在类型噪声里。
      '@typescript-eslint/no-explicit-any': 'off',
      '@typescript-eslint/no-unused-vars': [
        'error',
        {
          argsIgnorePattern: '^_',
          varsIgnorePattern: '^_',
          caughtErrorsIgnorePattern: '^_',
        },
      ],
      'no-empty': 'error',
      'max-depth': ['error', 4],
      'complexity': ['error', 20],
    },
  },
  // 存量超复杂度文件：只豁免 complexity，其余治理规则与质量基线照常。
  // 清单从棘轮清单读取，只能缩小；新文件严禁加入。
  {
    files: ratchet.complexityExemptFiles,
    rules: {
      'complexity': 'off',
    },
  },
  // 未登记在棘轮清单中的现役文件：三条治理规则全部硬拦截。
  {
    files: SOURCE_FILES,
    ignores: [...TEST_FILES, ...registeredFiles],
    rules: restrictionsFor({ allowUseEffect: false, allowTimers: false, allowTauri: false }),
  },
  // 存量文件：只按清单登记的分类放行对应规则，其余治理规则继续硬拦截。
  ...registeredFiles.map(file => ({
    files: [file],
    rules: restrictionsFor({
      allowUseEffect: useEffectFiles.has(file),
      allowTimers: timerFiles.has(file),
      allowTauri: tauriFiles.has(file),
    }),
  })),
  // 受控宿主层：只豁免 @tauri-apps/* 导入，useEffect 与定时器仍按棘轮管理。
  {
    files: ['src/host/**/*.{ts,tsx}', ...ratchet.controlledTauriFiles],
    rules: {
      'no-restricted-imports': 'off',
    },
  },
)
