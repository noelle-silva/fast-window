> 归属：[开发工具与验证原子总览](../README.md)

# 通用验证原子

本目录收纳与具体业务无关、可跨项目复用的长期验证工具。每个子目录都是一颗独立「验证原子」，拥有自己的入口、测试与说明；验证命令只依赖 Node 标准库与对应的外部工具，不进入产品源码。

## 验证原子清单

| 工具 | 干嘛的 | 入口 |
| --- | --- | --- |
| [verify-static-lint](verify-static-lint/README.md) | 统一静态检查：`tsc --noEmit`、`eslint .`、`src-tauri` 与 `FW-dev-cli` 双 Rust crate `cargo clippy -- -D warnings`；`--rust-test` 执行双 crate 单元测试 | `node .dev-tools/general-verification-tools/verify-static-lint/run.mjs` |
| [verify-secret-scan](verify-secret-scan/README.md) | 基于 gitleaks 的静态密钥扫描，覆盖工作树、暂存区与全量历史 | `node .dev-tools/general-verification-tools/verify-secret-scan/run.mjs` |

## `eucli-run` 封装入口

底层原子统一由仓根 `eucli-run.json` 的 `atom-*` 动作声明，封装层只按动作名串行调用：

| 封装 | 串行动作 | 用途 |
| --- | --- | --- |
| `verify-static` | `atom-static-lint` → `atom-secret-scan` → `atom-version-check` | 静态检查、密钥扫描与版本一致性 |
| `verify-unit` | `atom-test-scripts` → `atom-test-unit` → `atom-test-rust` → `atom-test-secret-scan` | 构建脚本单测、前端单测与治理契约、双 Rust crate 测试、密钥扫描原子单测 |

在仓库根运行封装：

```text
eucli-run run fast-window verify-static
eucli-run run fast-window verify-unit
```

封装统一由 `scripts/run-eucli-actions.mjs` 读取 `eucli-run.json` 并按动作名串行执行，失败立即透传子进程非零退出码；任一封装也可嵌套引用其他封装，循环引用会被拒绝。

`eucli-run.json` 只登记只读检查与测试动作，不声明发版、推送或修改源码的动作。
