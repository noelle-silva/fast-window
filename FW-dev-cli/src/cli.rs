//! 命令行解析与执行编排。
//!
//! 参数语法刻意贴着手敲习惯走：`fw-dev stop venera`、`fw-dev register <exe>`。
//! 动作词表与宿主 `host_actions::command` 同源，但这里不做任何语义判断——
//! 目标解析（前缀、歧义、保留字）一律交给宿主，CLI 只负责原样送过去。

use serde_json::{json, Value};

use crate::config::{ConfigFile, EndpointOverride};
use crate::console::{Client, CallError};
use crate::render::{self, Rendered};

/// 走 `POST /actions` 的动作词。
///
/// `list` 不在其中：它读的是 `GET /apps`，返回的字段比动作响应更适合直接展示。
const ACTIONS: [&str; 8] = [
    "stop",
    "kill",
    "start",
    "restart",
    "status",
    "folder",
    "info",
    "env",
];

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// 查询宿主是否在线。
    Health,
    /// 查看已注册应用与运行态。
    Apps,
    /// 把一次宿主动作发出去。
    Action {
        /// 提交给宿主的动作名（camelCase）。
        action: String,
        /// 目标原样透传；空串表示不指定目标（查询类与宿主级动作适用）。
        target: String,
        /// 便于回显：用户实际敲的动作词。
        label: String,
    },
    /// 查看当前生效的地址配置。
    ConfigShow,
    /// 写入 CLI 自己的端口配置。
    ConfigSet { port: u16 },
    /// 打印版本号。
    Version,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    pub endpoint: EndpointOverride,
}

/// 解析失败时给出一句话原因，不做任何猜测性补救。
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    let mut endpoint = EndpointOverride::default();
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--port" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--port 后面需要跟一个端口号".to_string())?;
                endpoint.port = Some(parse_port(value)?);
                index += 2;
            }
            "--host" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--host 后面需要跟一个 IP 地址".to_string())?;
                endpoint.host = Some(value.clone());
                index += 2;
            }
            "-h" | "--help" => return Err(help_text()),
            "-V" | "--version" => {
                return Ok(Invocation {
                    command: Command::Version,
                    endpoint,
                })
            }
            flag if flag.starts_with('-') && flag != "-" => {
                return Err(format!("不认识的参数「{flag}」\n\n{}", help_text()))
            }
            _ => {
                positional.push(arg.clone());
                index += 1;
            }
        }
    }

    let command = build_command(&positional)?;
    Ok(Invocation { command, endpoint })
}

fn build_command(positional: &[String]) -> Result<Command, String> {
    let Some(head) = positional.first() else {
        return Err(help_text());
    };

    match head.as_str() {
        "health" | "ping" => expect_no_target(positional, Command::Health),
        "version" => expect_no_target(positional, Command::Version),
        "apps" | "list" => match positional.len() {
            // `list` 既可作 CLIB 自带的应用清单，也是宿主动作词；
            // 这里统一走 /apps：它本来就返回全部注册应用与运行态。
            1 => Ok(Command::Apps),
            _ => Err(format!(
                "{} 不需要目标，查看已注册应用直接敲 apps",
                head
            )),
        },
        "config" => parse_config(positional),
        action if ACTIONS.contains(&action) => Ok(Command::Action {
            action: host_action_name(action)?,
            target: positional.get(1).cloned().unwrap_or_default(),
            label: (*action).to_string(),
        }),
        "register" => {
            let target = positional
                .get(1)
                .ok_or_else(|| "register 需要应用的可执行文件路径".to_string())?
                .clone();
            Ok(Command::Action {
                action: "register".to_string(),
                target,
                label: "register".to_string(),
            })
        }
        other => Err(format!(
            "不认识的动作「{other}」\n\n{}",
            help_text()
        )),
    }
}

fn parse_config(positional: &[String]) -> Result<Command, String> {
    match positional.get(1).map(String::as_str) {
        None | Some("show") => Ok(Command::ConfigShow),
        Some("set-port") => {
            let value = positional
                .get(2)
                .ok_or_else(|| "config set-port 需要端口号".to_string())?;
            Ok(Command::ConfigSet {
                port: parse_port(value)?,
            })
        }
        Some(other) => Err(format!(
            "不认识的 config 子命令「{other}」，可用：show / set-port"
        )),
    }
}

