> 归属：[开发工具与验证原子总览](../README.md)

# 通用验证原子

本目录收纳与具体业务无关、可跨项目复用的长期验证工具。每个子目录都是一颗独立「验证原子」，拥有自己的入口、测试与说明；验证命令只依赖 Node 标准库与对应的外部工具，不进入产品源码。

## 验证原子清单

| 工具 | 干嘛的 | 入口 |
| --- | --- | --- |
| [verify-static-lint](verify-static-lint/README.md) | 统一静态检查：`tsc --noEmit`、`eslint .`、`src-tauri` 与 `fastwindow-cli` 双 Rust crate `cargo clippy -- -D warnings`；`--rust-test` 执行双 crate 单元测试 | `node .dev-tools/general-verification-tools/verify-static-lint/run.mjs` |
| [verify-secret-scan](verify-secret-scan/README.md) | 基于 gitleaks 的静态密钥扫描，覆盖工作树、暂存区与全量历史 | `node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs` |
| [verify-ui-light](verify-ui-light/README.md) | `eucli-inst` 租约内的轻量界面直连档：受控浏览器适配层 + 无头 CDP 验证主页应用与快捷入口搜索、设置、应用商店与应用注册视图 | `node .dev-tools/general-verification-tools/verify-ui-light/run.mjs` |
| [verify-ui-property](verify-ui-property/README.md) | `eucli-inst` 租约内的固定种子 UI 状态机探索：主页搜索、列表点击、各宿主页与设置页签随机转移，每步核验根容器非空与 0 console error / 0 pageerror | `node .dev-tools/general-verification-tools/verify-ui-property/run.mjs` |
| [verify-host-silent](verify-host-silent/README.md) | `eucli-inst` 租约内的真实静默桌面宿主实机档：0 可见窗口、WebView2 CDP、数据隔离与真实 `fwin` 注册正/负向闭环 | `node .dev-tools/general-verification-tools/verify-host-silent/run.mjs` |
| [verify-service-discovery](verify-service-discovery/README.md) | `eucli-inst` 租约内的真实宿主 + 模拟应用服务发现与直连端到端验收（覆盖发现、隔离、精确连接、3 秒超时、透明转交、重启重连与双宿主多实例隔离） | `node .dev-tools/general-verification-tools/verify-service-discovery/run.mjs` |
| [verify-testdata](verify-testdata/README.md) | `eucli-inst` 租约内的测试数据端到端验证：生成器契约自检、`showcase` 真实宿主装载与界面展示、故障样本负向注册与注册表零篡改 | `node .dev-tools/general-verification-tools/verify-testdata/run.mjs` |

`verify-ui-light`、`verify-ui-property`、`verify-host-silent` 与 `verify-testdata` 共用 [lib](lib/) 下的零依赖驱动：

- `cdp.mjs`：原生 CDP 连接、navigate（`AbortSignal` 收口）、求值、等待与 console/pageerror 采集；
- `process-probe.mjs`：端口关闭探测、进程树枚举、Win32 顶层可见窗口枚举与进程树终止；
- `runtime.mjs`：仓库根断言、`git status` 快照对比、`eucli-inst` 租约台账核验与证据落盘；
- `host-binary.mjs`：`fast-window.exe` / `fwin.exe` 定位与按需自动编译，含深路径 `CARGO_TARGET_DIR` 改道与 schema 恢复。

## `eucli-run` 封装入口

底层原子统一由仓根 `eucli-run.json` 的 `atom-*` 动作声明，封装层只按动作名串行调用。下列封装均可通过 `node scripts/run-eucli-actions.mjs <动作名>` 直接驱动（与 GitHub Actions Windows 云端 CI 共享同一入口），也可通过 `eucli-run` 调用：

| 封装 | 串行动作 | 用途 |
| --- | --- | --- |
| `verify-static` | `atom-static-lint` → `atom-secret-scan` → `atom-version-check` | 静态检查、密钥扫描与版本一致性（云端 CI 与本地共享） |
| `verify-unit` | `atom-test-scripts` → `atom-test-unit` → `atom-test-property` → `atom-test-rust` → `atom-test-secret-scan` → `atom-test-testdata` | 构建脚本单测、前端单测与治理契约、TS 属性测试、双 Rust crate 测试（含 `proptest`）、密钥扫描原子单测、测试数据生成器与端到端验证原子单测（云端 CI 与本地共享） |
| `verify-ui-fast` | `atom-ui-light` → `atom-ui-property` | 轻量界面直连档 + 固定种子 UI 状态机探索（本地 `eucli-inst` 租约边界） |
| `verify-fast` | `verify-static` → `atom-test-property` → `atom-ui-light` | 快速反馈：静态门禁、属性测试与轻量界面直连档（本地） |
| `verify-e2e` | `atom-ui-light` → `atom-host-silent` → `atom-service-discovery` | 宿主隔离实机与模拟应用服务发现直连验收（本地 `eucli-inst` 租约边界） |
| `verify-all` | `verify-static` → `verify-unit` → `verify-ui-fast` → `atom-inst-testdata` → `atom-host-silent` → `atom-service-discovery` | 全量闭环：静态、单测、界面实机、测试数据端到端、真实静默宿主与服务发现直连（本地） |

在仓库根直接运行或通过 `eucli-run` 运行：

```text
node scripts/run-eucli-actions.mjs --list
node scripts/run-eucli-actions.mjs verify-static
node scripts/run-eucli-actions.mjs verify-unit

eucli-run run fast-window verify-static
eucli-run run fast-window verify-unit
eucli-run run fast-window verify-ui-fast
eucli-run run fast-window verify-fast
eucli-run run fast-window verify-e2e
eucli-run run fast-window verify-all
```

封装统一由 `scripts/run-eucli-actions.mjs` 读取 `eucli-run.json` 并按动作名串行执行，支持 `--list`、`--manifest <path>` 与嵌套调用，失败立即透传子进程非零退出码；循环引用与超深嵌套会被拒绝。

`eucli-run.json` 只登记只读检查与测试动作，不声明发版、推送或修改源码的动作。
