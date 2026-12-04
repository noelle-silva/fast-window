// fw-dev 发布：该 CLI 是独立 Rust 工程，与宿主分开构建。
//
// 这里只负责「工程内那部分」——读版本、编译、把产物摆成发布所需的形状。
// 上传与索引维护交给 eucli-release：它自己算哈希、拼资产清单，
// 在这里重算一遍等于把同一件事实维护两处。
import fs from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { rootDir, run } from './host-support.mjs'

/// 独立工程目录（相对仓库根）：fw-dev 不随宿主出包，自己构建自己发布。
export const CLI_DIR_NAME = 'FW-dev-cli'
/// 二进制名：Cargo 的 `[[bin]] name`，也是发布资产的固定名字。
export const CLI_BIN_NAME = 'fw-dev'
/// 发布条目的固定身份与文案：与 eucli-cli-release 索引里既有条目保持一致。
export const CLI_RELEASE_ID = 'fw-dev'
export const CLI_RELEASE_DESCRIPTION = 'Command-line client for the Fast Window dev console'
/// eucli-release 的发布目标名（见 `eucli-release target list`）。
export const CLI_RELEASE_TARGET = 'eucli-cli'

export function cliProjectDir() {
  return path.join(rootDir, CLI_DIR_NAME)
}

export function cliManifestPath() {
  return path.join(cliProjectDir(), 'Cargo.toml')
}

/// 从 Cargo.toml 读版本。只认 `[package]` 段里第一处 `version`，
/// 依赖里的版本号不属于这个工程。
export async function readManifestVersion(manifestPath = cliManifestPath()) {
  const text = await fs.readFile(manifestPath, 'utf8')
  const version = text.match(/^\s*version\s*=\s*"(\d+\.\d+\.\d+)"/m)?.[1] || ''
  if (!version) throw new Error(`无法从 ${manifestPath} 读取 x.y.z 形式的版本号`)
  return version
}

/// 编译产物的路径。Cargo 的 target 目录可能被环境变量改到别处。
export function releaseBinaryPath(env = process.env) {
  const targetRoot = env.CARGO_TARGET_DIR
    ? path.resolve(env.CARGO_TARGET_DIR)
    : path.join(cliProjectDir(), 'target')
  const exe = process.platform === 'win32' ? `${CLI_BIN_NAME}.exe` : CLI_BIN_NAME
  return path.join(targetRoot, 'release', exe)
}

/// 构建 release 产物。
///
/// 显式传 `--manifest-path` 而不是先切目录：工作目录属于调用者，
/// 脚本不该顺手改变它，也不该依赖它。
export async function buildReleaseBinary({ cwd = rootDir, env = process.env } = {}) {
  await run('cargo', ['build', '--release', '--manifest-path', cliManifestPath()], cwd, { env })
  const binary = releaseBinaryPath(env)
  // 构建成功却找不到产物，说明路径推导与 Cargo 实际行为脱节，必须当场暴露。
  const stat = await fs.stat(binary).catch(() => null)
  if (!stat?.isFile()) throw new Error(`构建完成但找不到产物: ${binary}`)
  return binary
}

/// 发布资产名：与既有条目同构（`fw-dev-v0.1.0-windows-x86_64.zip`）。
export function releaseZipName(version, platform = process.platform, arch = process.arch) {
  return `${CLI_RELEASE_ID}-v${version}-${platform}-${arch}.zip`
}
