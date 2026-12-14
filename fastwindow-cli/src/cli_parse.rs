//! FastWindow CLI (`fwin`) 命令行参数解析器。
//!
//! 职责单一：先提取全局选项（任意位置有效），再按命令组分发到专注子解析函数，
//! 保持低认知复杂度与清晰错误提示。

use std::path::PathBuf;

use crate::cli::{AppUpdateFields, Command, GlobalOptions, Invocation, ParseFailure, TextInput};
use crate::config::MIN_PORT;
use crate::exit_code;

const LEGACY_ACTIONS: [&str; 8] = [
    "stop",
    "kill",
    "start",
    "restart",
    "status",
    "folder",
    "info",
    "capability",
];

struct ExtractedArgs {
    global: GlobalOptions,
    rest: Vec<String>,
    help_requested: bool,
    version_requested: bool,
}

pub fn parse(args: &[String]) -> Result<Invocation, ParseFailure> {
    let extracted = extract_global_options(args)?;
    let global = extracted.global;

    if extracted.version_requested {
        return Ok(Invocation {
            command: Command::Version,
            global,
        });
    }
    if extracted.help_requested {
        let topic = extracted.rest.first().cloned();
        return Ok(Invocation {
            command: Command::Help(topic),
            global,
        });
    }
    let Some(head) = extracted.rest.first().map(String::as_str) else {
        return Ok(Invocation {
            command: Command::Help(None),
            global,
        });
    };

    let command = dispatch_command(head, &extracted.rest[1..], global.json)?;
    Ok(Invocation { command, global })
}

fn extract_global_options(args: &[String]) -> Result<ExtractedArgs, ParseFailure> {
    let json_present = args.iter().any(|a| a == "--json");
    let mut global = GlobalOptions {
        json: json_present,
        ..GlobalOptions::default()
    };
    let mut rest = Vec::with_capacity(args.len());
    let mut help_requested = false;
    let mut version_requested = false;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--json" => {
                global.json = true;
                i += 1;
            }
            "-h" | "--help" => {
                help_requested = true;
                i += 1;
            }
            "-V" | "--version" => {
                version_requested = true;
                i += 1;
            }
            "--port" => {
                let raw = next_value(args, i, "--port", json_present)?;
                if is_subcommand_port(&rest) {
                    rest.push(args[i].clone());
                    rest.push(raw.to_string());
                } else {
                    global.endpoint.port = Some(parse_port(raw, json_present)?);
                }
                i += 2;
            }
            "--host" => {
                let raw = next_value(args, i, "--host", json_present)?;
                global.endpoint.host = Some(raw.to_string());
                i += 2;
            }
            "--token" => {
                let raw = next_value(args, i, "--token", json_present)?;
                global.endpoint.token = Some(raw.to_string());
                i += 2;
            }
            "--config" => {
                let raw = next_value(args, i, "--config", json_present)?;
                if raw.trim().is_empty() {
                    return Err(usage_err("--config 路径不能为空", json_present));
                }
                global.config_path = Some(PathBuf::from(raw));
                i += 2;
            }
            "--timeout-ms" => {
                let raw = next_value(args, i, "--timeout-ms", json_present)?;
                let ms: u64 = raw
                    .trim()
                    .parse()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| usage_err("--timeout-ms 必须是正整数毫秒", json_present))?;
                global.endpoint.timeout_ms = Some(ms);
                i += 2;
            }
            _ => {
                rest.push(args[i].clone());
                i += 1;
            }
        }
    }

    Ok(ExtractedArgs {
        global,
        rest,
        help_requested,
        version_requested,
    })
}

/// `fwin service set <app> --port <p>` 中的 `--port` 是子命令业务参数而非宿主连接端口。
fn is_subcommand_port(prior: &[String]) -> bool {
    prior.len() >= 2
        && prior[0] == "service"
        && prior[1] == "set"
        && !prior.iter().any(|item| item == "--port")
}

