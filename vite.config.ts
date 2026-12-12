import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import { devServerPort } from './scripts/lib/launch-config.mjs'

export default defineConfig({
  plugins: [react()],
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
        '**/FW-dev-cli/**',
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
})
