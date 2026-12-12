import { defineConfig } from 'vitest/config'

// 属性测试与普通单测分离：
//   - 普通与契约测试由 `vitest.config.ts` 执行（`pnpm run test:unit`）；
//   - `*.property.test.ts` 只由本配置执行（`pnpm run test:property`）。
// 固定随机种子集中在 `src/testSupport/property.setup.ts`，所有属性共享同一溯源入口。
export default defineConfig({
  test: {
    include: ['src/**/*.property.test.ts'],
    setupFiles: ['src/testSupport/property.setup.ts'],
    testTimeout: 30_000,
  },
})