fn dispatch_command(head: &str, tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    match head {
        "help" => Ok(Command::Help(tail.first().cloned())),
        "version" => {
            expect_empty(tail, "version", json)?;
            Ok(Command::Version)
        }
        "ping" | "health" => {
            expect_empty(tail, head, json)?;
            Ok(Command::Health)
        }
        "guide" => parse_guide(tail, json),
        "apps" | "list" => {
            expect_empty(tail, head, json)?;
            Ok(Command::Apps)
        }
        "env" => {
            expect_empty(tail, "env", json)?;
            Ok(Command::HostEnv)
        }
        "register" => parse_app_register(tail, json),
        "config" => parse_config(tail, json),
        "app" => parse_app(tail, json),
        "store" => parse_store(tail, json),
        "service" => parse_service(tail, json),
        "cap" | "capability" => parse_cap_or_legacy(head, tail, json),
        "host" => parse_host(tail, json),
        action if LEGACY_ACTIONS.contains(&action) => parse_legacy_action(action, tail, json),
        other if other.starts_with('-') => Err(usage_err(format!("不认识的参数「{other}」"), json)),
        other => Err(usage_err(
            format!("不认识的命令「{other}」，请运行 fwin --help 查看命令清单"),
            json,
        )),
    }
}

fn parse_guide(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    if tail.len() > 1 {
        return Err(usage_err("guide 最多接受一个主题名，例如 fwin guide ai", json));
    }
    if let Some(arg) = tail.first() {
        if arg.starts_with('-') {
            return Err(usage_err(format!("guide 不支持参数「{arg}」"), json));
        }
    }
    Ok(Command::Guide {
        topic: tail.first().cloned(),
    })
}

fn parse_legacy_action(action: &str, tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    if tail.len() > 1 {
        return Err(usage_err(format!("{action} 最多接受一个目标参数"), json));
    }
    let target = tail.first().cloned().unwrap_or_default();
    if target.starts_with('-') && target != "--all" {
        return Err(usage_err(format!("不认识的参数「{target}」"), json));
    }
    Ok(Command::Action {
        action: map_host_action(action).to_string(),
        target,
        label: action.to_string(),
    })
}

fn map_host_action(action: &str) -> &'static str {
    match action {
        "kill" => "forceStop",
        "stop" => "stop",
        "start" => "start",
        "restart" => "restart",
        "status" => "status",
        "folder" => "folder",
        "info" => "info",
        "capability" => "capability",
        _ => "status",
    }
}

fn parse_config(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let sub = tail.first().map(String::as_str).unwrap_or("show");
    match sub {
        "show" => {
            expect_empty(tail.get(1..).unwrap_or(&[]), "config show", json)?;
            Ok(Command::ConfigShow)
        }
        "set-port" => {
            let raw = tail
                .get(1)
                .ok_or_else(|| usage_err("config set-port 需要端口号", json))?;
            expect_empty(tail.get(2..).unwrap_or(&[]), "config set-port", json)?;
            Ok(Command::ConfigSetPort {
                port: parse_port(raw, json)?,
            })
        }
        "set-host" => {
            let host = tail
                .get(1)
                .ok_or_else(|| usage_err("config set-host 需要 IP 地址", json))?
                .clone();
            expect_empty(tail.get(2..).unwrap_or(&[]), "config set-host", json)?;
            Ok(Command::ConfigSetHost { host })
        }
        "set-token" => parse_config_set_token(tail.get(1..).unwrap_or(&[]), json),
        "clear-token" => {
            expect_empty(tail.get(1..).unwrap_or(&[]), "config clear-token", json)?;
            Ok(Command::ConfigClearToken)
        }
        "reset" => {
            expect_empty(tail.get(1..).unwrap_or(&[]), "config reset", json)?;
            Ok(Command::ConfigReset)
        }
        other => Err(usage_err(
            format!("不认识的 config 子命令「{other}」，可用：show / set-port / set-host / set-token / clear-token / reset"),
            json,
        )),
    }
}

fn parse_config_set_token(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut file: Option<String> = None;
    let mut inline: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--token-file" => {
                file = Some(next_value(args, i, "--token-file", json)?.to_string());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("config set-token 不支持参数「{flag}」"), json));
            }
            val => {
                if inline.is_some() {
                    return Err(usage_err("config set-token 只能提供一个令牌值", json));
                }
                inline = Some(val.to_string());
                i += 1;
            }
        }
    }
    let input = resolve_text_input(inline, file, "config set-token 需要令牌或 --token-file <路径|->", json)?;
    Ok(Command::ConfigSetToken { input })
}

fn parse_app(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Ok(Command::Help(Some("app".to_string())));
    };
    let rest = &tail[1..];
    match sub {
        "list" => {
            expect_empty(rest, "app list", json)?;
            Ok(Command::Apps)
        }
        "get" => Ok(Command::AppGet {
            target: single_positional(rest, "app get 需要应用名称或 id", json)?,
        }),
        "register" => parse_app_register(rest, json),
        "unregister" => parse_app_unregister(rest, json),
        "update" => parse_app_update(rest, json),
        "shortcut" => parse_app_shortcut(rest, json),
        "start" | "stop" | "kill" | "restart" | "status" | "info" | "folder" => {
            parse_legacy_action(sub, rest, json)
        }
        other => Err(usage_err(format!("不认识的 app 子命令「{other}」"), json)),
    }
}

