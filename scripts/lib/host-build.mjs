import fs from 'node:fs/promises'
import path from 'node:path'
import { parseSemverStrict, rootDir, run, sha256FileHex } from './host-support.mjs'
import { managedHostTauriBuildEnv } from './host-tauri-build-policy.mjs'
import {
  applyHostVersionPlan,
  defaultHostVersionDeclaration,
  publicHostVersionPlan,
  resolveHostVersionPlan,
} from './host-versioning.mjs'

export const DEFAULT_HOST_OUT_DIR = path.join(rootDir, '.tmp', 'dist-host')
export const HOST_CATALOG_ID = 'fast-window'

export function defaultHostBuildOptions() {
  return {
    outDir: DEFAULT_HOST_OUT_DIR,
    noBuild: false,
    dryRun: false,
    versionDeclaration: defaultHostVersionDeclaration(),
  }
}

async function listMsiFiles(dir) {
  const entries = await fs.readdir(dir, { withFileTypes: true }).catch(error => {
    if (error?.code === 'ENOENT') throw new Error(`MSI 输出目录不存在，请先构建宿主: ${dir}`)
    throw error
  })
  return entries
    .filter(entry => entry.isFile() && entry.name.toLowerCase().endsWith('.msi'))
    .map(entry => path.join(dir, entry.name))
}

export async function findBuiltHostMsi(version) {
  const msiDir = path.join(rootDir, 'src-tauri', 'target', 'release', 'bundle', 'msi')
  const files = await listMsiFiles(msiDir)
  const matches = files.filter(file => path.basename(file).includes(version))
  if (matches.length !== 1) {
    const found = files.map(file => path.basename(file)).join(', ') || '(none)'
    throw new Error(`无法唯一定位宿主 MSI ${version}。目录: ${msiDir}；发现: ${found}`)
  }
  return matches[0]
}

export async function copyMsiToOutDir(builtMsi, outDir, version) {
  await fs.mkdir(outDir, { recursive: true })
  const msiName = `${HOST_CATALOG_ID}-${version}-windows-x64.msi`
  const msiPath = path.join(outDir, msiName)
  await fs.copyFile(builtMsi, msiPath)
  const sha256 = await sha256FileHex(msiPath)
  const sizeBytes = (await fs.stat(msiPath)).size
  return { version, msiName, msiPath, sha256, sizeBytes }
}

async function buildHostMsiArtifact(opts, version) {
  if (!parseSemverStrict(version)) throw new Error(`宿主 MSI 版本号必须是 x.y.z 格式: ${version}`)
  if (!opts.noBuild) {
    await run('pnpm', ['run', 'tauri', '--', 'build', '-b', 'msi'], rootDir, {
      env: managedHostTauriBuildEnv(),
    })
  }
  const builtMsi = await findBuiltHostMsi(version)
  return copyMsiToOutDir(builtMsi, opts.outDir, version)
}

export async function buildHostMsiPackage(rawOpts = {}) {
  const opts = { ...defaultHostBuildOptions(), ...rawOpts }
  const versionPlan = await resolveHostVersionPlan(opts.versionDeclaration, {
    allowKeep: true,
    commandName: 'host:build:msi',
  })
  if (opts.dryRun) {
    return {
      dryRun: true,
      action: 'host-build-msi',
      versionPlan: publicHostVersionPlan(versionPlan),
      wouldRunTauriBuild: !opts.noBuild,
      outDir: opts.outDir,
      msiName: `${HOST_CATALOG_ID}-${versionPlan.targetVersion}-windows-x64.msi`,
    }
  }

  const appliedVersion = await applyHostVersionPlan(versionPlan, { dryRun: false })
  const artifact = await buildHostMsiArtifact(opts, versionPlan.targetVersion)
  return { ...artifact, action: 'host-build-msi', versionPlan: appliedVersion }
}
