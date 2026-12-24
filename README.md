# Fast Window

一个基于 **Tauri v2 + React + Vite** 的桌面宿主平台：管理并联动多个 v5 应用（桌面类 / 服务类），兼容旧版插件运行。

## 文档导读

| 文档 / 模块 | 职责 | 何时必读 |
|---|---|---|
| [docs/README.md](docs/README.md) | 架构与专题文档总入口（开发与验证、侧车与双模架构、服务发现与直连接入、旧版插件与代理网关） | 理解平台整体设计、接入 v5 App 或修改服务发现/插件边界时 |
| [.dev-tools/README.md](.dev-tools/README.md) | 开发工具与通用验证原子（静态检查、密钥扫描、分支适配器） | 执行提交前自检或调整仓内验证命令时 |
| [launch/README.md](launch/README.md) | 多实例与 CF 分支隔离启动配置（`launch.local.json`） | 配置多开端口、隔离数据目录或对接控制端口时 |
| [fastwindow-cli/README.md](fastwindow-cli/README.md) | FastWindow CLI（`fwin`）独立命令行控制客户端 | 在正式版或 AI 代理中通过命令行管理宿主、应用、快捷命令、商店与相关配置时 |

## 环境要求

- Node.js（建议 18+）
- pnpm 11.22.0（版本已在 `package.json` 的 `packageManager` 字段固定，启用 Corepack 或直接安装同版本即可）
- Rust stable + Cargo
- Windows 开发：需要 MSVC 工具链（Visual Studio Build Tools）
- Tauri v2 相关依赖：由 `@tauri-apps/cli` 驱动（通过脚本调用）

## 安装

面向使用者安装：请直接从 Release 下载并运行安装包/可执行文件：

