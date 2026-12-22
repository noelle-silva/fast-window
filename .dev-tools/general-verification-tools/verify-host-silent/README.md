> 归属：[通用验证原子](../README.md)

# verify-host-silent：真实静默桌面宿主实机档

在仓内 `localinst` 自隔离会话内启动真实 `fast-window.exe`（debug + 内嵌 `dist`）与真实 `fwin.exe`，验证宿主静默运行、WebView2 实机挂载、数据落点隔离，以及 `fwin` 的注册正/负向闭环。

## 入口

```text
node .dev-tools/general-verification-tools/verify-host-silent/run.mjs
node .dev-tools/general-verification-tools/verify-host-silent/run.mjs --skip-build
```

由仓根 `eucli-run.json` 的 `atom-host-silent` 登记，也可经封装 `verify-e2e` 与轻量界面档串行执行。

## 前置条件

- Node.js 22+（CDP 驱动使用 Node 内置 WebSocket，不引入第三方包）；
- 已执行 `pnpm install`；
- Windows + MSVC 工具链（宿主编译需要）；
- 首次运行会自动编译，耗时取决于 Cargo 缓存；`--skip-build` 复用现有产物。

## 自动编译口径

`lib/host-binary.mjs` 按源码时间戳按需重建：

1. `pnpm run build` → `dist/`（被 `src-tauri` 默认 `custom-protocol` 内嵌）；
2. `cargo build --manifest-path src-tauri/Cargo.toml` → debug 宿主，保留默认特性以支持 `FAST_WINDOW_HOST_PROFILE=dev`；
3. `cargo build --manifest-path fastwindow-cli/Cargo.toml` → `fwin.exe`。

工作树过深时自动把 `CARGO_TARGET_DIR` 重定向到系统临时目录，规避 Windows `MAX_PATH`；编译期间若 `tauri-build` 改写受版本控制的 `src-tauri/gen/schemas/*.json`，结束后按字节恢复。源码仓跟踪文件永不被改写。

## 验证内容

1. **静默**：宿主进程树（`fast-window.exe` + `msedgewebview2.exe`）的 Win32 顶层可见窗口数为 0（窗口探针排除 tao 内部事件窗口与系统输入指示器浮层）；
2. **实机挂载**：WebView2 CDP 连接成功，页面存在 `__TAURI_INTERNALS__`，0 个 `console.error`、0 个未捕获 `pageerror`；
3. **隔离**：宿主二进制复制到租约 `host-app/` 后再启动，进程树不含源码仓路径；`data/`、`webview2/`、注册表全部落在租约 `dataDir` 内；源码仓根不出现运行期目录；
4. **`fwin` 正向**：`health` 报告控制服务在线与正确端口；`apps` 初始为空；在租约临时目录构造带合法 `fw-app.json` 的合成 v5 应用，`register` 成功，`apps` 可见且注册表落盘在租约目录；
5. **`fwin` 负向**：缺失 `fw-app.json` 与声明身份不匹配的包均被明确拒收、非 0 退出，且既有注册表字节不变；
6. **回收**：CDP 与 Dev 控制台端口关闭、租约归零、进程树退净、源码工作区 `git status` 前后一致。

## 隔离机制

- 由 `.dev-tools/common/localinst/` 分配动态回环端口（`cdp` 与 `dev_console`）、独立临时/数据目录与哨兵主目录，无需外部租约守护进程；
- `scripts/launch-host-silent.mjs` 把二进制复制到会话 `temp/host-app/`，通过 `--instance` / `--data-dir` / `--dev-console-port` / `--cdp-port` 以 `FAST_WINDOW_HOST_PROFILE=dev` 静默启动宿主，并注入毒化 `WEBVIEW2_USER_DATA_FOLDER` 验证宿主按窗口隔离；
- 隔离实例不会注册全局热键、不改开机自启、不弹窗，只保留带实例标识的托盘；
- 结束后校验监听端口关闭、进程树退净、哨兵主目录全空与源码工作区零改动。

## 输出与证据

- 每项检查打印 `PASS | ...`，末尾打印 `ALL PASS | verify-host-silent | 总耗时 ...`；
- 明细报告写入租约证据目录 `fast-window-host-silent/<lease>/host-silent-report.json`（含进程树、可见窗口、fw-dev 正/负向输出）；
- 失败时以非 0 退出，并保留内层结构化结果供外层复述。
