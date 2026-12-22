> 归属：[开发工具](../README.md)

# ci-route：重型验证默认云端 CI 路由器

让仓库里的重型验证入口（`verify-all`、`verify-instances`）在入口层默认路由到 GitHub Actions 云端 CI，避免本机因全量编译与真机实例验证卡顿，同时把纯本机能力完整保留在 `*-local` 兜底动作中。

## 工作流与安全守卫

1. **防套娃守卫**：检测到 `GITHUB_ACTIONS=true` 或 `CI=true` 时立刻拒绝递归调用（退出码 `2`），提示改用本机动作 `*-local`。
2. **绝不擅自推送草稿**：先核验工作区零未提交改动，且本地 `HEAD` 与远端 `origin/<branch>` 提交哈希完全一致；若未提交或未推送，明确给出 `git push` 或离线改用 `*-local` 的指引并退出（退出码 `2`）。
3. **低频接管与结果复用**：
   - 若当前 `HEAD` 已有已完成的云端 CI 记录：通过则直接汇报并秒退 `0`，失败则打印失败日志末尾并退出 `1`（传入 `-rerun` 可强制重跑）；
   - 若正在运行：以 `--interval 30` 低频间隔接管 `gh run watch`；
   - 若尚未入队：等待 3 秒复查一次，仍无记录则自动执行 `gh workflow run ci.yml --ref <branch>` 并低频跟踪到结束。

## 调用方式

通过仓根 `eucli-run.json` 暴露（既可直接通过 `scripts/run-eucli-actions.mjs` 运行，也可通过 `eucli-run` 运行）：

```bash
node scripts/run-eucli-actions.mjs verify-all             # 默认走云端 CI
node scripts/run-eucli-actions.mjs verify-instances       # 默认走云端 CI
node scripts/run-eucli-actions.mjs verify-all-local       # 显式本机全量运行
node scripts/run-eucli-actions.mjs verify-instances-local # 显式本机真机实例运行
```

## 离线单元测试

```bash
node --test ".dev-tools/ci-route/**/*.test.mjs"
```
