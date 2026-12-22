> 归属：[通用验证原子](../README.md)

# verify-isolation：宿主完整自隔离自检器

基于仓内零外部依赖实例管理底座（`.dev-tools/common/localinst/`）的完整隔离自检器，不依赖外部租约服务，自动校验 `fast-window.exe` 在真实 Windows 进程下的 5 项硬隔离事实。

## 入口

```text
node .dev-tools/general-verification-tools/verify-isolation/run.mjs
node .dev-tools/general-verification-tools/verify-isolation/run.mjs --skip-build
```

由仓根 `eucli-run.json` 的 `atom-verify-isolation` 登记，并纳入 `verify-instances` 与 `verify-all`（本地与 Windows 云端 CI 共用同一入口）。

## 验证内容

1. **同机双宿主并发隔离**：同时启动两份隔离 `fast-window.exe`（独立 `--instance`、`--data-dir`、`--dev-console-port`、`--cdp-port` 及毒化 `WEBVIEW2_USER_DATA_FOLDER`），确认两者控制接口、WebView2 CDP、注册表持久化与 `fwin apps` 互不串扰，且 Win32 顶层可见窗口数为 0；
2. **数据目录独占锁冲突拒绝**：向运行中宿主的数据目录再启动第二份实例，确认非零退出并输出 `FAST_WINDOW_DATA_DIR_IN_USE`，且既有实例保持健康；
3. **控制端口冲突显式拒绝**：先占住一个回环端口再启动宿主，确认非零退出并输出 `FAST_WINDOW_CONTROL_PORT_IN_USE`；
4. **参数覆盖优先级**：验证 `CLI > Env > launch.local.json > 默认值`，被覆盖的低优先级目录不会被创建；
5. **零越界与停机清零**：全部监听端口关闭、残留进程为 0、哨兵用户主目录（`HOME` / `XDG_*` / `APPDATA` / `LOCALAPPDATA`）全空、源码工作区 `git status` 与禁止运行期目录零污染。

## 单元测试

```text
node --test ".dev-tools/general-verification-tools/verify-isolation/**/*.test.mjs"
```
