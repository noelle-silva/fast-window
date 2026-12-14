# Fast Window

一个基于 **Tauri v2 + React + Vite** 的桌面宿主平台：管理并联动多个 v5 应用（桌面类 / 服务类），兼容旧版插件运行。

## 文档导读

| 文档 / 模块 | 职责 | 何时必读 |
|---|---|---|
| [docs/README.md](docs/README.md) | 架构与专题文档总入口（开发与验证、侧车与双模架构、服务发现与直连接入、旧版插件与代理网关） | 理解平台整体设计、接入 v5 App 或修改服务发现/插件边界时 |
| [.dev-tools/README.md](.dev-tools/README.md) | 开发工具与通用验证原子（静态检查、密钥扫描、分支适配器） | 执行提交前自检或调整仓内验证命令时 |
| [launch/README.md](launch/README.md) | 多实例与 CF 分支隔离启动配置（`launch.local.json`） | 配置多开端口、隔离数据目录或对接 Dev 控制台时 |

## 环境要求

- Node.js（建议 18+）
- pnpm 11.22.0（版本已在 `package.json` 的 `packageManager` 字段固定，启用 Corepack 或直接安装同版本即可）
- Rust stable + Cargo
- Windows 开发：需要 MSVC 工具链（Visual Studio Build Tools）
- Tauri v2 相关依赖：由 `@tauri-apps/cli` 驱动（通过脚本调用）

## 安装

面向使用者安装：请直接从 Release 下载并运行安装包/可执行文件：

- [Releases](https://github.com/noelle-silva/fast-window/releases)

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

- `pnpm run tauri -- build ...` 会构建宿主本体（不再随包预置任何插件）。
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

构建 Windows 安装包（MSI）：

```bash
pnpm run tauri -- build -b msi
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

构建桌面安装包/可执行文件（Tauri Build）：

```bash
pnpm run tauri -- build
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

应用在各自应用根目录内自治声明与构建，宿主仓只负责隔离分支上的开发/打包验证，统一发布与校验由外部 `fw-release-protocol` 体系承担：

- 应用声明：应用根目录 `fw-app.json`（身份、展示与运行声明）+ `fw-app.build.json`（构建规则）
- 只读动作清单：应用根目录 `eucli-run.json`（仅登记只读检查动作）
- 标准样板与命令说明：见独立模板仓库 [v5-reference-app-go](https://github.com/noelle-silva/v5-reference-app-go)
- 完整本地可注册目录：`<应用根目录>/dist-app/v5-windows/`
- 本地完整生成：`pnpm --prefix <应用根目录> run build:app` / `pnpm --prefix <应用根目录> run build:app:dev`
- 只替换已存在注册目录里的入口 exe：`pnpm --prefix <应用根目录> run build:app:exe` / `build:app:exe:dev`
- 开发与打包验证：走 `eucli-cf` 隔离分支流水线
- 统一发布与校验：由外部 `fw-release-protocol` 承担

### 宿主快捷命令与 App 服务发现

- **宿主快捷命令**：在应用注册页读取和登记。主页可搜索应用本体及其快捷入口，打开应用或触发快捷命令。
- **App 服务发现与直连**：提供方通过程序包内的 `fw-capabilities.json` 静态声明所实现的协议与版本；宿主在全部受管启动路径统一注入平台服务连接变量，并提供按协议静态发现与按精确目标索取连接信息的接口，业务请求与响应由消费方与提供方直连完成。

详见 [应用服务发现与直连接入说明](docs/service-discovery.md)。

## Dev 控制台与 fw-dev 命令行

dev 宿主（`FAST_WINDOW_HOST_PROFILE=dev` + debug 构建）会额外开放两样东西：

- **Dev 控制台窗口**：设置 → Dev → 打开 Dev 控制台，输入短命令调度宿主下的应用。
- **本地脚本入口**：`127.0.0.1:47821`，同一套动作的 HTTP 入口。

两条入口共用 `host_actions` 这一份调度事实源，动作语义只在一处定义。

### 端口可配置

端口默认 `47821`，两侧各自持有一份配置、互不读取：

- 宿主侧：设置 → Dev → 脚本入口端口，保存后**重启宿主**生效。
- CLI 侧：`fw-dev config set-port <端口>`，或单次用 `--port <端口>`。

改了一侧后把另一侧设成同一个值即可连通。端口被占用时宿主启动失败并如实报错，不会静默换端口——脚本需要一个确定的地址。

分支开发时，宿主侧的端口还可以由 `launch/launch.local.json` 的 `devConsolePort` 指定：这一项由 `eucli-cf` 开分支时分配，优先级高于面板里的设置，面板会锁定输入并说明来源。这样多个分支同时跑时，各自的 Dev 控制台端口互不重复。详见 [launch/README.md](launch/README.md)。

**因此开发分支通常连不上默认端口**：先用 `fw-dev --port <该分支的 devConsolePort>` 或 `fw-dev config set-port <该值>` 对齐。`fw-dev` 不读那份文件，只认自己的 `config.toml` 与命令行参数。

### fw-dev 命令行

`FW-dev-cli/` 是纯客户端，只把输入翻译成 HTTP 请求，不含任何动作语义。它是独立的 Rust 工程，与宿主分开构建：

```bash
cargo build --release --manifest-path FW-dev-cli/Cargo.toml   # 产物：FW-dev-cli/target/release/fw-dev.exe
cargo test --manifest-path FW-dev-cli/Cargo.toml              # 单元测试 + 本地 HTTP 契约测试
```

常用命令：

```bash
fw-dev health                  # 宿主是否在线
fw-dev apps                    # 已注册应用与运行态
fw-dev stop venera             # 温和停止
fw-dev kill venera             # 强制停止
fw-dev register <exe 路径>      # 注册一个已安装应用
fw-dev config show             # 查看当前端口配置
fw-dev config set-port 50001   # 改 CLI 自己的端口
```

`register` 的目标是**已安装应用的入口 exe**：宿主会向上找到该应用的 `fw-app.json`，校验身份与 `windowsExecutable` 后写入注册表。它既能从 CLI 调用，也能直接从 Dev 控制台或 `curl` 走 HTTP：

```bash
curl -X POST http://127.0.0.1:47821/actions \
  -H "Content-Type: application/json" \
  -d '{"action":"register","target":"D:\\apps\\venera\\venera.exe"}'
```

### 发布 fw-dev

`fw-dev` 不随宿主出包，单独发布到 `eucli-cli-release`。版本号即发布依据：要发新版本就先改 `FW-dev-cli/Cargo.toml` 的 `version`，脚本不替你决定版本。

```bash
pnpm run fw-dev:release:dry   # 编译、打包、预演发布（不上传、不改索引）
pnpm run fw-dev:release       # 真发
```

脚本只做工程内那部分——读版本、编译、把产物摆成 zip + exe + SHA256SUMS 三个资产；上传与索引维护交给 `eucli-release`，它自己算哈希并保证「资产与索引」一起成立。产物名与索引里的既有条目同构（如 `fw-dev-v0.1.1-win32-x64.zip`）。

前置条件是 `eucli-release` 可用且 target `eucli-cli` 已配置，脚本会先检查再动手。

<!-- edm-dep: package.json @ 87d5a279b1cb -->
<!-- edm-dep: src-tauri/Cargo.toml @ 87d5a279b1cb -->