fn parse_app_register(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut path: Option<String> = None;
    let mut dry_run = false;
    for arg in args {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("register 不支持参数「{flag}」"), json));
            }
            val => {
                if path.is_some() {
                    return Err(usage_err("register 只接受一个可执行文件路径", json));
                }
                path = Some(val.to_string());
            }
        }
    }
    let path = path.ok_or_else(|| usage_err("register 需要应用的可执行文件路径", json))?;
    Ok(Command::AppRegister { path, dry_run })
}

fn parse_app_unregister(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut stop_first = false;
    let mut dry_run = false;
    for arg in args {
        match arg.as_str() {
            "--stop" => stop_first = true,
            "--dry-run" => dry_run = true,
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("app unregister 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("app unregister 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
            }
        }
    }
    let target = target.ok_or_else(|| usage_err("app unregister 需要目标应用", json))?;
    Ok(Command::AppUnregister {
        target,
        stop_first,
        dry_run,
    })
}

fn parse_app_update(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut patch_inline: Option<String> = None;
    let mut patch_file: Option<String> = None;
    let mut fields = AppUpdateFields::default();
    let mut dry_run = false;
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--name" => {
                fields.name = Some(next_value(args, i, "--name", json)?.to_string());
                i += 2;
            }
            "--path" => {
                fields.path = Some(next_value(args, i, "--path", json)?.to_string());
                i += 2;
            }
            "--icon" => {
                fields.icon = Some(next_value(args, i, "--icon", json)?.to_string());
                i += 2;
            }
            "--display-mode" => {
                fields.display_mode = Some(next_value(args, i, "--display-mode", json)?.to_string());
                i += 2;
            }
            "--hotkey" => {
                fields.hotkey = Some(Some(next_value(args, i, "--hotkey", json)?.to_string()));
                i += 2;
            }
            "--clear-hotkey" => {
                fields.hotkey = Some(None);
                i += 1;
            }
            "--hotkey-behavior" => {
                fields.hotkey_launch_behavior = Some(Some(
                    next_value(args, i, "--hotkey-behavior", json)?.to_string(),
                ));
                i += 2;
            }
            "--clear-hotkey-behavior" => {
                fields.hotkey_launch_behavior = Some(None);
                i += 1;
            }
            "--auto-start" => {
                let raw = next_value(args, i, "--auto-start", json)?;
                fields.auto_start = Some(parse_bool(raw, "--auto-start", json)?);
                i += 2;
            }
            "--window-x" => {
                let raw = next_value(args, i, "--window-x", json)?;
                fields.window_x = Some(parse_i64(raw, "--window-x", json)?);
                i += 2;
            }
            "--window-y" => {
                let raw = next_value(args, i, "--window-y", json)?;
                fields.window_y = Some(parse_i64(raw, "--window-y", json)?);
                i += 2;
            }
            "--window-width" => {
                let raw = next_value(args, i, "--window-width", json)?;
                fields.window_width = Some(parse_u64(raw, "--window-width", json)?);
                i += 2;
            }
            "--window-height" => {
                let raw = next_value(args, i, "--window-height", json)?;
                fields.window_height = Some(parse_u64(raw, "--window-height", json)?);
                i += 2;
            }
            "--patch" => {
                patch_inline = Some(next_value(args, i, "--patch", json)?.to_string());
                i += 2;
            }
            "--patch-file" => {
                patch_file = Some(next_value(args, i, "--patch-file", json)?.to_string());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("app update 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("app update 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
                i += 1;
            }
        }
    }

    if patch_inline.is_some() && patch_file.is_some() {
        return Err(usage_err("--patch 与 --patch-file 不能同时使用", json));
    }
    let target = target.ok_or_else(|| usage_err("app update 需要目标应用", json))?;
    if patch_inline.is_none() && patch_file.is_none() && fields.is_empty() {
        return Err(usage_err("app update 至少需要指定一项修改参数或 --patch/--patch-file", json));
    }

    Ok(Command::AppUpdate {
        target,
        patch_inline,
        patch_file,
        fields,
        dry_run,
    })
}

