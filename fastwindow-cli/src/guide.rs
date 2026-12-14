//! `fwin guide` 多主题体系指南。
//!
//! 严格遵循《CLI 本体设计规范》：`--help` 只管操作手册，`guide` 专管体系理念、
//! 正式版接入配置、AI 代理编排最佳实践与平台职责边界。

use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct GuideTopic {
    pub id: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

pub const TOPICS: [GuideTopic; 4] = [
    GuideTopic {
        id: "overview",
        title: "FastWindow CLI 总体定位与架构",
        summary: "薄 CLI 与宿主控制面双二进制拆离原则，以及五大控制能力域",
        body: "\
# FastWindow CLI (fwin) 总体定位与架构

FastWindow CLI（命令 `fwin`）是 Fast Window 宿主平台的官方独立命令行客户端，专注于管理 Fast Window 宿主本身与已注册应用，同时面向人类使用者与 AI Agent。

## 双二进制拆离原则
- `fwin` 是零 GUI 依赖的薄 HTTP 客户端，只负责解析参数、发往宿主本地控制面并格式化结果；
- 动作语义、应用注册校验、安全覆盖升级与进程生命周期全部留在 Fast Window 宿主侧；
- `fwin` 绝不会在后台隐式拉起宿主：宿主未运行或未开启控制服务时直接返回退出码 4 与明确指引。

## 五大控制能力域
1. `app`：应用启停、状态查询、本地注册/取消注册、修改注册配置与宿主快捷命令管理；
2. `store`：拉取商店目录、检查可更新应用、从商店安装/更新与管理任务进度；
3. `service`：查看服务类应用声明与连接状态，修改并保存服务端口与密钥；
4. `host`：查看宿主目录/环境/设置，调整唤醒热键、焦点模式、开机自启、窗口显隐、Toast 与宿主更新；
5. `config`：管理 `fwin` 自身的便携配置（地址、端口、控制令牌）。",
    },
    GuideTopic {
        id: "setup",
        title: "正式版启用、端口与令牌对齐指南",
        summary: "如何在 Fast Window 正式版或多分支环境下开启控制服务并完成鉴权配置",
        body: "\
# 正式版启用、端口与令牌对齐指南

## 1. 在 Fast Window 正式版开启控制服务
1. 打开 Fast Window → **设置 → 常规 → 命令行控制服务**；
2. 开启「命令行控制服务」开关（即时生效，默认监听 `127.0.0.1:47821`）；
3. 如需防止本机其他程序误操作，可点击「生成令牌」启用持久化令牌鉴权。

## 2. 配置 fwin 连接信息
`fwin` 的配置默认保存在可执行文件同目录 `config.toml`（零工作目录污染），也支持 `--config <路径>` 或环境变量 `FWIN_CONFIG`：
- 核对连通：`fwin ping`
- 修改端口：`fwin config set-port 47821`
- 写入令牌（推荐 stdin 避免历史泄露）：`echo <token> | fwin config set-token --token-file -`
- 临时单次覆盖：`fwin --port 20021 --token <token> app list`

## 3. 多分支隔离开发说明
分支启动配置（`launch/launch.local.json`）中的 `devConsolePort` 会自动启用该实例控制服务并锁定端口，此时宿主设置面板只读展示。用 `fwin --port <端口>` 对齐即可。",
    },
    GuideTopic {
        id: "ai",
        title: "AI Agent 自动化编排最佳实践",
        summary: "稳定机器消费：--json 结构化输出、语义化退出码、stdin 复杂入参与 --dry-run",
        body: "\
# AI Agent 自动化编排最佳实践

## 1. 统一加 `--json` 获取稳定结构
所有命令（含 `ping`、`config`、`guide` 及出错场景）均支持全局 `--json` 选项：
- 成功：`{ \"ok\": true, \"command\": \"...\", \"data\": ... }`
- 失败：`{ \"ok\": false, \"command\": \"...\", \"error\": { \"code\": \"...\", \"message\": \"...\" } }`

## 2. 语义化退出码（0–6）
- `0`：成功
- `1`：通用执行失败（如宿主动作失败或批量操作部分失败）
- `2`：参数、用法或 JSON 校验错误
- `3`：CLI 本地配置文件损坏或不可读写
- `4`：连不上宿主、请求超时或响应畸形
- `5`：鉴权失败（未传或令牌错误，HTTP 401/403）
- `6`：目标不存在、名称歧义或任务冲突（HTTP 404/409）

## 3. 避开 Shell 引号转义陷阱
传递 JSON 载荷、中文多行文本或密钥时，优先使用 `--*-file -` 从标准输入送入：
- `fwin app update venera --patch-file - --dry-run --json`
- `fwin host toast --message-file - --json`

## 4. 变更前先用 `--dry-run` 预演
注册、修改配置、取消注册、商店安装/更新、修改宿主设置等写操作均支持 `--dry-run`，先核对变更前后差异再正式落盘。",
    },
    GuideTopic {
        id: "boundaries",
        title: "平台架构红线与职责边界",
        summary: "宿主管理与业务直连分离、宿主快捷命令独立性、安全覆盖升级",
        body: "\
# 平台架构红线与职责边界

1. **宿主管理与应用间业务服务直连严格分离**：
   - `fwin` 只负责管理 Fast Window 宿主本身与已注册应用（注册、运行态、启停、宿主快捷命令、商店、更新与配置），不承担应用间业务服务消费或业务调用转发；
   - 应用间的业务发现与直连由宿主平台服务协调面和参与直连的受管 App 共同完成，业务请求与响应不经过 `fwin`。
2. **宿主快捷命令独立于业务服务联动**：
   - `fwin app shortcut ...` 管理的是宿主的「快捷命令入口」（含登记列表读写及 `--live` 实时查询宿主快捷命令声明），与跨应用业务服务协议完全独立；
   - 运行中进程与当前注册路径不一致时，宿主会明确反馈冲突而绝不擅自关闭或强杀旧进程。
3. **安全覆盖升级与用户数据保护**：
   - `fwin store update` 会先温和停止运行中的应用、逐文件覆盖程序文件并保留用户数据，失败自动回滚；
   - `fwin host update download` 只负责下载并通过 SHA-256 校验 MSI 安装包，不会静默强杀宿主执行安装。",
    },
];

pub fn list_topics() -> &'static [GuideTopic] {
    &TOPICS
}

pub fn find_topic(id: &str) -> Option<&'static GuideTopic> {
    let needle = id.trim().to_ascii_lowercase();
    TOPICS.iter().find(|topic| topic.id == needle)
}
