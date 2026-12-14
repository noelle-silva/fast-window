//! FastWindow CLI (`fwin`) 命令执行与 HTTP 契约编排。

use std::io::Read;

use serde_json::{json, Map, Value};

use crate::cli::{AppUpdateFields, Command, Invocation, ParseFailure, TextInput};
use crate::config::{self, ConfigFile, ConfigSource};
use crate::console::{CallError, Client};
use crate::exit_code;
use crate::guide;
use crate::render::{self, Rendered};

pub fn render_parse_error(error: &ParseFailure) -> Rendered {
    render::err_response(
        error.json,
        "parse",
        error.exit_code,
        error.code,
        &error.message,
        None,
    )
}

pub fn execute(
    invocation: &Invocation,
    config_source: &ConfigSource,
    stdin: &mut dyn Read,
) -> Rendered {
    let json_mode = invocation.global.json;
    match &invocation.command {
        Command::Help(topic) => {
            let text = crate::cli_parse::help_text(topic.as_deref());
            render::ok_response(
                json_mode,
                "help",
                json!({ "topic": topic, "text": text }),
                || text,
            )
        }
        Command::Version => render::ok_response(
            json_mode,
            "version",
            json!({ "name": "fwin", "version": env!("CARGO_PKG_VERSION") }),
            || format!("fwin {}", env!("CARGO_PKG_VERSION")),
        ),
        Command::Guide { topic } => execute_guide(topic.as_deref(), json_mode),
        Command::ConfigShow
        | Command::ConfigSetPort { .. }
        | Command::ConfigSetHost { .. }
        | Command::ConfigSetToken { .. }
        | Command::ConfigClearToken
        | Command::ConfigReset => execute_config(invocation, config_source, stdin),
        _ => execute_remote(invocation, config_source, stdin),
    }
}

fn execute_guide(topic: Option<&str>, json_mode: bool) -> Rendered {
    let Some(name) = topic else {
        let topics = guide::list_topics();
        return render::ok_response(json_mode, "guide", json!({ "topics": topics }), || {
            let mut lines = vec![
                "FastWindow CLI 体系指南主题（用 fwin guide <主题名> 精读）：".to_string(),
                String::new(),
            ];
            for t in topics {
                lines.push(format!("  {:<12} {} — {}", t.id, t.title, t.summary));
            }
            lines.join("\n")
        });
    };

    match guide::find_topic(name) {
        Some(found) => render::ok_response(json_mode, "guide", json!(found), || found.body.to_string()),
        None => {
            let names = guide::list_topics()
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>()
                .join(" / ");
            render::err_response(
                json_mode,
                "guide",
                exit_code::USAGE_ERROR,
                "UNKNOWN_GUIDE_TOPIC",
                &format!("未找到指南主题「{name}」，可用主题：{names}"),
                Some(json!({ "availableTopics": guide::list_topics().iter().map(|t| t.id).collect::<Vec<_>>() })),
            )
        }
    }
}