fn parse_app_shortcut(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(usage_err("app shortcut 需要子命令：list / set / remove", json));
    };
    let rest = &args[1..];
    match sub {
        "list" => parse_shortcut_list(rest, json),
        "set" => parse_shortcut_set(rest, json),
        "remove" => parse_shortcut_remove(rest, json),
        other => Err(usage_err(format!("不认识的 app shortcut 子命令「{other}」"), json)),
    }
}

fn parse_shortcut_list(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut live = false;
    let mut wake = false;
    for arg in args {
        match arg.as_str() {
            "--live" => live = true,
            "--wake" => {
                live = true;
                wake = true;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("app shortcut list 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("app shortcut list 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
            }
        }
    }
    let target = target.ok_or_else(|| usage_err("app shortcut list 需要目标应用", json))?;
    Ok(Command::AppShortcutList { target, live, wake })
}

fn parse_shortcut_set(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut hotkey: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" => {
                id = Some(next_value(args, i, "--id", json)?.to_string());
                i += 2;
            }
            "--title" => {
                title = Some(next_value(args, i, "--title", json)?.to_string());
                i += 2;
            }
            "--hotkey" => {
                hotkey = Some(next_value(args, i, "--hotkey", json)?.to_string());
                i += 2;
            }
            "--icon" => {
                icon = Some(next_value(args, i, "--icon", json)?.to_string());
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("app shortcut set 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("app shortcut set 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
                i += 1;
            }
        }
    }
    Ok(Command::AppShortcutSet {
        target: target.ok_or_else(|| usage_err("app shortcut set 需要目标应用", json))?,
        id: id.ok_or_else(|| usage_err("app shortcut set 需要 --id", json))?,
        title: title.ok_or_else(|| usage_err("app shortcut set 需要 --title", json))?,
        hotkey,
        icon,
        dry_run,
    })
}

fn parse_shortcut_remove(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut shortcut_id: Option<String> = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--id" => {
                shortcut_id = Some(next_value(args, i, "--id", json)?.to_string());
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("app shortcut remove 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("app shortcut remove 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
                i += 1;
            }
        }
    }
    Ok(Command::AppShortcutRemove {
        target: target.ok_or_else(|| usage_err("app shortcut remove 需要目标应用", json))?,
        shortcut_id: shortcut_id.ok_or_else(|| usage_err("app shortcut remove 需要 --id", json))?,
        dry_run,
    })
}

fn parse_store(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Ok(Command::Help(Some("store".to_string())));
    };
    let rest = &tail[1..];
    match sub {
        "list" => parse_store_list(rest, json),
        "install" => parse_store_install(rest, json),
        "update" => parse_store_update(rest, json),
        "tasks" => {
            expect_empty(rest, "store tasks", json)?;
            Ok(Command::StoreTasks)
        }
        "cancel" => Ok(Command::StoreCancel {
            app_id: single_positional(rest, "store cancel 需要应用 id", json)?,
        }),
        "dismiss" => Ok(Command::StoreDismiss {
            app_id: single_positional(rest, "store dismiss 需要应用 id", json)?,
        }),
        other => Err(usage_err(format!("不认识的 store 子命令「{other}」"), json)),
    }
}

fn parse_store_list(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut outdated_only = false;
    let mut catalog_url: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--outdated" => {
                outdated_only = true;
                i += 1;
            }
            "--catalog-url" => {
                catalog_url = Some(next_value(args, i, "--catalog-url", json)?.to_string());
                i += 2;
            }
            other => return Err(usage_err(format!("store list 不支持参数「{other}」"), json)),
        }
    }
    Ok(Command::StoreList {
        outdated_only,
        catalog_url,
    })
}

fn parse_store_install(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut app_id: Option<String> = None;
    let mut install_dir: Option<String> = None;
    let mut catalog_url: Option<String> = None;
    let mut wait = false;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                install_dir = Some(next_value(args, i, "--dir", json)?.to_string());
                i += 2;
            }
            "--catalog-url" => {
                catalog_url = Some(next_value(args, i, "--catalog-url", json)?.to_string());
                i += 2;
            }
            "--wait" => {
                wait = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("store install 不支持参数「{flag}」"), json));
            }
            val => {
                if app_id.is_some() {
                    return Err(usage_err("store install 只接受一个应用 id", json));
                }
                app_id = Some(val.to_string());
                i += 1;
            }
        }
    }
    Ok(Command::StoreInstall {
        app_id: app_id.ok_or_else(|| usage_err("store install 需要商店应用 id", json))?,
        install_dir,
        catalog_url,
        wait,
        dry_run,
    })
}

