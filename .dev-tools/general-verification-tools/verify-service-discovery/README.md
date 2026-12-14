> 归属：[通用验证工具](../README.md)

# verify-service-discovery

真实静默宿主 + 模拟消费方 / 模拟提供方的端到端隔离验收原子，覆盖应用服务发现、错误隔离、精确连接、状态与 3 秒超时、透明转交、直连复用与失效重连、双宿主多实例隔离、旧协议与 `fwin cap` 退场、服务令牌全量脱敏及宿主快捷命令实时查询闭环。

## 定位与禁区

- **定位**：验证 `fast-window.exe` 在真实隔离租约内的服务发现与连接协调行为，不依赖外部真实子应用仓。
- **禁区**：不修改源码树与用户真实数据；不在租约外启动或触碰任何宿主机进程。

## 核心调用方式

```bash
node .dev-tools/general-verification-tools/verify-service-discovery/run.mjs
node .dev-tools/general-verification-tools/verify-service-discovery/run.mjs --skip-build
```

## 读写范围与产物落点

- 只在 `eucli-inst` 租约临时目录内编译临时模拟应用启动器并创建模拟应用包，不改动源码工作区。
- 验收报告写入租约证据目录 `service-discovery-report.json`，租约结束自动回收进程与临时目录。

## 构建与自测

- 纯 Node ESM，零第三方依赖；依赖本机 `eucli-inst`、`rustc` 与 `cargo`。
- 直接运行上述命令，输出 `ALL PASS | verify-service-discovery` 且退出码为 `0` 即通过。
