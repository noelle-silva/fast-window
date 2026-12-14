//! `fwin`（FastWindow CLI）二进制入口：解析参数、读取便携配置、执行并输出语义化退出码。

use fastwindow_cli::cli;
use fastwindow_cli::config::ConfigSource;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let invocation = match cli::parse(&args) {
        Ok(invocation) => invocation,
        Err(error) => {
            let rendered = cli::render_parse_error(&error);
            if error.json {
                println!("{}", rendered.text);
            } else {
                eprintln!("{}", rendered.text);
            }
            std::process::exit(rendered.exit_code);
        }
    };

    let config_source = ConfigSource::resolve_from_runtime(invocation.global.config_path.clone());
    let mut stdin = std::io::stdin();
    let rendered = cli::execute(&invocation, &config_source, &mut stdin);

    if rendered.exit_code == 0 || invocation.global.json {
        println!("{}", rendered.text);
    } else {
        eprintln!("{}", rendered.text);
    }
    std::process::exit(rendered.exit_code);
}