fn parse_store_update(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut all = false;
    let mut catalog_url: Option<String> = None;
    let mut wait = false;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--all" => {
                all = true;
                i += 1;
            }
            "--catalog-url" => {
                catalog_url = Some(next_value(args, i, "--catalog-url", json)?.to_string());
                i += 2;
            }
            "--wait" => {
                wait = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("store update 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("store update 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
                i += 1;
            }
        }
    }
    if all && target.is_some() {
        return Err(usage_err("store update 中 --all 与具体目标不能同时使用", json));
    }
    if !all && target.is_none() {
        return Err(usage_err("store update 需要目标应用或 --all", json));
    }
    Ok(Command::StoreUpdate {
        target,
        all,
        catalog_url,
        wait,
        dry_run,
    })
}

fn parse_service(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Ok(Command::Help(Some("service".to_string())));
    };
    let rest = &tail[1..];
    match sub {
        "info" => Ok(Command::ServiceInfo {
            target: single_positional(rest, "service info 需要目标应用", json)?,
        }),
        "set" => parse_service_set(rest, json),
        other => Err(usage_err(format!("不认识的 service 子命令「{other}」"), json)),
    }
}

fn parse_service_set(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut key_inline: Option<String> = None;
    let mut key_file: Option<String> = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                let raw = next_value(args, i, "--port", json)?;
                port = Some(parse_port(raw, json)?);
                i += 2;
            }
            "--key" => {
                key_inline = Some(next_value(args, i, "--key", json)?.to_string());
                i += 2;
            }
            "--key-file" => {
                key_file = Some(next_value(args, i, "--key-file", json)?.to_string());
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("service set 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("service set 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
                i += 1;
            }
        }
    }
    let target = target.ok_or_else(|| usage_err("service set 需要目标应用", json))?;
    let key = if key_inline.is_some() || key_file.is_some() {
        Some(resolve_text_input(key_inline, key_file, "service set 的 key 参数冲突", json)?)
    } else {
        None
    };
    if port.is_none() && key.is_none() {
        return Err(usage_err("service set 至少需要提供 --port 或 --key/--key-file", json));
    }
    Ok(Command::ServiceSet {
        target,
        port,
        key,
        dry_run,
    })
}

fn parse_cap_or_legacy(head: &str, tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(first) = tail.first().map(String::as_str) else {
        return Ok(Command::Help(Some("cap".to_string())));
    };
    match first {
        "list" => parse_cap_list(&tail[1..], json),
        "options" => parse_cap_options(&tail[1..], json),
        "invoke" => parse_cap_invoke(&tail[1..], json),
        _ if head == "capability" => parse_legacy_action("capability", tail, json),
        other => Err(usage_err(format!("不认识的 cap 子命令「{other}」，可用：list / options / invoke"), json)),
    }
}

fn parse_cap_list(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut target: Option<String> = None;
    let mut wake = false;
    for arg in args {
        match arg.as_str() {
            "--wake" => wake = true,
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("cap list 不支持参数「{flag}」"), json));
            }
            val => {
                if target.is_some() {
                    return Err(usage_err("cap list 只接受一个目标应用", json));
                }
                target = Some(val.to_string());
            }
        }
    }
    Ok(Command::CapList {
        target: target.ok_or_else(|| usage_err("cap list 需要目标应用", json))?,
        wake,
    })
}

fn parse_cap_options(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut pos: Vec<String> = Vec::new();
    let mut option_source: Option<String> = None;
    let mut cfg_inline: Option<String> = None;
    let mut cfg_file: Option<String> = None;
    let mut wake = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--source" => {
                option_source = Some(next_value(args, i, "--source", json)?.to_string());
                i += 2;
            }
            "--config-json" => {
                cfg_inline = Some(next_value(args, i, "--config-json", json)?.to_string());
                i += 2;
            }
            "--config-file" => {
                cfg_file = Some(next_value(args, i, "--config-file", json)?.to_string());
                i += 2;
            }
            "--wake" => {
                wake = true;
                i += 1;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("cap options 不支持参数「{flag}」"), json));
            }
            val => {
                pos.push(val.to_string());
                i += 1;
            }
        }
    }
    if pos.len() != 2 {
        return Err(usage_err("cap options 用法：fwin cap options <应用> <能力id> --source <选项源>", json));
    }
    let config = if cfg_inline.is_some() || cfg_file.is_some() {
        Some(resolve_text_input(cfg_inline, cfg_file, "--config-json 与 --config-file 冲突", json)?)
    } else {
        None
    };
    Ok(Command::CapOptions {
        target: pos[0].clone(),
        capability_id: pos[1].clone(),
        option_source: option_source.ok_or_else(|| usage_err("cap options 需要 --source", json))?,
        config,
        wake,
    })
}

