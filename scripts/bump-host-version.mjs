import process from 'node:process'
import { scriptArgs } from './lib/host-support.mjs'
import {
  applyHostVersionPlan,
  consumeHostVersionArg,
  defaultHostVersionDeclaration,
  hostVersionUsageLines,
  resolveHostVersionPlan,
} from './lib/host-versioning.mjs'

function usage() {
  console.log([
    'Usage:',
    '  node scripts/bump-host-version.mjs --bump patch [--dry-run]',
    '  node scripts/bump-host-version.mjs --bump minor [--dry-run]',
    '  node scripts/bump-host-version.mjs --bump major [--dry-run]',
    '  node scripts/bump-host-version.mjs --version 1.6.12 [--dry-run]',
    '  node scripts/bump-host-version.mjs --check',
    '',
    ...hostVersionUsageLines({ allowKeep: false }),
    '',
    '  --check  只校验 package.json、src-tauri/Cargo.toml、tauri.conf.json、Cargo.lock 版本一致，不写文件',
  ].join('\n'))
}

function parseArgs(argv) {
  const out = { dryRun: false, check: false, versionDeclaration: defaultHostVersionDeclaration() }
  const args = scriptArgs(argv)
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]
    if (arg === '-h' || arg === '--help') {
      usage()
      process.exit(0)
    }
    if (arg === '--dry-run' || arg === '--dry') out.dryRun = true
    else if (arg === '--check') out.check = true
    else {
      const nextIndex = consumeHostVersionArg(out.versionDeclaration, args, i)
      if (nextIndex >= 0) i = nextIndex
      else throw new Error(`未知参数: ${arg}`)
    }
  }
  if (out.check && (out.versionDeclaration.kind || out.dryRun)) {
    throw new Error('--check 只做一致性校验，不能与 --dry-run、--bump 或 --version 同时使用')
  }
  return out
}

async function main() {
  const opts = parseArgs(process.argv)
  if (opts.check) {
    // --keep-version 计划会加载并交叉校验全部版本文件；这里只读取，不写文件。
    const plan = await resolveHostVersionPlan({ kind: 'keep' }, { allowKeep: true, commandName: 'host:version-check' })
    console.log(JSON.stringify({
      action: 'host-version-check',
      version: plan.currentVersion,
      packageName: plan.packageName,
    }, null, 2))
    return
  }
  const plan = await resolveHostVersionPlan(opts.versionDeclaration, { allowKeep: false, commandName: 'host:bump' })
  const result = await applyHostVersionPlan(plan, { dryRun: opts.dryRun })
  console.log(JSON.stringify({ action: 'host-version', ...result }, null, 2))
}

await main().catch(error => {
  console.error(String(error?.message || error))
  process.exitCode = 1
})
