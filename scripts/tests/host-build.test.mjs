import assert from 'node:assert/strict'
import path from 'node:path'
import test from 'node:test'
import {
  DEFAULT_HOST_OUT_DIR,
  HOST_CATALOG_ID,
  buildHostMsiPackage,
  defaultHostBuildOptions,
} from '../lib/host-build.mjs'
import { assertHostTauriBuildAllowed } from '../lib/host-tauri-build-policy.mjs'

test('defaultHostBuildOptions 只包含本地 MSI 构建选项，不含远端发布字段', () => {
  const opts = defaultHostBuildOptions()
  assert.deepEqual(Object.keys(opts).sort(), ['dryRun', 'noBuild', 'outDir', 'versionDeclaration'])
  assert.equal(opts.outDir, DEFAULT_HOST_OUT_DIR)
  assert.equal(opts.noBuild, false)
  assert.equal(opts.dryRun, false)
})

test('buildHostMsiPackage 预演模式返回本地 MSI 计划', async () => {
  const outDir = path.join(DEFAULT_HOST_OUT_DIR, 'probe')
  const plan = await buildHostMsiPackage({
    outDir,
    dryRun: true,
    versionDeclaration: { kind: 'keep' },
  })
  assert.equal(plan.dryRun, true)
  assert.equal(plan.action, 'host-build-msi')
  assert.equal(plan.wouldRunTauriBuild, true)
  assert.equal(plan.outDir, outDir)
  assert.equal(plan.msiName, `${HOST_CATALOG_ID}-${plan.versionPlan.targetVersion}-windows-x64.msi`)
})

test('未受管的 tauri build 拦截提示指向 host:build:msi 与云端工作流', () => {
  let caught = null
  try {
    assertHostTauriBuildAllowed(['build', '-b', 'msi'], {})
  } catch (error) {
    caught = error
  }
  assert.ok(caught instanceof Error)
  assert.match(caught.message, /pnpm run host:build:msi -- --keep-version/)
  assert.match(caught.message, /release-host\.yml/)
  assert.doesNotMatch(caught.message, /下载仓库/)
})