fn expect_no_target(positional: &[String], command: Command) -> Result<Command, String> {
    if positional.len() > 1 {
        return Err(format!("{} 不需要目标", positional[0]));
    }
    Ok(command)
}

/// 短动作词到宿主契约动作名的映射。只做名字翻译，不含语义。
fn host_action_name(action: &str) -> Result<String, String> {
    let name = match action {
        "stop" => "stop",
        "kill" => "forceStop",
        "start" => "start",
        "restart" => "restart",
        "status" => "status",
        "folder" => "folder",
        "info" => "info",
        "env" => "env",
        other => return Err(format!("不认识的动作「{other}」")),
    };
    Ok(name.to_string())
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port: u16 = raw
        .trim()
        .parse()
        .map_err(|_| format!("「{raw}」不是合法端口号"))?;
    if port < crate::config::MIN_PORT {
        return Err(format!(
            "端口 {port} 不可用：dev 控制台端口必须不小于 {}",
            crate::config::MIN_PORT
        ));
    }
    Ok(port)
}

/// 执行一次解析后的调用，返回可直接打印的文本与退出码。
pub fn execute(invocation: &Invocation, file_config: &ConfigFile) -> Rendered {
    let endpoint = match invocation.endpoint.resolve(file_config) {
        Ok(endpoint) => endpoint,
        Err(message) => return Rendered::failed(message),
    };
    let client = Client::new(endpoint);

    match &invocation.command {
        Command::Health => call(&client.get_json::<Value>("/health"), render::health),
        Command::Apps => call(&client.get_json::<Value>("/apps"), render::apps),
        Command::Action {
            action,
            target,
            label,
        } => {
            let body = json!({ "action": action, "target": target });
            let rendered = call(&client.post_json::<_, Value>("/actions", &body), render::action);
            // 宿主的错误响应不含 action 字段：批量脚本的日志里要能看出这一条是哪个动作发出来的。
            rendered.with_context(label)
        }
        Command::ConfigShow => Rendered::ok(format!(
            "当前配置\n  地址     {}\n  端口     {}\n  配置文件 {}",
            client.endpoint().base_url(),
            client.endpoint().port(),
            crate::config::config_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(无法定位可执行文件目录)".to_string())
        )),
        // 写盘动作不走 HTTP：改的是 CLI 自己那份配置，与宿主无关。
        Command::ConfigSet { port } => write_port_config(file_config, *port),
        Command::Version => Rendered::ok(format!("fw-dev {}", env!("CARGO_PKG_VERSION"))),
    }
}

fn write_port_config(file_config: &ConfigFile, port: u16) -> Rendered {
    let Some(path) = crate::config::config_path() else {
        return Rendered::failed("无法定位可执行文件目录，未能写入配置".to_string());
    };
    let updated = ConfigFile {
        host: file_config.host.clone(),
        port: Some(port),
    };
    if let Err(message) = crate::config::save(&path, &updated) {
        return Rendered::failed(message);
    }
    Rendered::ok(format!(
        "已写入端口 {port}\n  配置文件 {}\n  宿主端口需自行设为同一个值才会连通。",
        path.display()
    ))
}

/// 统一处理调用结果：连不上时补一句可操作提示。
fn call(
    result: &Result<Value, CallError>,
    renderer: impl Fn(&Value) -> Rendered,
) -> Rendered {
    match result {
        Ok(value) => renderer(value),
        Err(error) if error.is_unreachable() => Rendered::failed(format!(
            "{}\n\n检查三件事：\n  1. 宿主是否为 dev 构建并在运行；\n  2. 分支的 Dev 控制台端口：看工作树根目录 launch/launch.local.json 的 devConsolePort；\n  3. 用 fw-dev --port <端口> 或 fw-dev config set-port <端口> 对齐该值。",
            error.message()
        )),
        Err(error) => Rendered::failed(error.message()),
    }
}

