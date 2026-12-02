//! `fw-dev`：Fast Window dev 控制台的命令行客户端。
//!
//! 这个 crate 刻意保持纯客户端形态：它只负责把命令行输入翻译成
//! dev 控制台的 HTTP 请求，再把结果渲染成人能读的文字。
//! 动作语义、目标解析、成败判定全部留在宿主一侧，
//! 否则窗口、HTTP 与 CLI 会各自长出一套渐行渐远的规则。

pub mod cli;
pub mod config;
pub mod console;
pub mod render;