fn execute_config(
    invocation: &Invocation,
    config_source: &ConfigSource,
    stdin: &mut dyn Read,
) -> Rendered {
    let json_mode = invocation.global.json;
    let file_config = match config_source.load() {
        Ok(cfg) => cfg,
        Err(error) => {
            return render::err_response(
                json_mode,
                "config",
                exit_code::CONFIG_ERROR,
                "CONFIG_INVALID",
                &error,
                None,
            )
        }
    };

    match &invocation.command {
        Command::ConfigShow => render_config_show(invocation, config_source, &file_config),
        Command::ConfigSetPort { port } => {
            let mut updated = file_config;
            updated.port = Some(*port);
            save_config_and_render(config_source, &updated, json_mode, "config.set-port", &format!("已写入端口 {port}"))
        }
        Command::ConfigSetHost { host } => {
            if host.trim().parse::<std::net::IpAddr>().is_err() {
                return render::err_response(
                    json_mode,
                    "config.set-host",
                    exit_code::USAGE_ERROR,
                    "INVALID_ARGUMENT",
                    &format!("「{host}」不是合法 IP 地址"),
                    None,
                );
            }
            let mut updated = file_config;
            updated.host = Some(host.trim().to_string());
            save_config_and_render(config_source, &updated, json_mode, "config.set-host", &format!("已写入宿主地址 {}", host.trim()))
        }
        Command::ConfigSetToken { input } => {
            let raw = match read_text_input(input, stdin) {
                Ok(text) => text,
                Err(error) => {
                    return render::err_response(
                        json_mode,
                        "config.set-token",
                        exit_code::USAGE_ERROR,
                        "INVALID_ARGUMENT",
                        &error,
                        None,
                    )
                }
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return render::err_response(
                    json_mode,
                    "config.set-token",
                    exit_code::USAGE_ERROR,
                    "INVALID_ARGUMENT",
                    "令牌内容不能为空",
                    None,
                );
            }
            let mut updated = file_config;
            updated.token = Some(trimmed.to_string());
            save_config_and_render(
                config_source,
                &updated,
                json_mode,
                "config.set-token",
                &format!("已写入控制令牌（{}）", config::mask_token(trimmed)),
            )
        }
        Command::ConfigClearToken => {
            let mut updated = file_config;
            updated.token = None;
            save_config_and_render(config_source, &updated, json_mode, "config.clear-token", "已清除控制令牌")
        }
        Command::ConfigReset => {
            let updated = ConfigFile::default();
            save_config_and_render(config_source, &updated, json_mode, "config.reset", "已重置本地配置为默认值")
        }
        _ => unreachable!(),
    }
}

fn render_config_show(
    invocation: &Invocation,
    config_source: &ConfigSource,
    file_config: &ConfigFile,
) -> Rendered {
    let json_mode = invocation.global.json;
    let endpoint = match invocation.global.endpoint.resolve(file_config) {
        Ok(ep) => ep,
        Err(error) => {
            return render::err_response(
                json_mode,
                "config.show",
                exit_code::CONFIG_ERROR,
                "CONFIG_INVALID",
                &error,
                None,
            )
        }
    };
    let resolved_token = invocation.global.endpoint.resolve_token(file_config);
    let token_preview = resolved_token
        .as_deref()
        .map(config::mask_token)
        .unwrap_or_default();
    let cfg_path = config_source
        .path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(内存/未定位路径)".to_string());

    let data = json!({
        "baseUrl": endpoint.base_url(),
        "host": endpoint.host().to_string(),
        "port": endpoint.port(),
        "tokenConfigured": resolved_token.is_some(),
        "tokenPreview": token_preview,
        "configPath": cfg_path,
    });
    render::ok_response(json_mode, "config.show", data, || {
        let token_text = if resolved_token.is_some() {
            token_preview.as_str()
        } else {
            "未配置"
        };
        format!(
            "当前配置\n  地址     {}\n  端口     {}\n  控制令牌 {}\n  配置文件 {}",
            endpoint.base_url(),
            endpoint.port(),
            token_text,
            cfg_path
        )
    })
}

fn save_config_and_render(
    config_source: &ConfigSource,
    updated: &ConfigFile,
    json_mode: bool,
    command: &str,
    summary: &str,
) -> Rendered {
    let Some(path) = config_source.path() else {
        return render::err_response(
            json_mode,
            command,
            exit_code::CONFIG_ERROR,
            "CONFIG_IO_ERROR",
            "无法定位配置文件路径，未能写入配置",
            None,
        );
    };
    if let Err(error) = config::save(path, updated) {
        return render::err_response(
            json_mode,
            command,
            exit_code::CONFIG_ERROR,
            "CONFIG_IO_ERROR",
            &error,
            None,
        );
    }
    let data = json!({
        "configPath": path.display().to_string(),
        "host": updated.host,
        "port": updated.port,
        "tokenConfigured": updated.token.is_some(),
    });
    render::ok_response(json_mode, command, data, || {
        format!("{summary}\n  配置文件 {}", path.display())
    })
}

