// 启动配置读取（环境变量 > launch/launch.local.json > 默认值）：开发期脚本与 vite 配置共用。
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const appDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..')

export const LAUNCH_CONFIG_FILE = 'launch.local.json'
export const launchConfigPath = path.join(appDir, 'launch', LAUNCH_CONFIG_FILE)
export const DEFAULT_DEV_SERVER_PORT = 1420
export const DEV_SERVER_PORT_ENV = 'FAST_WINDOW_DEV_SERVER_PORT'

export function readLaunchConfig(configPath = launchConfigPath) {
  if (!fs.existsSync(configPath)) return null
  const text = fs.readFileSync(configPath, 'utf8').replace(/^\uFEFF/, '')
  try {
    return JSON.parse(text)
  } catch (error) {
    throw new Error(`启动配置 ${configPath} 不是合法 JSON：${error.message}`)
  }
}

function parsePortValue(raw, source) {
  const port = typeof raw === 'number' ? raw : Number(String(raw).trim())
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`${source} 的 devServerPort 不合法：${raw}`)
  }
  return port
}

export function devServerPort(configPath = launchConfigPath, env = process.env) {
  const envRaw = env?.[DEV_SERVER_PORT_ENV]
  if (envRaw !== undefined && String(envRaw).trim() !== '') {
    return parsePortValue(envRaw, `环境变量 ${DEV_SERVER_PORT_ENV}`)
  }
  const port = readLaunchConfig(configPath)?.devServerPort
  if (port === undefined) return DEFAULT_DEV_SERVER_PORT
  return parsePortValue(port, `启动配置 ${configPath}`)
}
