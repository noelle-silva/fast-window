//! 把 dev 控制台的 JSON 响应渲染成人能读的文字。
//!
//! 契约由宿主定义，这里只做解释：同一个 `ok` 字段判成败，
//! 结果按 `state` 分派，未知 state 就如实打印原始 JSON 而不是猜测。

use serde_json::Value;

/// 渲染之后的文本与进程退出码。
pub struct Rendered {
    pub text: String,
    pub exit_code: i32,
}

impl Rendered {
    pub fn ok(text: String) -> Self {
        Self { text, exit_code: 0 }
    }

    pub fn failed(text: String) -> Self {
        Self { text, exit_code: 1 }
    }

    /// 失败时补一行「这是哪个动作的失败」；成功结果不需要这行噪声。
    pub fn with_context(self, label: &str) -> Self {
        if self.exit_code == 0 {
            return self;
        }
        Self {
            text: format!("{}\n  动作 {label}", self.text),
            exit_code: self.exit_code,
        }
    }
}

/// 渲染 `/health` 的响应。
pub fn health(value: &Value) -> Rendered {
    let name = string_field(value, "name").unwrap_or("Fast Window");
    let version = string_field(value, "version").unwrap_or("-");
    let port = value
        .get("port")
        .and_then(Value::as_u64)
        .map(|port| port.to_string())
        .unwrap_or_else(|| "-".to_string());
    Rendered::ok(format!(
        "dev 控制台在线\n  应用     {name}\n  版本     {version}\n  监听端口 {port}"
    ))
}

/// 渲染 `/apps` 的响应。
pub fn apps(value: &Value) -> Rendered {
    let Some(list) = value.get("apps").and_then(Value::as_array) else {
        return Rendered::failed(format!("应用清单格式不符合预期：{value}"));
    };
    if list.is_empty() {
        return Rendered::ok("暂无已注册应用".to_string());
    }

    let mut lines = Vec::with_capacity(list.len() + 1);
    let running = list
        .iter()
        .filter(|entry| entry.get("running").and_then(Value::as_bool).unwrap_or(false))
        .count();
    lines.push(format!(
        "已注册 {} 个应用，其中 {running} 个运行中",
        list.len()
    ));
    lines.push(String::new());

    let width = list
        .iter()
        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
        .map(str::chars)
        .map(Iterator::count)
        .max()
        .unwrap_or(0);

    for entry in list {
        let name = string_field(entry, "name").unwrap_or("-");
        let id = string_field(entry, "id").unwrap_or("-");
        let is_running = entry
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mark = if is_running { "●" } else { "○" };
        let detail = if is_running {
            match entry.get("pid").and_then(Value::as_u64) {
                Some(pid) => format!("pid {pid}"),
                None => string_field(entry, "phase").unwrap_or("运行中").to_string(),
            }
        } else {
            "未运行".to_string()
        };
        lines.push(format!("  {mark} {name:<width$}  {id}  {detail}"));
    }

    Rendered::ok(lines.join("\n"))
}

/// 渲染 `/actions` 的响应：成功与失败共用同一个入口。
pub fn action(value: &Value) -> Rendered {
    // 成败判定只有 `ok` 一个字段，与窗口侧口径一致。
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Rendered::failed(render_error(value));
    }

    let Some(results) = value.get("results").and_then(Value::as_array) else {
        return Rendered::failed(format!("动作响应格式不符合预期：{value}"));
    };
    if results.is_empty() {
        return Rendered::ok("没有需要处理的目标".to_string());
    }

    let mut lines = Vec::with_capacity(results.len());
    let mut failures = 0usize;
    for result in results {
        let line = render_result(result);
        if result.get("state").and_then(Value::as_str) == Some("failed") {
            failures += 1;
        }
        lines.push(line);
    }

    let text = lines.join("\n");
    if failures > 0 {
        Rendered::failed(text)
    } else {
        Rendered::ok(text)
    }
}