- [Releases](https://github.com/eucli-projects/fast-window/releases)

如需本地开发，请看下面的「开发」。

## 开发

安装依赖：

```bash
pnpm install
```

仅前端（浏览器预览）：

```bash
pnpm run dev
```

桌面端（Tauri Dev，推荐）：

```bash
pnpm run tauri -- dev
```

说明：

- 宿主 MSI 安装包必须通过受管脚本 `pnpm run host:build:msi -- --keep-version` 构建（不再随包预置任何插件；直接调用底层 `pnpm run tauri -- build` 会被版本与发布策略拦截）。
- Tauri 配置在 `src-tauri/tauri.conf.json`。
- 当前 `tauri.conf.json` 的 `beforeDevCommand/beforeBuildCommand` 配置为 `pnpm run dev/build`（依赖环境里的 `pnpm`）。

## 窗口快捷键行为

唤醒窗口快捷键遵循“先找回，再收起”的窗口模式交互。

主窗口行为：

- 主窗口未出现时，按一次快捷键会显示并聚焦主窗口。
- 主窗口已经出现但被其他窗口挡住、或当前没有获得焦点时，按一次快捷键只会把主窗口聚焦到前面。
- 主窗口已经出现且处于焦点状态时，再按一次快捷键才会隐藏主窗口。

注册 App 的窗口模式行为：

- 注册 App 未运行且快捷键允许启动应用时，按一次快捷键会启动并显示窗口。
- 注册 App 已运行但窗口不在前台时，按一次快捷键会优先把窗口找回到前台。
- 注册 App 已运行且窗口已经在前台时，再按一次快捷键才会隐藏窗口。
- 注册 App 设置为“只控制已运行应用”时，未运行状态下按快捷键不会启动新窗口。

这样可以避免窗口明明在桌面上、却因为被其他窗口遮住而被快捷键误隐藏。若当前环境无法可靠确认窗口是否在前台，会沿用原来的切换方式，避免误判。

构建 Windows 安装包（MSI，复用当前版本；发布新版本前请先执行 `node scripts/bump-host-version.mjs --bump patch` 升版）：

```bash
pnpm run host:build:msi -- --keep-version
```

## 构建发布

仅构建前端产物：

```bash
pnpm run build
```

本地预览构建产物：

```bash
pnpm run preview
```

构建宿主 Windows 安装包（MSI）：

```bash
pnpm run host:build:msi -- --keep-version
```

## 插件源码（保留参考）

旧版插件的构建、监听与发布工具链已退役；`plugins/` 源码保留作为参考。插件通过宿主本地导入（zip/文件）安装后由宿主加载运行。

当前包含：

- `ai-draw`：AI 绘图
- `ai-once`：AI 一次性响应
- `anime-finder`：以图找番（trace.moe）
- `bookmarks`：网站收藏
- `calculator`：计算器
- `clipboard-history`：剪贴板历史
- `folders`：收藏集
- `memo`：快捷备忘录
- `vscode-workspaces`：VSCode 工作区（收藏目录，一键用 VSCode 打开）
- `web-view`：Web View（新窗口打开网页）

## 插件契约

- 插件契约/Manifest/能力声明：见 [docs/plugins.md](docs/plugins.md)
- 插件源码：`plugins/<pluginId>/`

## v5 App 开发

应用在各自应用根目录内自治声明与构建，宿主仓只负责隔离分支上的开发/打包验证，统一发布与校验由各独立应用仓通过 GitHub Actions 云端发布流程（`eucli-projects/fast-window-release-workflows`）承担：

- 应用声明：应用根目录 `fw-app.json`（身份、展示与运行声明）+ `fw-app.build.json`（构建规则）
- 只读动作清单：应用根目录 `eucli-run.json`（仅登记只读检查动作）
- 标准样板与命令说明：见独立模板仓库 [v5-reference-app-go](https://github.com/eucli-projects/v5-reference-app-go)
- 完整本地可注册目录：`<应用根目录>/dist-app/v5-windows/`
- 本地完整生成：`pnpm --prefix <应用根目录> run build:app` / `pnpm --prefix <应用根目录> run build:app:dev`
- 只替换已存在注册目录里的入口 exe：`pnpm --prefix <应用根目录> run build:app:exe` / `build:app:exe:dev`
- 开发与打包验证：走 `eucli-cf` 隔离分支流水线
- 统一发布与校验：由各独立应用仓的 `.github/workflows/release*.yml`（调用 `eucli-projects/fast-window-release-workflows`）承担

### 宿主快捷命令与 App 服务发现

- **宿主快捷命令**：在应用注册页读取和登记。主页可搜索应用本体及其快捷入口，打开应用或触发快捷命令。
- **App 服务发现与直连**：提供方通过程序包内的 `fw-capabilities.json` 静态声明所实现的协议与版本；宿主在全部受管启动路径统一注入平台服务连接变量，并提供按协议静态发现与按精确目标索取连接信息的接口，业务请求与响应由消费方与提供方直连完成。

详见 [应用服务发现与直连接入说明](docs/service-discovery.md)。

## 命令行控制服务与 FastWindow CLI（`fwin`）

Fast Window 正式版与开发版共用同一套本机回环 HTTP 控制面（默认关闭，可在 **设置 → 常规 → 命令行控制服务** 一键开启并即时生效；分支启动配置 `launch/launch.local.json` 显式指定 `devConsolePort` 时自动按该端口启用并锁定）。

配套命令行工具为独立 Rust 工程 **FastWindow CLI**（命令 `fwin`，源码见 [fastwindow-cli/README.md](fastwindow-cli/README.md)），专注于管理 Fast Window 宿主本身及已注册应用，覆盖应用启停/注册/配置与宿主快捷命令、商店安装更新、服务类应用配置、宿主设置/窗口/更新控制与 CLI 便携配置五大控制域，全面支持 `--json`、语义化退出码、`--*-file -` 标准输入通道、`--dry-run` 与 `fwin guide` 体系指南（不承担应用间业务服务消费）。

开发构建（`FAST_WINDOW_HOST_PROFILE=dev` + debug）另在「设置 → Dev」提供独立 Dev 控制台窗口，与 `fwin` 共享同一套宿主调度事实源。

## 发布（Release）

- **桌面宿主 MSI（默认云端发布）**：发布前先执行 `node scripts/bump-host-version.mjs --bump patch`（或 `--bump minor` / `--bump major` / `--version <x.y.z>`）升版并提交合入 `main`，再手动触发 [`.github/workflows/release-host.yml`](.github/workflows/release-host.yml)（底层调用 `eucli-projects/fast-window-release-workflows/.github/workflows/release-fw-host.yml@main`），自动构建校验 MSI、发布至本仓 GitHub Releases 并更新 `eucli-projects/fast-window-plugins-download` 的 `catalog.json`：

  ```bash
  gh workflow run release-host.yml -f dry_run=true   # 预演构建、校验与模拟发布（不上传、不改索引）
  gh workflow run release-host.yml                   # 正式发布
  ```

  可选本地发布：先用 `pnpm run host:build:msi -- --keep-version` 构建 MSI，再执行：

  ```bash
  node <fast-window-release-workflows>/bin/fw-release.mjs host --core <release-workflows> --repo . --msi .tmp/dist-host/fast-window-<ver>-windows-x64.msi --dry-run
  ```

  正式本地发布去掉 `--dry-run`，需同时配置 `GITHUB_TOKEN`（写入本仓 Release 与 MSI 资产）和 `INDEX_REPO_TOKEN`（更新索引仓 `eucli-projects/fast-window-plugins-download` 的 `catalog.json`）。

- **`fwin` CLI（默认云端发布）**：按 `fastwindow-cli/Cargo.toml` 版本独立发布，手动触发 [`.github/workflows/release-cli.yml`](.github/workflows/release-cli.yml)（底层调用 `eucli-projects/eucli-cli-release-workflows/.github/workflows/release-cli.yml@main`），成品发布至本仓 GitHub Releases 并自动更新 `eucli-projects/eucli-cli-release` 的 `catalog.json`：

  ```bash
  gh workflow run release-cli.yml -f dry_run=true   # 预演构建、打包与离线校验（不上传、不改索引）
  gh workflow run release-cli.yml                   # 正式发布
  ```

  可选本地发布：先用 `cargo build --release --manifest-path fastwindow-cli/Cargo.toml` 编译二进制，再执行：

  ```bash
  node <eucli-cli-release-workflows>/bin/cli-release.mjs --core <release-workflows> --repo . --platform windows-x86_64=fastwindow-cli/target/release/fwin.exe --dry-run
  ```

  正式本地发布去掉 `--dry-run`，需同时配置 `GITHUB_TOKEN`（写入本仓 Release 与资产）和 `INDEX_REPO_TOKEN`（更新索引仓 `eucli-projects/eucli-cli-release` 的 `catalog.json`）。

- **商店应用**：各独立应用仓通过各自 `.github/workflows/release*.yml`（调用 `eucli-projects/fast-window-release-workflows`）完成商店化封装、离线校验与发布。

<!-- edm-dep: package.json @ 00eb096e771d -->
<!-- edm-dep: src-tauri/Cargo.toml @ 6eaa321ec1e6 -->
