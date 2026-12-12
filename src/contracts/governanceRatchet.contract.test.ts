import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { ESLint, type Linter } from 'eslint'
import { describe, expect, it } from 'vitest'
import manifest from './governanceRatchet.json'
import {
  formatTauriImportSites,
  isControlledTauriFile,
  resolveHistoryFiles,
  scanSourceUsage,
  type GovernanceRatchetManifest,
} from './governanceRatchetScan'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')
const ratchet = manifest as GovernanceRatchetManifest
const historyFiles = resolveHistoryFiles(ratchet)
const sourceUsage = scanSourceUsage(repoRoot, ratchet)
const usageByFile = new Map(sourceUsage.map(entry => [entry.file, entry]))
const eslint = new ESLint({ cwd: repoRoot })

function governanceMessages(messages: Linter.LintMessage[]): Linter.LintMessage[] {
  return messages.filter(
    message => message.ruleId === 'no-restricted-syntax' || message.ruleId === 'no-restricted-imports',
  )
}

async function lintProbe(file: string, sourceText: string): Promise<Linter.LintMessage[]> {
  const results = await eslint.lintText(sourceText, { filePath: path.join(repoRoot, file) })
  return governanceMessages(results[0]?.messages ?? [])
}

function expectGuidance(messages: Linter.LintMessage[], ...snippets: string[]): void {
  const text = messages.map(message => message.message).join('\n')
  for (const snippet of snippets) expect(text).toContain(snippet)
}

const registeredGroups = [
  ratchet.useEffectOnlyFiles,
  ratchet.timerOnlyFiles,
  ratchet.useEffectAndTimerFiles,
]

describe('治理棘轮清单', () => {
  it('扫描器能读到现役生产源码（防止路径失效后静默通过）', () => {
    expect(sourceUsage.length).toBeGreaterThan(0)
  })

  it('三类调用清单互不重叠，其余清单各自无重复', () => {
    for (const group of registeredGroups) expect(new Set(group).size).toBe(group.length)
    const hookFiles = registeredGroups.flat()
    expect(new Set(hookFiles).size).toBe(hookFiles.length)
    expect(new Set(ratchet.tauriImportFiles).size).toBe(ratchet.tauriImportFiles.length)
    expect(new Set(ratchet.complexityExemptFiles).size).toBe(ratchet.complexityExemptFiles.length)
  })

  it('登记文件真实存在且确有对应调用，不存在幽灵登记', () => {
    for (const file of ratchet.useEffectOnlyFiles) {
      expect(usageByFile.get(file)?.useEffectCalls ?? 0).toBeGreaterThan(0)
    }
    for (const file of ratchet.timerOnlyFiles) {
      expect(usageByFile.get(file)?.timerCalls ?? 0).toBeGreaterThan(0)
    }
    for (const file of ratchet.useEffectAndTimerFiles) {
      const usage = usageByFile.get(file)
      expect(usage?.useEffectCalls ?? 0).toBeGreaterThan(0)
      expect(usage?.timerCalls ?? 0).toBeGreaterThan(0)
    }
    for (const file of ratchet.tauriImportFiles) {
      expect(usageByFile.get(file)?.tauriImports.length ?? 0).toBeGreaterThan(0)
    }
  })

  it('全仓非测试源码的现存调用都已登记在清单内', () => {
    for (const entry of sourceUsage) {
      if (entry.useEffectCalls > 0) expect(historyFiles.useEffect).toContain(entry.file)
      if (entry.timerCalls > 0) expect(historyFiles.timer).toContain(entry.file)
      if (entry.tauriImports.length > 0) {
        expect(isControlledTauriFile(entry.file, ratchet)).toBe(true)
      }
    }
  })

  it('全仓调用总次数不超过基线，只允许减少', () => {
    const totals = sourceUsage.reduce(
      (accumulator, entry) => ({
        useEffect: accumulator.useEffect + entry.useEffectCalls,
        timer: accumulator.timer + entry.timerCalls,
      }),
      { useEffect: 0, timer: 0 },
    )
    expect(totals.useEffect).toBeLessThanOrEqual(ratchet.baselineCalls.useEffect)
    expect(totals.timer).toBeLessThanOrEqual(ratchet.baselineCalls.timer)
  })

  it('越权 Tauri 导入零容忍，受控层之外全部登记', () => {
    const violations = sourceUsage
      .flatMap(entry => entry.tauriImports)
      .filter(site => !isControlledTauriFile(site.file, ratchet))
    expect(
      violations.length,
      `受控宿主层之外出现 @tauri-apps/* 导入：\n${formatTauriImportSites(violations)}`,
    ).toBe(0)
  })
})

