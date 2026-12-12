#!/usr/bin/env node
/**
 * 浏览器直连档的 Vite 开发服务托管入口。
 *
 * 由 `launch/eucli-inst-ui.toml` 作为受管进程拉起：
 *   - 端口来自 eucli-inst 租约（FAST_WINDOW_DEV_SERVER_PORT），不读也不改启动配置；
 *   - 依赖预构建缓存由 FAST_WINDOW_VITE_CACHE_DIR 指向租约临时目录；
 *   - FAST_WINDOW_BROWSER_DIRECT=1 时，vite.config.ts 才启用受控适配层与元数据端点。
 *
 * 纯 Node ESM，只依赖仓内已安装的 Vite。
 */
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { createServer } from 'vite'

const ROOT_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

class HarnessError extends Error {
  constructor(message) {
    super(message)
    this.name = 'HarnessError'
  }
}

function readPort(raw) {
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new HarnessError(`FAST_WINDOW_DEV_SERVER_PORT 不是合法端口：${raw}`)
  }
  return port
}

function requireEnv(name) {
  const value = String(process.env[name] || '').trim()
  if (!value) throw new HarnessError(`缺少环境变量 ${name}`)
  return value
}

async function main() {
  if (process.env.FAST_WINDOW_BROWSER_DIRECT !== '1') {
    throw new HarnessError('FAST_WINDOW_BROWSER_DIRECT 必须为 1')
  }
  const port = readPort(requireEnv('FAST_WINDOW_DEV_SERVER_PORT'))
  requireEnv('FAST_WINDOW_VITE_CACHE_DIR')

  const server = await createServer({
    root: ROOT_DIR,
    configFile: path.join(ROOT_DIR, 'vite.config.ts'),
    clearScreen: false,
    server: {
      host: '127.0.0.1',
      port,
      strictPort: true,
    },
  })
  await server.listen()
  console.log(`[dev-web-harness] ready http://127.0.0.1:${port}/`)

  let closing = false
  const shutdown = async (signal) => {
    if (closing) return
    closing = true
    console.log(`[dev-web-harness] ${signal} received, closing Vite`)
    try {
      await server.close()
    } finally {
      process.exit(0)
    }
  }
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
    process.on(signal, () => {
      void shutdown(signal)
    })
  }
}

main().catch((error) => {
  console.error(`[dev-web-harness] ${error?.message || error}`)
  process.exit(1)
})