pub fn help_text() -> String {
    [
        "fw-dev — Fast Window dev 控制台命令行",
        "",
        "用法",
        "  fw-dev <动作> [目标] [--port <端口>] [--host <IP>]",
        "  fw-dev health",
        "  fw-dev apps",
        "  fw-dev config show",
        "  fw-dev config set-port <端口>",
        "",
        "动作",
        "  stop <应用>        温和停止",
        "  kill <应用>        强制停止",
        "  start <应用>       启动或唤到前台",
        "  restart <应用>     先停后启",
        "  status [应用]      查运行状态",
        "  list               列出全部注册应用",
        "  folder <应用>      打开应用所在目录",
        "  info <应用>        查看路径、版本与类型",
        "  env                查看宿主注入的平台服务变量",
        "  register <exe>     注册一个已安装应用",
        "",
        "端口",
        "  默认 47821，但开发分支通常不用这个默认值。",
        "  分支的 Dev 控制台端口在开分支时由开发系统分配，写在工作树根目录的",
        "  launch/launch.local.json 里，字段名 devConsolePort。",
        "  连不上时先看那个字段，再用 --port <端口> 或 config set-port <端口> 对齐。",
        "  CLI 不读该文件：它只认自己的 config.toml 与命令行参数。",
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(input: &[&str]) -> Vec<String> {
        input.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parses_stop_with_target() {
        let invocation = parse(&args(&["stop", "venera"])).expect("parse");
        assert_eq!(
            invocation.command,
            Command::Action {
                action: "stop".to_string(),
                target: "venera".to_string(),
                label: "stop".to_string(),
            }
        );
    }

    #[test]
    fn kill_maps_to_force_stop() {
        let invocation = parse(&args(&["kill", "venera"])).expect("parse");
        match invocation.command {
            Command::Action { action, .. } => assert_eq!(action, "forceStop"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn register_accepts_path_with_spaces() {
        let invocation =
            parse(&args(&["register", r"C:\Program Files\Venera\venera.exe"])).expect("parse");
        match invocation.command {
            Command::Action { action, target, .. } => {
                assert_eq!(action, "register");
                assert_eq!(target, r"C:\Program Files\Venera\venera.exe");
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn port_flag_overrides_endpoint() {
        let invocation = parse(&args(&["health", "--port", "50001"])).expect("parse");
        assert_eq!(invocation.endpoint.port, Some(50001));
    }

    #[test]
    fn invalid_port_is_rejected_with_reason() {
        let error = parse(&args(&["health", "--port", "80"])).unwrap_err();
        assert!(error.contains("不可用"));
    }

    #[test]
    fn non_numeric_port_is_rejected() {
        let error = parse(&args(&["health", "--port", "abc"])).unwrap_err();
        assert!(error.contains("不是合法端口号"));
    }

    #[test]
    fn missing_port_value_is_reported() {
        let error = parse(&args(&["health", "--port"])).unwrap_err();
        assert!(error.contains("--port 后面需要跟一个端口号"));
    }

    #[test]
    fn unknown_flag_is_rejected() {
        let error = parse(&args(&["health", "--verbose"])).unwrap_err();
        assert!(error.contains("不认识的参数"));
    }

    #[test]
    fn empty_input_prints_help() {
        let error = parse(&args(&[])).unwrap_err();
        assert!(error.contains("fw-dev"));
        assert!(error.contains("用法"));
    }

    #[test]
    fn help_points_at_the_branch_launch_config_for_the_port() {
        // 分支端口由开分支时分配，默认值通常对不上：
        // 帮助必须告诉使用者去哪儿看真实端口，否则连不上时只能瞎猜。
        let help = help_text();
        assert!(help.contains("launch/launch.local.json"));
        assert!(help.contains("devConsolePort"));
        assert!(help.contains("--port"));
    }

    #[test]
    fn config_set_port_is_parsed() {
        let invocation = parse(&args(&["config", "set-port", "50001"])).expect("parse");
        assert_eq!(invocation.command, Command::ConfigSet { port: 50001 });
    }

    #[test]
    fn config_without_subcommand_shows_config() {
        let invocation = parse(&args(&["config"])).expect("parse");
        assert_eq!(invocation.command, Command::ConfigShow);
    }

    #[test]
    fn unknown_action_is_rejected() {
        let error = parse(&args(&["explode"])).unwrap_err();
        assert!(error.contains("不认识的动作"));
        let legacy = parse(&args(&["capability", "venera"])).unwrap_err();
        assert!(legacy.contains("不认识的动作"));
    }

    #[test]
    fn host_action_names_cover_every_short_word() {
        // 短词表与映射必须保持一一对应，避免出现「能解析但映射不到契约」的死角。
        for action in ACTIONS {
            let mapped = host_action_name(action).expect("every listed action must map");
            assert!(!mapped.is_empty());
        }
        assert!(host_action_name("not-an-action").is_err());
    }
}
