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
  },
  envPrefix: ['VITE_', 'TAURI_'],
  build: {
    target: process.env.TAURI_PLATFORM === 'windows' ? 'chrome105' : 'safari13',
    minify: !process.env.TAURI_DEBUG ? 'esbuild' : false,
    sourcemap: !!process.env.TAURI_DEBUG,
  },
})