fn parse_cap_invoke(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut pos: Vec<String> = Vec::new();
    let mut in_inline: Option<String> = None;
    let mut in_file: Option<String> = None;
    let mut cfg_inline: Option<String> = None;
    let mut cfg_file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => {
                in_inline = Some(next_value(args, i, "--input", json)?.to_string());
                i += 2;
            }
            "--input-file" => {
                in_file = Some(next_value(args, i, "--input-file", json)?.to_string());
                i += 2;
            }
            "--config-json" => {
                cfg_inline = Some(next_value(args, i, "--config-json", json)?.to_string());
                i += 2;
            }
            "--config-file" => {
                cfg_file = Some(next_value(args, i, "--config-file", json)?.to_string());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("cap invoke 不支持参数「{flag}」"), json));
            }
            val => {
                pos.push(val.to_string());
                i += 1;
            }
        }
    }
    if pos.len() != 2 {
        return Err(usage_err("cap invoke 用法：fwin cap invoke <应用> <能力id> [--input|--input-file]", json));
    }
    let input = if in_inline.is_some() || in_file.is_some() {
        Some(resolve_text_input(in_inline, in_file, "--input 与 --input-file 冲突", json)?)
    } else {
        None
    };
    let config = if cfg_inline.is_some() || cfg_file.is_some() {
        Some(resolve_text_input(cfg_inline, cfg_file, "--config-json 与 --config-file 冲突", json)?)
    } else {
        None
    };
    Ok(Command::CapInvoke {
        target: pos[0].clone(),
        capability_id: pos[1].clone(),
        input,
        config,
    })
}

fn parse_host(tail: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = tail.first().map(String::as_str) else {
        return Ok(Command::Help(Some("host".to_string())));
    };
    let rest = &tail[1..];
    match sub {
        "info" => {
            expect_empty(rest, "host info", json)?;
            Ok(Command::HostInfo)
        }
        "env" => {
            expect_empty(rest, "host env", json)?;
            Ok(Command::HostEnv)
        }
        "settings" => {
            expect_empty(rest, "host settings", json)?;
            Ok(Command::HostSettings)
        }
        "set" => parse_host_set(rest, json),
        "window" => Ok(Command::HostWindow {
            action: single_positional(rest, "host window 需要动作：show / hide / toggle / cycle-focus-mode", json)?,
        }),
        "toast" => parse_host_toast(rest, json),
        "update" => parse_host_update(rest, json),
        other => Err(usage_err(format!("不认识的 host 子命令「{other}」"), json)),
    }
}

fn parse_host_set(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut wake_shortcut: Option<String> = None;
    let mut focus_mode: Option<String> = None;
    let mut auto_start: Option<bool> = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wake-shortcut" => {
                wake_shortcut = Some(next_value(args, i, "--wake-shortcut", json)?.to_string());
                i += 2;
            }
            "--focus-mode" => {
                focus_mode = Some(next_value(args, i, "--focus-mode", json)?.to_string());
                i += 2;
            }
            "--auto-start" => {
                let raw = next_value(args, i, "--auto-start", json)?;
                auto_start = Some(parse_bool(raw, "--auto-start", json)?);
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            other => return Err(usage_err(format!("host set 不支持参数「{other}」"), json)),
        }
    }
    if wake_shortcut.is_none() && focus_mode.is_none() && auto_start.is_none() {
        return Err(usage_err("host set 至少需要提供一项设置参数", json));
    }
    Ok(Command::HostSet {
        wake_shortcut,
        focus_mode,
        auto_start,
        dry_run,
    })
}

fn parse_host_toast(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let mut inline: Option<String> = None;
    let mut file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--message-file" => {
                file = Some(next_value(args, i, "--message-file", json)?.to_string());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(usage_err(format!("host toast 不支持参数「{flag}」"), json));
            }
            val => {
                if inline.is_some() {
                    return Err(usage_err("host toast 只接受一条消息文本", json));
                }
                inline = Some(val.to_string());
                i += 1;
            }
        }
    }
    let message = resolve_text_input(inline, file, "host toast 需要消息文本或 --message-file <路径|->", json)?;
    Ok(Command::HostToast { message })
}

