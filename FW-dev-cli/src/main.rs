//! `fw-dev` 入口：解析参数、读自己的配置、执行、按结果设置退出码。
//!
//! 退出码口径：0 成功，1 失败（含参数错误与连不上）。
//! 这样批量脚本可以直接用 `&&` 串起来。

use fw_dev_cli::cli;
use fw_dev_cli::config::{self, ConfigFile};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let invocation = match cli::parse(&args) {
        Ok(invocation) => invocation,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };

    let file_config = match config::config_path() {
        Some(path) => match config::load(&path) {
            Ok(loaded) => loaded,
            Err(message) => {
                // 配置坏了就直说，不要静默退回默认值——那会让人以为是端口配错了。
                eprintln!("{message}");
                std::process::exit(1);
            }
        },
        None => ConfigFile::default(),
    };

    let rendered = cli::execute(&invocation, &file_config);
    if rendered.exit_code == 0 {
        println!("{}", rendered.text);
    } else {
        eprintln!("{}", rendered.text);
    }
    std::process::exit(rendered.exit_code);
}