fn execute_remote(
    invocation: &Invocation,
    config_source: &ConfigSource,
    stdin: &mut dyn Read,
) -> Rendered {
    let json_mode = invocation.global.json;
    let file_config = match config_source.load() {
        Ok(cfg) => cfg,
        Err(error) => {
            return render::err_response(
                json_mode,
                "config",
                exit_code::CONFIG_ERROR,
                "CONFIG_INVALID",
                &error,
                None,
            )
        }
    };
    let endpoint = match invocation.global.endpoint.resolve(&file_config) {
        Ok(ep) => ep,
        Err(error) => {
            return render::err_response(
                json_mode,
                "config",
                exit_code::CONFIG_ERROR,
                "CONFIG_INVALID",
                &error,
                None,
            )
        }
    };
    let token = invocation.global.endpoint.resolve_token(&file_config);
    let timeout_ms = invocation.global.endpoint.resolve_timeout_ms();
    let client = Client::new(endpoint, token, timeout_ms);

    match &invocation.command {
        Command::Health => handle_get(&client, "/health", "ping", json_mode, |_, body| {
            render::render_health(json_mode, body)
        }),
        Command::Apps => handle_get(&client, "/apps", "app.list", json_mode, |status, body| {
            if status >= 400 || body.get("ok").and_then(Value::as_bool) == Some(false) {
                render::render_api_error(json_mode, "app.list", status, body)
            } else {
                render::render_apps(json_mode, body)
            }
        }),
        Command::Action { action, target, label } => {
            let body = json!({ "action": action, "target": target });
            handle_post(&client, "/actions", &body, label, json_mode, |status, val| {
                render::render_legacy_action(json_mode, label, status, val)
            })
        }
        Command::AppGet { target } => v1_post(&client, "/v1/apps/get", &json!({ "target": target }), "app.get", json_mode),
        Command::AppRegister { path, dry_run } => {
            v1_post(&client, "/v1/apps/register", &json!({ "path": path, "dryRun": dry_run }), "app.register", json_mode)
        }
        Command::AppUnregister { target, stop_first, dry_run } => v1_post(
            &client,
            "/v1/apps/unregister",
            &json!({ "target": target, "stopFirst": stop_first, "dryRun": dry_run }),
            "app.unregister",
            json_mode,
        ),
        Command::AppUpdate { target, patch_inline, patch_file, fields, dry_run } => {
            execute_app_update(&client, target, patch_inline, patch_file, fields, *dry_run, json_mode, stdin)
        }
        Command::AppShortcutList { target, live, wake } => v1_post(
            &client,
            "/v1/apps/shortcuts/list",
            &json!({ "target": target, "live": live, "wake": wake }),
            "app.shortcut.list",
            json_mode,
        ),
        Command::AppShortcutSet { target, id, title, hotkey, icon, dry_run } => v1_post(
            &client,
            "/v1/apps/shortcuts/upsert",
            &json!({
                "target": target,
                "shortcut": { "id": id, "title": title, "hotkey": hotkey, "icon": icon },
                "dryRun": dry_run,
            }),
            "app.shortcut.set",
            json_mode,
        ),
        Command::AppShortcutRemove { target, shortcut_id, dry_run } => v1_post(
            &client,
            "/v1/apps/shortcuts/remove",
            &json!({ "target": target, "shortcutId": shortcut_id, "dryRun": dry_run }),
            "app.shortcut.remove",
            json_mode,
        ),
        Command::StoreList { outdated_only, catalog_url } => v1_post(
            &client,
            "/v1/store/catalog",
            &json!({ "outdatedOnly": outdated_only, "catalogUrl": catalog_url }),
            "store.list",
            json_mode,
        ),
        Command::StoreInstall { app_id, install_dir, catalog_url, wait, dry_run } => v1_post(
            &client,
            "/v1/store/install",
            &json!({
                "appId": app_id,
                "installDir": install_dir,
                "catalogUrl": catalog_url,
                "wait": wait,
                "dryRun": dry_run,
            }),
            "store.install",
            json_mode,
        ),
        Command::StoreUpdate { target, all, catalog_url, wait, dry_run } => v1_post(
            &client,
            "/v1/store/update",
            &json!({
                "target": target,
                "all": all,
                "catalogUrl": catalog_url,
                "wait": wait,
                "dryRun": dry_run,
            }),
            "store.update",
            json_mode,
        ),
        Command::StoreTasks => v1_get(&client, "/v1/store/tasks", "store.tasks", json_mode),
        Command::StoreCancel { app_id } => {
            v1_post(&client, "/v1/store/tasks/cancel", &json!({ "appId": app_id }), "store.cancel", json_mode)
        }
        Command::StoreDismiss { app_id } => {
            v1_post(&client, "/v1/store/tasks/dismiss", &json!({ "appId": app_id }), "store.dismiss", json_mode)
        }
        Command::ServiceInfo { target } => {
            v1_post(&client, "/v1/service/info", &json!({ "target": target }), "service.info", json_mode)
        }
        Command::ServiceSet { target, port, key, dry_run } => {
            execute_service_set(&client, target, *port, key.as_ref(), *dry_run, json_mode, stdin)
        }
        Command::CapList { target, wake } => v1_post(
            &client,
            "/v1/capabilities/list",
            &json!({ "target": target, "wake": wake }),
            "cap.list",
            json_mode,
        ),
        Command::CapOptions { target, capability_id, option_source, config, wake } => {
            execute_cap_options(&client, target, capability_id, option_source, config.as_ref(), *wake, json_mode, stdin)
        }
        Command::CapInvoke { target, capability_id, input, config } => {
            execute_cap_invoke(&client, target, capability_id, input.as_ref(), config.as_ref(), json_mode, stdin)
        }
        Command::HostInfo => v1_get(&client, "/v1/host/info", "host.info", json_mode),
        Command::HostEnv => v1_get(&client, "/v1/host/env", "host.env", json_mode),
        Command::HostSettings => v1_get(&client, "/v1/host/settings", "host.settings", json_mode),
        Command::HostSet { wake_shortcut, focus_mode, auto_start, dry_run } => {
            let mut body = Map::new();
            if let Some(s) = wake_shortcut {
                body.insert("wakeShortcut".into(), Value::String(s.clone()));
            }
            if let Some(m) = focus_mode {
                body.insert("focusMode".into(), Value::String(m.clone()));
            }
            if let Some(a) = auto_start {
                body.insert("autoStart".into(), Value::Bool(*a));
            }
            body.insert("dryRun".into(), Value::Bool(*dry_run));
            v1_post(&client, "/v1/host/settings", &Value::Object(body), "host.set", json_mode)
        }
        Command::HostWindow { action } => {
            let mapped = if action == "cycle-focus-mode" { "cycleFocusMode" } else { action.as_str() };
            v1_post(&client, "/v1/host/window", &json!({ "action": mapped }), "host.window", json_mode)
        }
        Command::HostToast { message } => match read_text_input(message, stdin) {
            Ok(text) => v1_post(&client, "/v1/host/toast", &json!({ "message": text.trim() }), "host.toast", json_mode),
            Err(error) => render::err_response(json_mode, "host.toast", exit_code::USAGE_ERROR, "INVALID_ARGUMENT", &error, None),
        },
        Command::HostUpdateCheck { catalog_url } => {
            v1_post(&client, "/v1/host/update/check", &json!({ "catalogUrl": catalog_url }), "host.update.check", json_mode)
        }
        Command::HostUpdateDownload { catalog_url, dry_run } => v1_post(
            &client,
            "/v1/host/update/download",
            &json!({ "catalogUrl": catalog_url, "dryRun": dry_run }),
            "host.update.download",
            json_mode,
        ),
        _ => unreachable!(),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_app_update(
    client: &Client,
    target: &str,
    patch_inline: &Option<String>,
    patch_file: &Option<String>,
    fields: &AppUpdateFields,
    dry_run: bool,
    json_mode: bool,
    stdin: &mut dyn Read,
) -> Rendered {
    let mut patch = match (patch_inline, patch_file) {
        (Some(raw), None) => match parse_json_object(raw) {
            Ok(map) => map,
            Err(err) => return render::err_response(json_mode, "app.update", exit_code::USAGE_ERROR, "INVALID_JSON", &err, None),
        },
        (None, Some(path)) => match read_text_input(&TextInput::File(path.clone()), stdin).and_then(|t| parse_json_object(&t)) {
            Ok(map) => map,
            Err(err) => return render::err_response(json_mode, "app.update", exit_code::USAGE_ERROR, "INVALID_JSON", &err, None),
        },
        _ => Map::new(),
    };
    merge_update_fields(&mut patch, fields);
    v1_post(
        client,
        "/v1/apps/update",
        &json!({ "target": target, "patch": patch, "dryRun": dry_run }),
        "app.update",
        json_mode,
    )
}

fn merge_update_fields(patch: &mut Map<String, Value>, fields: &AppUpdateFields) {
    if let Some(v) = &fields.name {
        patch.insert("name".into(), Value::String(v.clone()));
    }
    if let Some(v) = &fields.path {
        patch.insert("path".into(), Value::String(v.clone()));
    }
    if let Some(v) = &fields.icon {
        patch.insert("icon".into(), Value::String(v.clone()));
    }
    if let Some(v) = &fields.display_mode {
        patch.insert("displayMode".into(), Value::String(v.clone()));
    }
    if let Some(v) = &fields.hotkey {
        patch.insert("hotkey".into(), v.clone().map(Value::String).unwrap_or(Value::Null));
    }
    if let Some(v) = &fields.hotkey_launch_behavior {
        patch.insert(
            "hotkeyLaunchBehavior".into(),
            v.clone().map(Value::String).unwrap_or(Value::Null),
        );
    }
    if let Some(v) = fields.auto_start {
        patch.insert("autoStart".into(), Value::Bool(v));
    }
    if let Some(v) = fields.window_x {
        patch.insert("windowX".into(), Value::from(v));
    }
    if let Some(v) = fields.window_y {
        patch.insert("windowY".into(), Value::from(v));
    }
    if let Some(v) = fields.window_width {
        patch.insert("windowWidth".into(), Value::from(v));
    }
    if let Some(v) = fields.window_height {
        patch.insert("windowHeight".into(), Value::from(v));
    }
}

fn execute_service_set(
    client: &Client,
    target: &str,
    port: Option<u16>,
    key: Option<&TextInput>,
    dry_run: bool,
    json_mode: bool,
    stdin: &mut dyn Read,
) -> Rendered {
    let key_val = match key {
        None => None,
        Some(input) => match read_text_input(input, stdin) {
            Ok(text) => Some(text.trim().to_string()),
            Err(err) => {
                return render::err_response(
                    json_mode,
                    "service.set",
                    exit_code::USAGE_ERROR,
                    "INVALID_ARGUMENT",
                    &err,
                    None,
                )
            }
        },
    };
    v1_post(
        client,
        "/v1/service/config",
        &json!({ "target": target, "port": port, "key": key_val, "dryRun": dry_run }),
        "service.set",
        json_mode,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_cap_options(
    client: &Client,
    target: &str,
    capability_id: &str,
    option_source: &str,
    config: Option<&TextInput>,
    wake: bool,
    json_mode: bool,
    stdin: &mut dyn Read,
) -> Rendered {
    let cfg_val = match read_optional_json(config, stdin) {
        Ok(val) => val,
        Err(err) => return render::err_response(json_mode, "cap.options", exit_code::USAGE_ERROR, "INVALID_JSON", &err, None),
    };
    v1_post(
        client,
        "/v1/capabilities/options",
        &json!({
            "target": target,
            "capabilityId": capability_id,
            "optionSource": option_source,
            "config": cfg_val,
            "wake": wake,
        }),
        "cap.options",
        json_mode,
    )
}

fn execute_cap_invoke(
    client: &Client,
    target: &str,
    capability_id: &str,
    input: Option<&TextInput>,
    config: Option<&TextInput>,
    json_mode: bool,
    stdin: &mut dyn Read,
) -> Rendered {
    let in_val = match read_optional_json(input, stdin) {
        Ok(val) => val,
        Err(err) => return render::err_response(json_mode, "cap.invoke", exit_code::USAGE_ERROR, "INVALID_JSON", &err, None),
    };
    let cfg_val = match read_optional_json(config, stdin) {
        Ok(val) => val,
        Err(err) => return render::err_response(json_mode, "cap.invoke", exit_code::USAGE_ERROR, "INVALID_JSON", &err, None),
    };
    v1_post(
        client,
        "/v1/capabilities/invoke",
        &json!({
            "target": target,
            "capabilityId": capability_id,
            "input": in_val,
            "config": cfg_val,
        }),
        "cap.invoke",
        json_mode,
    )
}

fn read_text_input(input: &TextInput, stdin: &mut dyn Read) -> Result<String, String> {
    match input {
        TextInput::Inline(text) => Ok(text.clone()),
        TextInput::File(path) if path == "-" => {
            let mut buf = String::new();
            stdin
                .read_to_string(&mut buf)
                .map_err(|e| format!("读取标准输入失败: {e}"))?;
            Ok(buf)
        }
        TextInput::File(path) => {
            std::fs::read_to_string(path).map_err(|e| format!("读取文件失败 {path}: {e}"))
        }
    }
}

fn read_optional_json(input: Option<&TextInput>, stdin: &mut dyn Read) -> Result<Value, String> {
    let Some(src) = input else {
        return Ok(json!({}));
    };
    let raw = read_text_input(src, stdin)?;
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    serde_json::from_str::<Value>(clean).map_err(|e| format!("JSON 参数解析失败: {e}"))
}

fn parse_json_object(raw: &str) -> Result<Map<String, Value>, String> {
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    match serde_json::from_str::<Value>(clean).map_err(|e| format!("JSON 参数解析失败: {e}"))? {
        Value::Object(map) => Ok(map),
        _ => Err("补丁必须是 JSON 对象".to_string()),
    }
}

fn v1_get(client: &Client, path: &str, command: &str, json_mode: bool) -> Rendered {
    handle_get(client, path, command, json_mode, |status, body| {
        render::render_v1_response(json_mode, command, status, body)
    })
}

fn v1_post<B: serde::Serialize>(
    client: &Client,
    path: &str,
    body: &B,
    command: &str,
    json_mode: bool,
) -> Rendered {
    handle_post(client, path, body, command, json_mode, |status, val| {
        render::render_v1_response(json_mode, command, status, val)
    })
}

fn handle_get(
    client: &Client,
    path: &str,
    command: &str,
    json_mode: bool,
    on_ok: impl FnOnce(u16, &Value) -> Rendered,
) -> Rendered {
    match client.get_json(path) {
        Ok(outcome) => on_ok(outcome.status, &outcome.body),
        Err(error) => render_transport_error(client, command, json_mode, &error),
    }
}

fn handle_post<B: serde::Serialize>(
    client: &Client,
    path: &str,
    body: &B,
    command: &str,
    json_mode: bool,
    on_ok: impl FnOnce(u16, &Value) -> Rendered,
) -> Rendered {
    match client.post_json(path, body) {
        Ok(outcome) => on_ok(outcome.status, &outcome.body),
        Err(error) => render_transport_error(client, command, json_mode, &error),
    }
}

fn render_transport_error(
    client: &Client,
    command: &str,
    json_mode: bool,
    error: &CallError,
) -> Rendered {
    if json_mode {
        return render::err_response(
            true,
            command,
            exit_code::TRANSPORT_ERROR,
            error.code(),
            &error.message(),
            Some(json!({ "endpoint": client.endpoint().base_url() })),
        );
    }
    if error.is_unreachable() {
        return Rendered::err(
            exit_code::TRANSPORT_ERROR,
            format!(
                "{}\n\n请检查：\n  1. Fast Window 是否正在运行；\n  2. 在「设置 → 常规 → 命令行控制服务」中确认服务已开启并核对端口；\n  3. 如端口非默认值，用 fwin --port <端口> 或 fwin config set-port <端口> 对齐（详见 fwin guide setup）。",
                error.message()
            ),
        );
    }
    Rendered::err(exit_code::TRANSPORT_ERROR, error.message())
}
