import { defineConfig } from 'vitest/config'

// 单元测试只覆盖前端 TypeScript 源码；scripts/ 下的构建脚本测试由
// `pnpm run test:scripts`（node --test）独立运行，避免两套测试运行器互相误抓。
export default defineConfig({
  test: {
    include: ['src/**/*.test.{ts,tsx}'],
  },
})
