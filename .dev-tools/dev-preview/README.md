> 归属：[开发工具与验证原子总览](../README.md)

# dev-preview：本地隔离预览启动器

为 `fast-window` 一键拉起零污染的本地隔离桌面宿主预览实例（Windows）：按需构建前端（`pnpm run build`）与 debug 宿主二进制（`cargo build --manifest-path src-tauri/Cargo.toml`，构建期间通过 `schema-guard.mjs` 保护 `src-tauri/gen/schemas/*.json` 零污染）、将 `fast-window.exe` 复制到临时目录、按测试数据预设灌入隔离实例目录、自动分配空闲 WebView2 CDP 端口与宿主 HTTP 控制端口并探活就绪（非 `--headless` 且控制服务未启用鉴权时自动弹出主窗口），随后向 `stdout` 输出单行 JSON 就绪信息，退出时回收进程树、端口与临时目录。

## 运行方式

```powershell
# 一键启动独立宿主预览（默认 showcase 预设）
node .dev-tools/dev-preview/run.mjs

# 复用已有 debug 二进制并以静默模式启动最小基底预览
node .dev-tools/dev-preview/run.mjs --no-build --preset minimal --headless

# 或通过仓根动作清单直接触发
node scripts/run-eucli-actions.mjs dev-preview
```

## 常用参数

| 参数 | 说明 | 默认值 |
| --- | --- | --- |
| `--preset <name>` | 测试数据预设：`minimal`、`showcase`、`stress`、`faults`、`none` | `showcase` |
| `--instance <id>` | 显式实例 ID | 自动生成 |
| `--data-dir <absPath>` | 显式隔离实例根目录（退出时绝不删除） | 自动创建临时目录 |
| `--keep-data` | 退出时保留自动创建的临时实例目录 | `false` |
| `--no-build` | 跳过前端与宿主构建，复用已有 debug `fast-window.exe` | `false` |
| `--exe <absPath>` | 显式指定 `fast-window.exe` 路径（跳过构建） | 自动探测 debug 产物 |
| `--headless` | 静默隐藏窗口启动（0 可见顶层窗口） | `false` |
| `--cdp-port <0\|1024-65535>` | WebView2 CDP 端口（`0` 表示自动分配空闲回环端口） | `0` |
| `--control-port <0\|1024-65535>` | 宿主 HTTP 控制端口（`0` 表示自动分配空闲回环端口；非 `0` 时不得与 `--cdp-port` 相同） | `0` |
| `--ready-file <absPath>` | 原子写入 JSON 就绪信息到指定路径 | 空 |
| `--stop-on-stdin-eof` | 监听 stdin EOF 或 `stop` 行以优雅退出 | `false` |
| `-h`, `--help` | 显示命令行帮助 | `false` |

## 离线自测

```powershell
node scripts/run-eucli-actions.mjs atom-test-dev-preview
```

<!-- edm-dep: .dev-tools/dev-preview/args.mjs @ fa77c7946170 -->
<!-- edm-dep: .dev-tools/dev-preview/run.mjs @ fa77c7946170 -->
