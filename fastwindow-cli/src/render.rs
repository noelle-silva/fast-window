//! 人机双模输出渲染层：默认输出精炼可读文本，`--json` 输出稳定 JSON 契约信封。

use serde_json::{json, Value};

use crate::exit_code;

#[derive(Debug, Clone)]
pub struct Rendered {
    pub text: String,
    pub exit_code: i32,
}

impl Rendered {
    pub fn ok(text: String) -> Self {
        Self {
            text,
            exit_code: exit_code::OK,
        }
    }

    pub fn err(code: i32, text: String) -> Self {
        Self {
            text,
            exit_code: code,
        }
    }
}

pub fn ok_response(json_mode: bool, command: &str, data: Value, human: impl FnOnce() -> String) -> Rendered {
    if json_mode {
        let envelope = json!({
            "ok": true,
            "command": command,
            "data": data,
        });
        Rendered::ok(serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| envelope.to_string()))
    } else {
        Rendered::ok(human())
    }
}

pub fn err_response(
    json_mode: bool,
    command: &str,
    exit_code: i32,
    code: &str,
    message: &str,
    extra: Option<Value>,
) -> Rendered {
    if json_mode {
        let mut error_obj = json!({
            "code": code,
            "message": message,
        });
        if let Some(Value::Object(map)) = extra {
            if let Some(target) = error_obj.as_object_mut() {
                for (k, v) in map {
                    target.insert(k, v);
                }
            }
        }
        let envelope = json!({
            "ok": false,
            "command": command,
            "error": error_obj,
        });
        Rendered::err(
            exit_code,
            serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| envelope.to_string()),
        )
    } else {
        Rendered::err(exit_code, format!("{message}\n  错误码 {code}"))
    }
}

pub fn render_api_error(json_mode: bool, command: &str, status: u16, body: &Value) -> Rendered {
    let code = str_field(body, "code").unwrap_or("HOST_ERROR");
    let message = str_field(body, "message")
        .or_else(|| str_field(body, "error"))
        .unwrap_or("宿主拒绝了该请求");
    let exit = exit_code::from_http_error(status, code);

    let candidates = body.get("candidates").and_then(Value::as_array);
    if json_mode {
        let extra = candidates.map(|items| json!({ "candidates": items, "httpStatus": status }));
        return err_response(true, command, exit, code, message, extra);
    }

    let mut text = format!("{message}\n  错误码 {code}");
    if let Some(items) = candidates {
        if !items.is_empty() {
            let names = items
                .iter()
                .map(|c| str_field(c, "name").unwrap_or("-"))
                .collect::<Vec<_>>()
                .join("、");
            text.push_str(&format!("\n  候选 {names}"));
        }
    }
    Rendered::err(exit, text)
}

pub fn render_health(json_mode: bool, value: &Value) -> Rendered {
    let data = json!({
        "name": str_field(value, "name").unwrap_or("Fast Window"),
        "version": str_field(value, "version").unwrap_or("-"),
        "profile": str_field(value, "profile").unwrap_or("release"),
        "port": value.get("port").and_then(Value::as_u64),
        "authRequired": value.get("authRequired").and_then(Value::as_bool).unwrap_or(false),
        "apiVersion": str_field(value, "apiVersion").unwrap_or("v1"),
    });
    ok_response(json_mode, "ping", data.clone(), || {
        let name = data["name"].as_str().unwrap_or("Fast Window");
        let version = data["version"].as_str().unwrap_or("-");
        let profile = data["profile"].as_str().unwrap_or("release");
        let port = data["port"]
            .as_u64()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        let auth = if data["authRequired"].as_bool().unwrap_or(false) {
            "已启用"
        } else {
            "未启用"
        };
        format!(
            "Fast Window 控制服务在线\n  宿主     {name} ({profile})\n  版本     {version}\n  监听端口 {port}\n  令牌鉴权 {auth}"
        )
    })
}

