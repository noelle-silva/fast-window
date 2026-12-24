> 归属：[Fast Window 总入口](../README.md)

# .dev-tools：开发工具与验证原子

本目录存放仓库级长期开发工具与分支适配器配置，与产品源码分离。这里的命令只读取源码、执行检查或测试，不参与宿主运行时。

## 导航

| 内容 | 干嘛的 | 什么时候必读 |
| --- | --- | --- |
| [dev-preview](dev-preview/README.md) | 本地隔离宿主预览启动器：按预设灌数、自动分配 CDP 与控制端口、支持静默启动与退出自动回收 | 一键拉起本地隔离宿主预览或联调时 |
| [eucli-testdata](eucli-testdata/README.md) | 零依赖宿主测试数据生成器：最小可启动基底、固化应用与宿主偏好、固定种子批量数据、故障样本，主题可自由叠加 | 需要构造宿主配置、应用注册数据或坏包样本时 |
| [common (`localinst`)](common/README.md) | 零依赖仓内自隔离与原生 CDP 共享底座（端口预占、哨兵主目录、工作区污染守卫与 Win32 进程树回收） | 维护或新增隔离验证与界面自动化原子时 |
| [ci-route](ci-route/README.md) | 重型验证默认云端 CI 路由器：将 `verify-all` / `verify-instances` 默认路由到 GitHub Actions 云端 CI 并保留 `*-local` 本机兜底 | 调整默认云端验证路由、防递归守卫或离线单测时 |
| [通用验证原子](general-verification-tools/README.md) | 静态检查、密钥扫描、隔离自检、造数验收、界面与静默宿主实机原子，以及 `eucli-run.json` 薄封装声明 | 执行或调整仓内验证命令时 |
| `adapter.toml`（契约 4） | 供 `eucli-cf` 在开分支时读取，按模板 `launch/launch.example.json` 渲染生成当前分支专用的 `launch/launch.local.json`（不进 Git）。配置项语义见 [launch/README.md](../launch/README.md) | 调整开分支自动生成规则时 |

验证命令统一从仓库根执行；工具只依赖 Node 标准库与本机对应的外部工具链（`pnpm`、`cargo`、`gitleaks`），不进入前端产物。

<!-- edm-dep: .dev-tools/adapter.toml @ c92e12819b26 -->
