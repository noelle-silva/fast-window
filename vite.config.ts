import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig, type Plugin } from 'vite'
import react from '@vitejs/plugin-react'
import { devServerPort } from './scripts/lib/launch-config.mjs'

const ROOT_DIR = path.dirname(fileURLToPath(import.meta.url))

// 受控浏览器直连适配层：只在 FAST_WINDOW_BROWSER_DIRECT=1 的开发服务里生效。
// 键必须与页面实际导入的模块说明符一一对应，不能靠目录前缀匹配。
const BROWSER_DIRECT_ALIASES: Record<string, string> = {
  '@tauri-apps/api/core': path.join(ROOT_DIR, 'src/host/browserDirect/core.ts'),
  '@tauri-apps/api/event': path.join(ROOT_DIR, 'src/host/browserDirect/event.ts'),
  '@tauri-apps/api/window': path.join(ROOT_DIR, 'src/host/browserDirect/window.ts'),
  '@tauri-apps/api/app': path.join(ROOT_DIR, 'src/host/browserDirect/app.ts'),
  '@tauri-apps/api/webviewWindow': path.join(ROOT_DIR, 'src/host/browserDirect/webviewWindow.ts'),
  '@tauri-apps/plugin-clipboard-manager': path.join(ROOT_DIR, 'src/host/browserDirect/clipboardManager.ts'),
  '@tauri-apps/plugin-global-shortcut': path.join(ROOT_DIR, 'src/host/browserDirect/globalShortcut.ts'),
}

function browserDirectMetadataPlugin(): Plugin {
  return {
    name: 'fast-window-browser-direct-metadata',
    apply: 'serve',
    configureServer(server) {
      server.middlewares.use('/__fast_window_dev_endpoint', (request, response) => {
        if (request.method !== 'GET') {
          response.statusCode = 405
          response.setHeader('Allow', 'GET')
          response.end()
          return
        }
        response.statusCode = 200
        response.setHeader('Content-Type', 'application/json; charset=utf-8')
        response.setHeader('Cache-Control', 'no-store')
        response.end(JSON.stringify({ mode: 'browser-direct', window: 'main' }))
      })
    },
  }
}

export default defineConfig(({ command }) => {
  const browserDirect = command === 'serve' && process.env.FAST_WINDOW_BROWSER_DIRECT === '1'
  return {
    // 直连档由租约把依赖预构建缓存改道到临时目录，绝不写入源码树。
    cacheDir: process.env.FAST_WINDOW_VITE_CACHE_DIR || path.join(ROOT_DIR, 'node_modules/.vite'),
    plugins: [react(), ...(browserDirect ? [browserDirectMetadataPlugin()] : [])],
    resolve: browserDirect ? { alias: BROWSER_DIRECT_ALIASES } : undefined,
    clearScreen: false,
    server: {
      host: '127.0.0.1',
      // 端口取自启动配置（launch/launch.local.json 的 devServerPort），缺省 1420。
      port: devServerPort(),
      strictPort: true,
      // 排除 Rust 构建产物、双 crate、旧插件源码与生成目录：
      // 这些目录动辄上万个文件，纳入监听会让文件监视器与冷启动扫描严重超时。
      watch: {
        ignored: [
          '**/src-tauri/**',
          '**/fastwindow-cli/**',
          '**/plugins/**',
          '**/dist/**',
          '**/.tmp/**',
        ],
      },
    },
    // 依赖预构建只从入口 HTML 出发解析，避免冷启动遍历整个仓库（含 Rust target）。
    optimizeDeps: {
      entries: ['index.html'],
    },
    envPrefix: ['VITE_', 'TAURI_'],
    build: {
      target: process.env.TAURI_PLATFORM === 'windows' ? 'chrome105' : 'safari13',
      minify: !process.env.TAURI_DEBUG ? 'esbuild' : false,
      sourcemap: !!process.env.TAURI_DEBUG,
    },
  }
})
