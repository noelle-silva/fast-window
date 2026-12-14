//! `fastwindow-cli`（可执行命令 `fwin`）：Fast Window 宿主平台的官方命令行控制客户端。
//!
//! 严格保持薄客户端形态：零 GUI 依赖，只做参数解析、HTTP 控制面调用与人机双模输出渲染。
//! 动作语义、目标解析、安全覆盖升级与生命周期管理全部留在 Fast Window 宿主侧。

pub mod cli;
pub mod cli_exec;
pub mod cli_parse;
pub mod config;
pub mod console;
pub mod exit_code;
pub mod guide;
pub mod render;
