#!/usr/bin/env node
/**
 * 浏览器直连档的 Vite 开发服务托管入口。
 *
 * 支持 CLI 参数与环境变量（优先级 CLI > Env）：
 *   - --port / FAST_WINDOW_DEV_SERVER_PORT：监听端口；
 *   - --vite-cache-dir / FAST_WINDOW_VITE_CACHE_DIR：依赖预构建缓存隔离目录；
 *   - FAST_WINDOW_BROWSER_DIRECT=1 时，vite.config.ts 启用受控适配层与元数据端点。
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

function parseCliArgs(argv) {
  const out = {}
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i]
    const readVal = (flag) => {
      if (i + 1 >= argv.length) throw new HarnessError(`参数 ${flag} 缺少取值`)
      i += 1
      return argv[i]
    }
    if (token === '--port') out.port = readVal('--port')
    else if (token.startsWith('--port=')) out.port = token.slice('--port='.length)
    else if (token === '--vite-cache-dir') out.viteCacheDir = readVal('--vite-cache-dir')
    else if (token.startsWith('--vite-cache-dir=')) out.viteCacheDir = token.slice('--vite-cache-dir='.length)
    else throw new HarnessError(`未知参数：${token}`)
  }
  return out
}

function readPort(raw) {
  const port = Number(raw)
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new HarnessError(`FAST_WINDOW_DEV_SERVER_PORT 不是合法端口：${raw}`)
  }
  return port
}

function readRequired(cliVal, envName) {
  const value = cliVal !== undefined ? String(cliVal).trim() : String(process.env[envName] || '').trim()
  if (!value) throw new HarnessError(`缺少配置（CLI 或环境变量 ${envName}）`)
  return value
}

async function main() {
  const cli = parseCliArgs(process.argv.slice(2))
  if (process.env.FAST_WINDOW_BROWSER_DIRECT !== '1') {
    throw new HarnessError('FAST_WINDOW_BROWSER_DIRECT 必须为 1')
  }
  const port = readPort(readRequired(cli.port, 'FAST_WINDOW_DEV_SERVER_PORT'))
  const cacheDir = readRequired(cli.viteCacheDir, 'FAST_WINDOW_VITE_CACHE_DIR')
  process.env.FAST_WINDOW_VITE_CACHE_DIR = cacheDir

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