pub fn render_apps(json_mode: bool, value: &Value) -> Rendered {
    let list = value
        .get("data")
        .and_then(|d| d.get("apps"))
        .or_else(|| value.get("apps"))
        .and_then(Value::as_array);
    let Some(list) = list else {
        return err_response(
            json_mode,
            "app.list",
            exit_code::TRANSPORT_ERROR,
            "MALFORMED_RESPONSE",
            "应用清单格式不符合预期",
            None,
        );
    };

    ok_response(json_mode, "app.list", json!({ "apps": list }), || {
        if list.is_empty() {
            return "暂无已注册应用".to_string();
        }
        let running = list
            .iter()
            .filter(|e| e.get("running").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let mut lines = vec![
            format!("已注册 {} 个应用，其中 {running} 个运行中", list.len()),
            String::new(),
        ];
        let width = list
            .iter()
            .filter_map(|e| e.get("name").and_then(Value::as_str))
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0);
        for entry in list {
            let name = str_field(entry, "name").unwrap_or("-");
            let id = str_field(entry, "id").unwrap_or("-");
            let is_running = entry.get("running").and_then(Value::as_bool).unwrap_or(false);
            let mark = if is_running { "●" } else { "○" };
            let detail = if is_running {
                match entry.get("pid").and_then(Value::as_u64) {
                    Some(pid) => format!("pid {pid}"),
                    None => str_field(entry, "phase").unwrap_or("运行中").to_string(),
                }
            } else {
                "未运行".to_string()
            };
            lines.push(format!("  {mark} {name:<width$}  {id}  {detail}"));
        }
        lines.join("\n")
    })
}

pub fn render_legacy_action(json_mode: bool, label: &str, status: u16, value: &Value) -> Rendered {
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return render_api_error(json_mode, label, status, value);
    }
    let Some(results) = value.get("results").and_then(Value::as_array) else {
        return err_response(
            json_mode,
            label,
            exit_code::TRANSPORT_ERROR,
            "MALFORMED_RESPONSE",
            "动作响应缺少 results 数组",
            None,
        );
    };
    let failures = results
        .iter()
        .filter(|r| str_field(r, "state") == Some("failed"))
        .count();

    if json_mode {
        let envelope = json!({
            "ok": failures == 0,
            "command": label,
            "data": { "action": value.get("action"), "results": results },
        });
        let text = serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| envelope.to_string());
        return Rendered {
            text,
            exit_code: if failures == 0 {
                exit_code::OK
            } else {
                exit_code::EXECUTION_ERROR
            },
        };
    }

    if results.is_empty() {
        return Rendered::ok("没有需要处理的目标".to_string());
    }
    let text = results
        .iter()
        .map(render_action_item)
        .collect::<Vec<_>>()
        .join("\n");
    Rendered {
        text,
        exit_code: if failures == 0 {
            exit_code::OK
        } else {
            exit_code::EXECUTION_ERROR
        },
    }
}

pub fn render_v1_response(json_mode: bool, command: &str, status: u16, value: &Value) -> Rendered {
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return render_api_error(json_mode, command, status, value);
    }
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    ok_response(json_mode, command, data.clone(), || {
        format_v1_human(command, &data)
    })
}

fn format_v1_human(command: &str, data: &Value) -> String {
    match command {
        "app.register" => {
            let dry = data.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
            let replaced = data.get("replaced").and_then(Value::as_bool).unwrap_or(false);
            let verb = match (dry, replaced) {
                (true, true) => "[预演] 将覆盖原有注册",
                (true, false) => "[预演] 将注册",
                (false, true) => "已覆盖原有注册",
                (false, false) => "已注册",
            };
            format!(
                "✓ {verb} · {} ({}) · 版本 {} · {}",
                str_field(data, "name").unwrap_or("-"),
                str_field(data, "appId").unwrap_or("-"),
                str_field(data, "version").unwrap_or("-"),
                str_field(data, "path").unwrap_or("-")
            )
        }
        "cap.invoke" => {
            let app_id = str_field(data, "appId").unwrap_or("-");
            let cap_id = str_field(data, "capabilityId").unwrap_or("-");
            let text = str_field(data, "text").unwrap_or("");
            format!("✓ {app_id}/{cap_id}\n{text}")
        }
        "host.toast" => format!("✓ 已发送提示：{}", str_field(data, "message").unwrap_or("")),
        "host.window" => format!("✓ 窗口动作已执行：{}", str_field(data, "action").unwrap_or("")),
        "store.list" => format_store_list(data),
        _ => serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string()),
    }
}