fn render_result(result: &Value) -> String {
    let name = string_field(result, "name").unwrap_or("-");
    let duration = result
        .get("durationMs")
        .and_then(Value::as_u64)
        .map(|ms| format!(" ({ms} ms)"))
        .unwrap_or_default();

    let state = result.get("state").and_then(Value::as_str).unwrap_or("");
    let body = match state {
        "stopped" => {
            let method = string_field(result, "method").unwrap_or("");
            format!("已停止 · {}", stop_method_text(method))
        }
        "started" => {
            let launch = string_field(result, "launch").unwrap_or("");
            let text = if launch == "skippedColdStart" {
                "跳过冷启动（当前策略只控制已运行应用）"
            } else {
                "已启动或唤到前台"
            };
            text.to_string()
        }
        "restarted" => {
            let method = string_field(result, "method").unwrap_or("");
            format!("已重启 · {}", stop_method_text(method))
        }
        "status" => {
            let running = result
                .get("running")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if running {
                let pid = result
                    .get("pid")
                    .and_then(Value::as_u64)
                    .map(|pid| format!("，pid {pid}"))
                    .unwrap_or_default();
                format!("运行中{pid}")
            } else {
                "未运行".to_string()
            }
        }
        "folder" => format!(
            "目录 {}",
            string_field(result, "path").unwrap_or("-")
        ),
        "info" => {
            let path = string_field(result, "path").unwrap_or("-");
            let version = string_field(result, "version").unwrap_or("-");
            let kind = string_field(result, "appKind").unwrap_or("-");
            format!("{path}\n      版本 {version} · 类型 {kind}")
        }
        "capability" => {
            let items = result
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                "未声明能力 API".to_string()
            } else {
                let titles = items
                    .iter()
                    .map(|item| string_field(item, "title").unwrap_or("-").to_string())
                    .collect::<Vec<_>>()
                    .join("、");
                format!("{} 项能力：{titles}", items.len())
            }
        }
        "env" => {
            let vars = result
                .get("vars")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if vars.is_empty() {
                "宿主尚未注入任何变量".to_string()
            } else {
                let rows = vars
                    .iter()
                    .map(|var| {
                        format!(
                            "      {} = {}",
                            string_field(var, "name").unwrap_or("-"),
                            string_field(var, "value").unwrap_or("-")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("{} 个变量\n{rows}", vars.len())
            }
        }
        "registered" => {
            let path = string_field(result, "path").unwrap_or("-");
            let version = string_field(result, "version").unwrap_or("-");
            let kind = string_field(result, "appKind").unwrap_or("-");
            let replaced = result
                .get("replaced")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let verb = if replaced {
                "已覆盖原有注册"
            } else {
                "已注册"
            };
            format!("{verb}\n      {path}\n      版本 {version} · 类型 {kind}")
        }
        "failed" => {
            let message = string_field(result, "message").unwrap_or("未知错误");
            return format!("✗ {name}{duration} 失败：{message}");
        }
        _ => {
            // 未知状态不猜测语义：原样交出来，避免用错误文案掩盖契约变化。
            return format!("{name}{duration} 未识别的结果：{result}");
        }
    };

    let mark = if state == "failed" { "✗" } else { "✓" };
    format!("{mark} {name}{duration} {body}")
}

fn stop_method_text(method: &str) -> &'static str {
    match method {
        "graceful" => "正常退出",
        "killed" => "超时未退出，已兜底强杀",
        "terminated" => "服务类应用已终止",
        "alreadyStopped" => "本就没在运行",
        _ => "结果未知",
    }
}

fn render_error(value: &Value) -> String {
    let code = string_field(value, "code").unwrap_or("UNKNOWN");
    let message = string_field(value, "message")
        .or_else(|| string_field(value, "error"))
        .unwrap_or("请求被拒绝");

    let mut text = format!("{message}\n  错误码 {code}");

    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        if !candidates.is_empty() {
            let names = candidates
                .iter()
                .map(|candidate| string_field(candidate, "name").unwrap_or("-"))
                .collect::<Vec<_>>()
                .join("、");
            text.push_str(&format!("\n  候选 {names}"));
        }
    }

    text
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn health_reports_listening_port() {
        let rendered = health(&json!({
            "ok": true,
            "name": "Fast Window-dev",
            "version": "1.9.4",
            "port": 50001
        }));
        assert_eq!(rendered.exit_code, 0);
        assert!(rendered.text.contains("50001"));
        assert!(rendered.text.contains("1.9.4"));
    }

    #[test]
    fn error_response_uses_message_and_code() {
        let rendered = action(&json!({
            "ok": false,
            "code": "TARGET_AMBIGUOUS",
            "message": "「ai」匹配到多个应用",
            "candidates": [{"appId": "ai-draw", "name": "AI Draw"}]
        }));
        assert_eq!(rendered.exit_code, 1);
        assert!(rendered.text.contains("匹配到多个应用"));
        assert!(rendered.text.contains("TARGET_AMBIGUOUS"));
        assert!(rendered.text.contains("AI Draw"));
    }

    #[test]
    fn stop_result_explains_fallback_kill() {
        let rendered = action(&json!({
            "ok": true,
            "action": "stop",
            "results": [{
                "appId": "venera",
                "name": "Venera",
                "durationMs": 2510,
                "state": "stopped",
                "method": "killed"
            }]
        }));
        assert_eq!(rendered.exit_code, 0);
        assert!(rendered.text.contains("Venera"));
        assert!(rendered.text.contains("兜底强杀"));
        assert!(rendered.text.contains("2510"));
    }

    #[test]
    fn failed_result_turns_exit_code_nonzero() {
        let rendered = action(&json!({
            "ok": true,
            "action": "stop",
            "results": [{
                "appId": "venera",
                "name": "Venera",
                "durationMs": 3,
                "state": "failed",
                "message": "进程仍在运行"
            }]
        }));
        assert_eq!(rendered.exit_code, 1);
        assert!(rendered.text.contains("进程仍在运行"));
    }

    #[test]
    fn registered_result_distinguishes_create_and_replace() {
        let base = json!({
            "appId": "venera",
            "name": "Venera",
            "durationMs": 8,
            "state": "registered",
            "path": "D:\\apps\\venera\\venera.exe",
            "version": "1.2.3",
            "appKind": "desktop-app",
            "replaced": false
        });
        assert!(action(&json!({"ok": true, "results": [base]}))
            .text
            .contains("已注册"));

        let replaced = json!({
            "appId": "venera",
            "name": "Venera",
            "durationMs": 8,
            "state": "registered",
            "path": "D:\\apps\\venera\\venera.exe",
            "version": "1.2.3",
            "appKind": "desktop-app",
            "replaced": true
        });
        assert!(action(&json!({"ok": true, "results": [replaced]}))
            .text
            .contains("已覆盖原有注册"));
    }

    #[test]
    fn unknown_state_prints_raw_json_instead_of_guessing() {
        let rendered = action(&json!({
            "ok": true,
            "results": [{
                "appId": "x",
                "name": "X",
                "durationMs": 1,
                "state": "brand-new-state"
            }]
        }));
        assert!(rendered.text.contains("brand-new-state"));
        assert!(rendered.text.contains("未识别"));
    }

    #[test]
    fn empty_action_results_are_reported_plainly() {
        let rendered = action(&json!({"ok": true, "action": "stop", "results": []}));
        assert_eq!(rendered.exit_code, 0);
        assert!(rendered.text.contains("没有需要处理的目标"));
    }

    #[test]
    fn apps_listing_marks_running_state() {
        let rendered = apps(&json!({
            "ok": true,
            "apps": [
                {"id": "venera", "name": "Venera", "running": true, "pid": 4242},
                {"id": "folders", "name": "Folders", "running": false}
            ]
        }));
        assert!(rendered.text.contains("已注册 2 个应用，其中 1 个运行中"));
        assert!(rendered.text.contains("● Venera"));
        assert!(rendered.text.contains("pid 4242"));
        assert!(rendered.text.contains("○ Folders"));
    }
}
