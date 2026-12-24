# Fast Window

一个基于 **Tauri v2 + React + Vite** 的桌面宿主平台：管理并联动多个 v5 应用（桌面类 / 服务类），兼容旧版插件运行。

面向使用者安装：请直接从 [Releases](https://github.com/eucli-projects/fast-window/releases) 下载并运行安装包/可执行文件。

## 场景速查（先用现成工具，不另起炉灶）

- **本地看宿主效果 / 联调**：用 [dev-preview](.dev-tools/dev-preview/README.md) 一键拉起隔离桌面宿主实例（自动灌数、分配 CDP 与控制端口、支持静默模式），不散装起进程。
- **造宿主测试数据**：优先用 [eucli-testdata](.dev-tools/eucli-testdata/README.md) 生成最小基底、展示集、压力集或故障样本，缺场景往生成器里补，不手拼假配置。
- **命令行控制宿主与应用**：用独立 Rust CLI [FastWindow CLI (`fwin`)](fastwindow-cli/README.md) 管理已注册应用、快捷命令、商店与宿主设置。
- **改动验收**：统一走 `eucli-run.json` 动作（轻检跑本机 `verify-static` / `verify-unit` / `verify-fast`，重型真机 `verify-instances` / `verify-all` 默认经 [ci-route](.dev-tools/ci-route/README.md) 走云端 CI）。

## 完整总目录

### 一、平台架构、开发、配置与 CLI（[架构与专题文档](docs/README.md)）

| 章节 | 干嘛的 | 什么时候翻阅 |
| --- | --- | --- |
| [开发、构建与自动化验证](docs/development.md) | 环境要求、本地启动、MSI 构建、静态门禁、全量验证矩阵与云端 CI 协作流 | 初次接手、本地开发、跑验证或提 PR 时 |
| [平台架构与运行语义](docs/platform-architecture.md) | v5 三层侧车架构、双模式运行、窗口快捷键「先找回再收起」与升级约定 | 开发或接入 v5 App、修改宿主窗口/进程控制时 |
| [应用服务发现与直连接入](docs/service-discovery.md) | `fw-capabilities.json` 静态声明、`FW_HOST_SERVICE_*` 注入、发现/连接接口与错误码 | 接入服务提供方/消费方或修改平台发现协议时 |
| [旧版插件契约 (`plugins.md`)](docs/plugins.md) | 旧版 iframe 插件 Manifest、能力声明、沙箱约束与目录兼容说明（仅作参考兼容） | 排查或本地导入旧版参考插件（`plugins/`）时 |
| [Tauri Proxy Gateway 设计](docs/tauri-proxy-gateway.md) | 旧版插件安检门与转发网关（iframe 沙箱）架构与安全边界设计 | 维护旧版插件代理网关与权限控制时 |
| [FastWindow CLI (`fwin`)](fastwindow-cli/README.md) | 官方独立 Rust 命令行控制客户端的五大控制域、退出码、便携配置与构建 | 通过命令行或 AI 代理管理宿主与应用时 |
| [启动配置 (`launch/`)](launch/README.md) | 同机多实例隔离标识、数据目录、控制端口与 CF 分支启动配置 | 本机多开宿主、配置端口或隔离数据目录时 |

### 二、本地预览、造数与共享底座（[开发工具区](.dev-tools/README.md)）

| 工具 | 干嘛的 | 什么时候翻阅 |
| --- | --- | --- |
| [dev-preview](.dev-tools/dev-preview/README.md) | 本地隔离宿主预览启动器：自动灌数、分配 CDP 与控制端口、支持静默启动与退出回收 | 一键拉起本地隔离宿主预览或联调时 |
| [eucli-testdata](.dev-tools/eucli-testdata/README.md) | 零依赖宿主测试数据生成器：最小基底、应用与偏好展示集、批量压力集与故障样本 | 需要铺设可复现宿主配置与注册样本时 |
| [common (`localinst`)](.dev-tools/common/README.md) | 零依赖仓内自隔离与原生 CDP 共享底座（端口、哨兵主目录、工作区守卫与进程回收） | 维护或新增隔离验证与界面自动化原子时 |
| [ci-route](.dev-tools/ci-route/README.md) | 重型验证默认云端 CI 路由器（自动接管/触发云端，保留 `*-local` 本机兜底） | 理解或排查 `verify-all` / `verify-instances` 路由行为时 |

### 三、自动化验证工具（[通用验证原子](.dev-tools/general-verification-tools/README.md)）

| 验证原子 | 干嘛的 | 覆盖边界 |
| --- | --- | --- |
| [verify-static-lint](.dev-tools/general-verification-tools/verify-static-lint/README.md) | 统一静态检查 | `tsc` / ESLint、`src-tauri` 与 `fastwindow-cli` 双 Rust crate `clippy` 与 `--rust-test` |
| [verify-secret-scan](.dev-tools/general-verification-tools/verify-secret-scan/README.md) | 静态密钥扫描 | 工作区、暂存区与全量历史 `gitleaks` 扫描 |
| [verify-doc-check](.dev-tools/general-verification-tools/verify-doc-check/README.md) | 静态文档体检 | 死链、野文档、根目录一跳直达硬门禁与锚点 `edm` 体检 |
| [verify-isolation](.dev-tools/general-verification-tools/verify-isolation/README.md) | 宿主完整自隔离自检器（真机） | 双宿主并发隔离、目录锁、控制端口冲突、参数优先级与停机清零 |
| [verify-testdata](.dev-tools/general-verification-tools/verify-testdata/README.md) | 造数器真机端到端验收（真机） | 生成器契约自检、真实宿主装载展示与故障样本负向拒收 |
| [verify-ui-light](.dev-tools/general-verification-tools/verify-ui-light/README.md) | 轻量界面直连档（真机） | 隔离 Vite + 无头浏览器原生 CDP 验证主页搜索、设置、商店与注册视图 |
| [verify-ui-property](.dev-tools/general-verification-tools/verify-ui-property/README.md) | 固定种子 UI 状态机探索（真机） | 固定种子随机界面切换探索、根容器非空与零控制台/页面报错核验 |
| [verify-host-silent](.dev-tools/general-verification-tools/verify-host-silent/README.md) | 真实静默桌面宿主实机档（真机） | 真实 `fast-window.exe` 零可见窗口、WebView2 CDP 与 `fwin` 注册闭环 |
| [verify-service-discovery](.dev-tools/general-verification-tools/verify-service-discovery/README.md) | 服务发现与直连端到端验收（真机） | 真实宿主 + 模拟提供方/消费方覆盖发现、隔离、精确连接、3 秒超时与快捷命令 |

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
<!-- edm-dep: eucli-run.json @ fa77c7946170 -->
