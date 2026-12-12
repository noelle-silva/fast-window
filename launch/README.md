> 归属：[Fast Window 总入口](../README.md)

# launch：启动配置

让同一个宿主程序在一台机器上同时跑多份、互不干扰。

## 文件

- `launch.example.json`：示例，进 git。花括号里的是占位，开分支时由 eucli-cf 替换成这个分支的值。
- `launch.local.json`：真正生效的那份，不进 git。开分支时自动生成；手工使用时把示例复制过来，把占位换成实际的值。

## 配置项

| 项 | 作用 | 不写时 |
|---|---|---|
| `instance` | 实例名；填写后进入多开隔离模式（托盘带实例标识、不改开机自启、不抢全局热键、不触发托管应用自启） | 按默认宿主启动 |
| `dataDir` | 实例根目录（绝对路径），其下放 `data`、`plugins`、`apps`、`webview2` | 按「`FAST_WINDOW_DATA_DIR` 环境变量 → 程序本体目录（可写时）→ 系统用户目录」依次回退 |
| `devServerPort` | 开发时前端开发服务器（含 `--fast` 预览）的端口 | `1420` |
| `devConsolePort` | Dev 控制台（本地脚本入口）的端口；写在这里就压过宿主设置，面板只读 | 用宿主设置，再缺省 `47821` |

四项都可省略；整个文件不存在时，宿主按默认方式启动。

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

## `eucli-inst` 隔离验证清单

本目录另有两份只服务自动化验证的 `eucli-inst` 清单，不参与宿主正常启动：

| 清单 | 用途 | 隔离要点 |
| --- | --- | --- |
| `eucli-inst-ui.toml` | 轻量界面直连档，托管 `scripts/dev-web-harness.mjs` | `ports = ["web"]`；`FAST_WINDOW_BROWSER_DIRECT=1` 只在该进程内启用受控浏览器适配层；Vite 依赖预构建缓存落在 `{{dir.temp}}`；`[protect] git_clean = true` |
| `eucli-inst-host.toml` | 真实静默桌面宿主档，托管 `scripts/launch-host-silent.mjs` | `ports = ["cdp", "dev_console"]`；宿主二进制复制到 `{{dir.temp}}/host-app/` 后启动；`dataDir`、`webview2/`、注册表全部落在 `{{dir.data}}`；`[protect] git_clean = true` |

宿主档需要调用方注入宿主编译产物路径：

```text
eucli-inst run --manifest launch/eucli-inst-host.toml \
  --var host_binary=<fast-window.exe 的绝对路径> -- node <验证器>
```

两档清单由 `.dev-tools/general-verification-tools/verify-ui-light/run.mjs` 与
`verify-host-silent/run.mjs` 自动调用；日常无需手工执行。验证入口与前置条件见
[docs/development.md](../docs/development.md)。
