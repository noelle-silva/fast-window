// FastWindow CLI (fwin) 发布：该 CLI 是独立 Rust 工程，与宿主分开构建。
//
// 这里只负责「工程内那部分」——读版本、编译、把产物摆成发布所需的形状。
// 上传与索引维护交给 eucli-release：它自己算哈希、拼资产清单。
import fs from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { rootDir, run } from './host-support.mjs'

export const CLI_DIR_NAME = 'fastwindow-cli'
export const CLI_BIN_NAME = 'fwin'
export const CLI_RELEASE_ID = 'fwin'
export const CLI_DISPLAY_NAME = 'FastWindow CLI'
export const CLI_RELEASE_DESCRIPTION = 'Command-line control client for Fast Window'
export const CLI_RELEASE_REPO = 'eucli-projects/fast-window'
export const CLI_TAG_TEMPLATE = '{id}-v{version}'
export const CLI_INDEX_REPO = 'eucli-projects/eucli-cli-release'
export const CLI_INDEX_BRANCH = 'main'
export const CLI_INDEX_FILE = 'catalog.json'

export function cliProjectDir() {
  return path.join(rootDir, CLI_DIR_NAME)
}

export function cliManifestPath() {
  return path.join(cliProjectDir(), 'Cargo.toml')
}

export async function readManifestVersion(manifestPath = cliManifestPath()) {
  const text = await fs.readFile(manifestPath, 'utf8')
  const version = text.match(/^\s*version\s*=\s*"(\d+\.\d+\.\d+)"/m)?.[1] || ''
  if (!version) throw new Error(`无法从 ${manifestPath} 读取 x.y.z 形式的版本号`)
  return version
}

export function releaseBinaryPath(env = process.env) {
  const targetRoot = env.CARGO_TARGET_DIR
    ? path.resolve(env.CARGO_TARGET_DIR)
    : path.join(cliProjectDir(), 'target')
  const exe = process.platform === 'win32' ? `${CLI_BIN_NAME}.exe` : CLI_BIN_NAME
  return path.join(targetRoot, 'release', exe)
}

export async function buildReleaseBinary({ cwd = rootDir, env = process.env } = {}) {
  await run('cargo', ['build', '--release', '--manifest-path', cliManifestPath()], cwd, { env })
  const binary = releaseBinaryPath(env)
  const stat = await fs.stat(binary).catch(() => null)
  if (!stat?.isFile()) throw new Error(`构建完成但找不到产物: ${binary}`)
  return binary
}

export function releaseZipName(version, platform = process.platform, arch = process.arch) {
  return `${CLI_RELEASE_ID}-v${version}-${platform}-${arch}.zip`
}
