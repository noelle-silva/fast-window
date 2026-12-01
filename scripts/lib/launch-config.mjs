// 启动配置（launch/launch.local.json）的读取：开发期脚本与 vite 配置共用。
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const appDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')

export const LAUNCH_CONFIG_FILE = 'launch.local.json'
export const launchConfigPath = path.join(appDir, 'launch', LAUNCH_CONFIG_FILE)
export const DEFAULT_DEV_SERVER_PORT = 1420

export function readLaunchConfig(configPath = launchConfigPath) {
  if (!fs.existsSync(configPath)) return null
  const text = fs.readFileSync(configPath, 'utf8').replace(/^\uFEFF/, '')
  try {
    return JSON.parse(text)
  } catch (error) {
    throw new Error(`启动配置 ${configPath} 不是合法 JSON：${error.message}`)
  }
}

export function devServerPort(configPath = launchConfigPath) {
  const port = readLaunchConfig(configPath)?.devServerPort
  if (port === undefined) return DEFAULT_DEV_SERVER_PORT
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`启动配置 ${configPath} 的 devServerPort 不合法：${port}`)
  }
  return port
}
