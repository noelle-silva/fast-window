// 开发期启动配置同步：有 launch/launch.local.json 就复制到开发程序本体旁边，没有就清掉旧副本。
// 正式 MSI 构建绝不调用本模块。
import fs from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { LAUNCH_CONFIG_FILE, launchConfigPath } from './lib/launch-config.mjs'

const appDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

export function debugTargetDir(env = process.env) {
  const targetRoot = env.CARGO_TARGET_DIR
    ? path.resolve(env.CARGO_TARGET_DIR)
    : path.join(appDir, 'src-tauri', 'target')
  return path.join(targetRoot, 'debug')
}

export async function syncDevLaunchConfig({ source = launchConfigPath, targetDir = debugTargetDir() } = {}) {
  await fs.mkdir(targetDir, { recursive: true })
  const dest = path.join(targetDir, LAUNCH_CONFIG_FILE)
  try {
    await fs.copyFile(source, dest)
    return { synced: true, dest }
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
    await fs.rm(dest, { force: true })
    return { synced: false, dest }
  }
}

const isDirectRun = process.argv[1] !== undefined && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isDirectRun) {
  await syncDevLaunchConfig()
}
