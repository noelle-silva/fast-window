> 归属：[Fast Window 总入口](../README.md)

# FastWindow CLI（`fwin`）

Fast Window 宿主平台的官方独立命令行控制客户端，采用纯薄客户端设计，同时面向人类使用者与 AI 代理。

## 定位与边界

- **职责**：专注于管理 Fast Window 宿主本身与已注册应用（注册信息、运行态、启停、宿主快捷命令、商店、更新与相关配置）；解析命令行参数、通过本机回环 HTTP 调用 Fast Window 控制面，并输出人类可读文本或 `--json` 结构化结果及语义化退出码（0–6）。
- **禁区**：不含 GUI 依赖、不含动作业务语义、不承担应用间业务服务消费与业务调用转发，也绝不在后台隐式拉起宿主；目标解析、注册校验、进程生命周期与安全覆盖升级全部由 Fast Window 宿主承担。

## 启用与核心入口

1. 在 Fast Window 中打开 **设置 → 常规 → 命令行控制服务** 开启服务（默认监听 `127.0.0.1:47821`，可选开启持久化令牌鉴权）。
2. 操作手册与完整子命令清单：`fwin --help`（支持 `fwin help <命令组>`）。
3. 多主题体系指南：`fwin guide`（含 `overview` / `setup` / `ai` / `boundaries`）。

## 配置落点

默认读写与 `fwin.exe` 同目录的 `config.toml`（不污染当前工作目录），支持通过 `fwin config ...` 读写或用 `--config <路径>` / `FWIN_CONFIG` 覆盖。显式配置损坏时直接报错（退出码 `3`），不静默回退。

## 构建、自测与发布

```bash
cargo build --release --manifest-path fastwindow-cli/Cargo.toml   # 产物：fastwindow-cli/target/release/fwin.exe
cargo test --manifest-path fastwindow-cli/Cargo.toml              # 属性测试 + 本地 HTTP 契约测试
gh workflow run release-cli.yml -f dry_run=true                   # 云端预演发布（不上传、不改索引）
gh workflow run release-cli.yml                                   # 云端正式发布（调用 eucli-projects/eucli-cli-release-workflows，更新 eucli-cli-release）
```
