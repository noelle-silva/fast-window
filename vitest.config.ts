import { defineConfig } from 'vitest/config'

// 单元测试只覆盖前端 TypeScript 源码；scripts/ 下的构建脚本测试由
// `pnpm run test:scripts`（node --test）独立运行，避免两套测试运行器互相误抓。
// 属性测试由 `vitest.property.config.ts` 单独执行：两者共享同一份源码，
// 但随机种子与运行轮次只在属性套件里生效，普通单测保持纯确定性。
export default defineConfig({
  test: {
    include: ['src/**/*.test.{ts,tsx}'],
    exclude: ['**/node_modules/**', '**/dist/**', 'src/**/*.property.test.ts'],
  },
})