fn format_store_list(data: &Value) -> String {
    let Some(apps) = data.get("apps").and_then(Value::as_array) else {
        return serde_json::to_string_pretty(data).unwrap_or_default();
    };
    if apps.is_empty() {
        return "没有匹配的商店应用".to_string();
    }
    let mut lines = vec![format!("商店应用共 {} 个", apps.len()), String::new()];
    for app in apps {
        let id = str_field(app, "id").unwrap_or("-");
        let name = str_field(app, "name").unwrap_or("-");
        let ver = str_field(app, "version").unwrap_or("-");
        let tag = if app.get("updateAvailable").and_then(Value::as_bool).unwrap_or(false) {
            let cur = str_field(app, "installedVersion").unwrap_or("?");
            format!("可更新 {cur} -> {ver}")
        } else if app.get("installed").and_then(Value::as_bool).unwrap_or(false) {
            format!("已安装 {ver}")
        } else {
            format!("未安装 {ver}")
        };
        lines.push(format!("  {id:<22} {name:<18} {tag}"));
    }
    lines.join("\n")
}

fn render_action_item(result: &Value) -> String {
    let name = str_field(result, "name").unwrap_or("-");
    let duration = result
        .get("durationMs")
        .and_then(Value::as_u64)
        .map(|ms| format!(" ({ms} ms)"))
        .unwrap_or_default();
    let state = str_field(result, "state").unwrap_or("");
    let body = match state {
        "stopped" => format!("已停止 · {}", stop_method(str_field(result, "method").unwrap_or(""))),
        "started" => {
            if str_field(result, "launch") == Some("skippedColdStart") {
                "跳过冷启动（只控制已运行应用）".to_string()
            } else {
                "已启动或唤到前台".to_string()
            }
        }
        "restarted" => format!("已重启 · {}", stop_method(str_field(result, "method").unwrap_or(""))),
        "status" => render_status_body(result),
        "folder" => format!("目录 {}", str_field(result, "path").unwrap_or("-")),
        "info" => format!(
            "{} (版本 {} · 类型 {})",
            str_field(result, "path").unwrap_or("-"),
            str_field(result, "version").unwrap_or("-"),
            str_field(result, "appKind").unwrap_or("-")
        ),
        "registered" => {
            let verb = if result.get("replaced").and_then(Value::as_bool).unwrap_or(false) {
                "已覆盖原有注册"
            } else {
                "已注册"
            };
            format!("{verb} · {}", str_field(result, "path").unwrap_or("-"))
        }
        "failed" => return format!("✗ {name}{duration} 失败：{}", str_field(result, "message").unwrap_or("未知错误")),
        _ => serde_json::to_string(result).unwrap_or_default(),
    };
    format!("✓ {name}{duration} {body}")
}

fn render_status_body(result: &Value) -> String {
    if result.get("running").and_then(Value::as_bool).unwrap_or(false) {
        match result.get("pid").and_then(Value::as_u64) {
            Some(pid) => format!("运行中，pid {pid}"),
            None => "运行中".to_string(),
        }
    } else {
        "未运行".to_string()
    }
}

fn stop_method(method: &str) -> &'static str {
    match method {
        "graceful" => "正常退出",
        "killed" => "超时强杀",
        "terminated" => "服务已终止",
        "alreadyStopped" => "未在运行",
        _ => "未知",
    }
}

pub fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