describe('ESLint 红灯负向反证', () => {
  it('新文件导入并调用 useEffect 会被拦截且给出根因指引', async () => {
    const messages = await lintProbe(
      'src/contracts/governanceProbe.ts',
      "import { useEffect } from 'react'\nexport function probe() { useEffect(() => { void 0 }, []) }\n",
    )
    expect(messages).toHaveLength(2)
    expect(messages.every(message => message.severity === 2)).toBe(true)
    expectGuidance(messages, 'useEffect', '渲染期派生计算', 'useSyncExternalStore')
  })

  it('新文件调用 React.useEffect 会被拦截', async () => {
    const messages = await lintProbe(
      'src/contracts/governanceProbe.ts',
      "import * as React from 'react'\nexport function probe() { React.useEffect(() => { void 0 }, []) }\n",
    )
    expect(messages).toHaveLength(1)
    expect(messages[0]?.ruleId).toBe('no-restricted-syntax')
    expectGuidance(messages, 'React.useEffect', 'key 重置组件状态', '受控底层封装')
  })

  it('新文件裸调与成员调用原生定时器会被拦截', async () => {
    const messages = await lintProbe(
      'src/contracts/governanceProbe.ts',
      [
        'export function probe() {',
        '  setTimeout(() => { void 0 }, 1)',
        '  window.setInterval(() => { void 0 }, 1)',
        '  requestAnimationFrame(() => { void 0 })',
        '  window.requestIdleCallback(() => { void 0 })',
        '}',
        '',
      ].join('\n'),
    )
    expect(messages).toHaveLength(4)
    expect(messages.every(message => message.severity === 2)).toBe(true)
    expectGuidance(
      messages,
      'setTimeout',
      'setInterval',
      'requestAnimationFrame',
      'requestIdleCallback',
      '事件驱动',
      '受控底层调度封装',
    )
  })

  it('新文件导入 @tauri-apps/api/core 会被拦截', async () => {
    const messages = await lintProbe(
      'src/contracts/governanceProbe.ts',
      "import { invoke } from '@tauri-apps/api/core'\nexport function probe() { void invoke('app_ready') }\n",
    )
    expect(messages).toHaveLength(1)
    expect(messages[0]?.ruleId).toBe('no-restricted-imports')
    expectGuidance(messages, '受控宿主适配隔离', 'src/host/')
  })

  it('已登记 useEffect 的文件仍拦截原生定时器', async () => {
    const messages = await lintProbe(
      'src/components/SettingsView.tsx',
      'export function probe() { setTimeout(() => { void 0 }, 1) }\n',
    )
    expect(messages).toHaveLength(1)
    expect(messages[0]?.ruleId).toBe('no-restricted-syntax')
    expectGuidance(messages, 'setTimeout', '事件驱动')
  })

  it('已登记定时器的文件仍拦截 useEffect', async () => {
    const messages = await lintProbe(
      'src/appStore/catalogClient.ts',
      "import * as React from 'react'\nexport function probe() { React.useEffect(() => { void 0 }, []) }\n",
    )
    expect(messages).toHaveLength(1)
    expect(messages[0]?.ruleId).toBe('no-restricted-syntax')
    expectGuidance(messages, 'React.useEffect', '渲染期派生计算')
  })

  it('受控宿主层允许 Tauri 导入但仍拦截 useEffect 与定时器', async () => {
    const tauriMessages = await lintProbe(
      'src/host/governanceProbe.ts',
      "import { invoke } from '@tauri-apps/api/core'\nexport function probe() { void invoke('app_ready') }\n",
    )
    expect(tauriMessages).toHaveLength(0)

    const hostMessages = await lintProbe(
      'src/host/governanceProbe.ts',
      [
        "import * as React from 'react'",
        'export function probe() {',
        '  React.useEffect(() => { void 0 }, [])',
        '  window.setTimeout(() => { void 0 }, 1)',
        '}',
        '',
      ].join('\n'),
    )
    expect(hostMessages).toHaveLength(2)
  })

  it('清单内对应类别的历史用法不被误报', async () => {
    const appMessages = await lintProbe(
      'src/App.tsx',
      "import * as React from 'react'\nexport function probe() { React.useEffect(() => { void 0 }, []); setTimeout(() => { void 0 }, 1) }\n",
    )
    expect(appMessages).toHaveLength(0)

    const settingsMessages = await lintProbe(
      'src/components/SettingsView.tsx',
      "import * as React from 'react'\nexport function probe() { React.useEffect(() => { void 0 }, []) }\n",
    )
    expect(settingsMessages).toHaveLength(0)

    const catalogMessages = await lintProbe(
      'src/appStore/catalogClient.ts',
      'export function probe() { setTimeout(() => { void 0 }, 1) }\n',
    )
    expect(catalogMessages).toHaveLength(0)
  })
})