fn parse_host_update(args: &[String], json: bool) -> Result<Command, ParseFailure> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(usage_err("host update 需要子命令：check / download", json));
    };
    let rest = &args[1..];
    let mut catalog_url: Option<String> = None;
    let mut dry_run = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--catalog-url" => {
                catalog_url = Some(next_value(rest, i, "--catalog-url", json)?.to_string());
                i += 2;
            }
            "--dry-run" if sub == "download" => {
                dry_run = true;
                i += 1;
            }
            other => return Err(usage_err(format!("host update {sub} 不支持参数「{other}」"), json)),
        }
    }
    match sub {
        "check" => Ok(Command::HostUpdateCheck { catalog_url }),
        "download" => Ok(Command::HostUpdateDownload {
            catalog_url,
            dry_run,
        }),
        other => Err(usage_err(format!("不认识的 host update 子命令「{other}」"), json)),
    }
}

fn resolve_text_input(
    inline: Option<String>,
    file: Option<String>,
    missing_msg: &str,
    json: bool,
) -> Result<TextInput, ParseFailure> {
    match (inline, file) {
        (Some(_), Some(_)) => Err(usage_err("行内参数与文件参数不能同时使用", json)),
        (Some(val), None) => Ok(TextInput::Inline(val)),
        (None, Some(path)) => Ok(TextInput::File(path)),
        (None, None) => Err(usage_err(missing_msg, json)),
    }
}

fn single_positional(args: &[String], missing_msg: &str, json: bool) -> Result<String, ParseFailure> {
    if args.is_empty() {
        return Err(usage_err(missing_msg, json));
    }
    if args.len() > 1 {
        return Err(usage_err(format!("多余的参数「{}」", args[1]), json));
    }
    if args[0].starts_with('-') {
        return Err(usage_err(format!("不认识的参数「{}」", args[0]), json));
    }
    Ok(args[0].clone())
}

fn expect_empty(args: &[String], cmd: &str, json: bool) -> Result<(), ParseFailure> {
    if let Some(extra) = args.first() {
        return Err(usage_err(format!("{cmd} 不接受额外参数「{extra}」"), json));
    }
    Ok(())
}

fn next_value<'a>(
    args: &'a [String],
    index: usize,
    flag: &str,
    json: bool,
) -> Result<&'a str, ParseFailure> {
    args.get(index + 1)
        .map(String::as_str)
        .ok_or_else(|| usage_err(format!("{flag} 后面需要参数值"), json))
}

fn parse_port(raw: &str, json: bool) -> Result<u16, ParseFailure> {
    let port: u16 = raw
        .trim()
        .parse()
        .map_err(|_| usage_err(format!("「{raw}」不是合法端口号"), json))?;
    if port < MIN_PORT {
        return Err(usage_err(
            format!("端口 {port} 不可用：控制服务端口必须不小于 {MIN_PORT}"),
            json,
        ));
    }
    Ok(port)
}

fn parse_bool(raw: &str, flag: &str, json: bool) -> Result<bool, ParseFailure> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        _ => Err(usage_err(format!("{flag} 需要布尔值（true/false），收到「{raw}」"), json)),
    }
}

fn parse_i64(raw: &str, flag: &str, json: bool) -> Result<i64, ParseFailure> {
    raw.trim()
        .parse::<i64>()
        .map_err(|_| usage_err(format!("{flag} 需要整数，收到「{raw}」"), json))
}

fn parse_u64(raw: &str, flag: &str, json: bool) -> Result<u64, ParseFailure> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| usage_err(format!("{flag} 需要非负整数，收到「{raw}」"), json))
}

fn usage_err(message: impl Into<String>, json: bool) -> ParseFailure {
    ParseFailure {
        message: message.into(),
        code: "INVALID_ARGUMENT",
        exit_code: exit_code::USAGE_ERROR,
        json,
    }
}

