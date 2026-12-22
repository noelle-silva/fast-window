> 归属：[Fast Window 总入口](../README.md)

# launch：启动配置

让同一个宿主程序在一台机器上同时跑多份、互不干扰。

## 文件

- `launch.example.json`：示例，进 git。花括号里的是占位，开分支时由 eucli-cf 替换成这个分支的值。
- `launch.local.json`：真正生效的那份，不进 git。开分支时自动生成；手工使用时把示例复制过来，把占位换成实际的值。

## 配置项

| 项 | CLI 参数 | 环境变量 | 作用 | 不写时 |
|---|---|---|---|---|
| `instance` | `--instance` | `FAST_WINDOW_INSTANCE` | 实例名；填写后进入多开隔离模式（托盘带实例标识、不改开机自启、不抢全局热键、不触发托管应用自启） | 按默认宿主启动 |
| `dataDir` | `--data-dir` | `FAST_WINDOW_DATA_DIR` | 实例根目录（绝对路径），其下放 `data`、`plugins`、`apps`、`webview2` 与 `.fast-window.lock` | 按「程序本体目录（可写时）→ 系统用户目录」依次回退 |
| `devServerPort` | `--port`（仅开发脚本） | `FAST_WINDOW_DEV_SERVER_PORT` | 开发时前端开发服务器（含 `--fast` 预览）的端口 | `1420` |
| `devConsolePort` | `--dev-console-port` / `--control-port` | `FAST_WINDOW_DEV_CONSOLE_PORT` / `FAST_WINDOW_CONTROL_PORT` | Dev 控制台（本地脚本入口）的端口；显式指定时压过宿主设置，且端口被占用时立即报错退出 | 用宿主设置，再缺省 `47821` |
| `cdpPort` | `--cdp-port` | `FAST_WINDOW_CDP_PORT` | 可选：主窗口 WebView2 远程调试端口（通过 Host API 直接注入，兼容提权环境） | 不开启远程调试端口 |
| `devConsoleCdpPort` | `--dev-console-cdp-port` | `FAST_WINDOW_DEV_CONSOLE_CDP_PORT` | 可选：Dev 控制台窗口独立 WebView2 远程调试端口 | 隔离实例不绑定固定端口；默认开发态使用 `10066` |

优先级严格为 `CLI > 环境变量 > launch.local.json > 默认值`。全部配置项均可省略；整个文件不存在时，宿主按默认方式启动。

`devConsolePort` 与 `devServerPort` 都写错时，宿主直接拒绝启动——端口是脚本要写死的地址，
悄悄回落默认值会让「这个分支用哪个号」变成一句空话。

## 生效路径

- 宿主启动时只读程序本体旁边的 `launch.local.json`，与从哪个工作目录启动无关。
- 开发启动（`pnpm run tauri -- dev` / `pnpm run tauri:dev:fast`）会自动把 `launch/launch.local.json` 同步到开发产物目录旁边；本地没有这份文件时，会清掉产物目录里残留的旧副本。
- `pnpm run dev`（vite 配置）与两种开发启动模式都按 `devServerPort` 对齐端口。
- 正式 MSI 发版包绝不包含这份文件。

## 多开与 Dev 控制台端口

`devConsolePort` 由 `eucli-cf` 开分支时分配，每个分支一个不重复的号，因此多个分支可以同时跑，
各自的 Dev 控制台互不撞车。这一项优先级高于宿主设置，Dev 面板会显示「由 launch.local.json 按分支指定」并锁定输入。

## 仓内自隔离验证

自动化验证不再依赖外部租约守护进程，统一由仓内零依赖实例底座 `.dev-tools/common/localinst/` 管理临时会话、动态端口、哨兵用户主目录与进程树回收：

- `scripts/dev-web-harness.mjs`：通过 CLI / 环境变量（`--port` / `FAST_WINDOW_DEV_SERVER_PORT`、`FAST_WINDOW_VITE_CACHE_DIR`）以浏览器直连适配层拉起 Vite；
- `scripts/launch-host-silent.mjs`：把 `fast-window.exe` 复制到隔离临时目录后，通过 `--instance`、`--data-dir`、`--dev-console-port`、`--cdp-port` 静默启动宿主，并注入毒化 `WEBVIEW2_USER_DATA_FOLDER` 验证宿主按窗口隔离；
- 完整验证入口与前置条件见 [docs/development.md](../docs/development.md) 与 [.dev-tools/general-verification-tools/README.md](../.dev-tools/general-verification-tools/README.md)。