pub fn help_text(topic: Option<&str>) -> String {
    match topic.unwrap_or("") {
        "app" => [
            "fwin app — 应用注册、启停与宿主快捷命令管理",
            "",
            "子命令:",
            "  list | get <应用>                      列出或查看完整注册与运行态",
            "  start|stop|kill|restart|status <应用>  生命周期控制（支持 --all）",
            "  info|folder <应用>                     查路径/版本或打开目录",
            "  register <exe> [--dry-run]             校验并注册已安装应用",
            "  unregister <应用> [--stop] [--dry-run] 取消注册",
            "  update <应用> [--name|--display-mode|--hotkey|--clear-hotkey|--auto-start|--patch|--patch-file] [--dry-run]",
            "  shortcut list <应用> [--live|--wake]   列出快捷命令",
            "  shortcut set <应用> --id <id> --title <标题> [--hotkey <键>] [--icon <图标>] [--dry-run]",
            "  shortcut remove <应用> --id <id> [--dry-run]",
        ]
        .join("\n"),
        "store" => [
            "fwin store — 应用商店目录、安装、更新与任务管理",
            "",
            "子命令:",
            "  list [--outdated] [--catalog-url <url>]                   查商店目录或可更新项",
            "  install <id> [--dir <目录>] [--wait] [--dry-run]          从商店安装应用",
            "  update (<应用> | --all) [--wait] [--dry-run]              从商店更新应用",
            "  tasks | cancel <id> | dismiss <id>                        查/取消/清除商店任务",
        ]
        .join("\n"),
        "service" => [
            "fwin service — 服务类应用诊断与连接配置",
            "",
            "子命令:",
            "  info <应用>                                               查服务声明与连接状态",
            "  set <应用> [--port <端口>] [--key <值>|--key-file <路径|->] [--dry-run]",
        ]
        .join("\n"),
        "cap" => [
            "fwin cap — 子应用能力 API 发现、选项查询与调用",
            "",
            "子命令:",
            "  list <应用> [--wake]                                      实时查询能力清单",
            "  options <应用> <能力id> --source <源> [--config-json|--config-file] [--wake]",
            "  invoke <应用> <能力id> [--input|--input-file] [--config-json|--config-file]",
        ]
        .join("\n"),
        "host" => [
            "fwin host — 宿主信息、设置、窗口控制与更新",
            "",
            "子命令:",
            "  info | env | settings                                     查宿主目录、变量与设置",
            "  set [--wake-shortcut <键>] [--focus-mode autoHide|normal|alwaysOnTop] [--auto-start true|false] [--dry-run]",
            "  window <show|hide|toggle|cycle-focus-mode>                控制主窗口",
            "  toast (<消息> | --message-file <路径|->)                  发送宿主提示",
            "  update check | update download [--dry-run]                检查/下载宿主 MSI 更新",
        ]
        .join("\n"),
        "config" => [
            "fwin config — 管理 fwin 便携配置文件（默认随 exe 同目录 config.toml）",
            "",
            "子命令:",
            "  show | set-port <端口> | set-host <IP>",
            "  set-token (<令牌> | --token-file <路径|->) | clear-token | reset",
        ]
        .join("\n"),
        _ => [
            "fwin — FastWindow CLI（Fast Window 官方命令行控制端）",
            "",
            "用法:",
            "  fwin [全局选项] <命令组> <子命令> [参数...]",
            "",
            "命令组:",
            "  ping | health      检测宿主控制服务在线与鉴权状态",
            "  guide [主题]       多主题体系指南（overview / setup / ai / boundaries）",
            "  config             管理便携连接配置（端口、地址、控制令牌）",
            "  app                应用启停、注册、改配置、取消注册与快捷命令",
            "  store              应用商店目录、安装、更新与任务进度",
            "  service            服务类应用声明查询与端口/密钥配置",
            "  cap                实时发现与调用子应用能力 API",
            "  host               宿主设置、窗口显隐、Toast 提示与更新检查",
            "",
            "常用快捷别名:",
            "  apps / list / start / stop / kill / restart / status / info / folder / register / env",
            "",
            "全局选项:",
            "  --json             结构化 JSON 输出（机器/AI 友好）",
            "  --host <IP>        临时覆盖宿主地址（默认 127.0.0.1）",
            "  --port <端口>      临时覆盖控制端口（默认 47821）",
            "  --token <令牌>     临时传入控制令牌",
            "  --config <路径>    显式指定配置文件（亦支持 FWIN_CONFIG）",
            "  --timeout-ms <ms>  单次请求超时时间",
            "  -V, --version      输出版本号",
            "  -h, --help         输出操作手册（支持 fwin help <命令组>）",
            "",
            "退出码:",
            "  0 成功  1 执行失败  2 参数错误  3 配置错误  4 连接/超时  5 鉴权失败  6 不存在/冲突",
        ]
        .join("\n"),
    }
}
