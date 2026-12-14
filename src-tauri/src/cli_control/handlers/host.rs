//! `/v1/host/*` 处理器：宿主信息、环境变量、设置读写、主窗口控制与 Toast 通知。

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::AppHandle;

use crate::cli_control::handlers::{err_response, ok_data, parse_body, ApiResult};
use crate::windowing::MainWindowFocusMode;

const ALLOWED_SETTINGS_KEYS: [&str; 3] = ["wakeShortcut", "focusMode", "autoStart"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostWindowAction {
    Show,
    Hide,
    Toggle,
    CycleFocusMode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostSettingsPatchRequest {
    #[serde(flatten)]
    patch: Map<String, Value>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostWindowRequest {
    action: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostToastRequest {
    message: String,
}

pub(crate) fn parse_focus_mode(raw: &str) -> Result<MainWindowFocusMode, String> {
    match raw.trim() {
        "autoHide" => Ok(MainWindowFocusMode::AutoHide),
        "normal" => Ok(MainWindowFocusMode::Normal),
        "alwaysOnTop" => Ok(MainWindowFocusMode::AlwaysOnTop),
        other => Err(format!(
            "focusMode 仅支持 autoHide / normal / alwaysOnTop，收到: {other}"
        )),
    }
}

pub(crate) fn parse_window_action(raw: &str) -> Result<HostWindowAction, String> {
    match raw.trim() {
        "show" => Ok(HostWindowAction::Show),
        "hide" => Ok(HostWindowAction::Hide),
        "toggle" => Ok(HostWindowAction::Toggle),
        "cycleFocusMode" | "cycle-focus-mode" => Ok(HostWindowAction::CycleFocusMode),
        other => Err(format!(
            "窗口动作仅支持 show / hide / toggle / cycleFocusMode，收到: {other}"
        )),
    }
}

pub(crate) fn validate_host_settings_patch(patch: &Map<String, Value>) -> Result<(), String> {
    if patch.is_empty() {
        return Err("至少需要提供一项要修改的宿主设置".to_string());
    }
    for (key, value) in patch {
        if !ALLOWED_SETTINGS_KEYS.contains(&key.as_str()) {
            return Err(format!("不支持的宿主设置字段: {key}"));
        }
        match key.as_str() {
            "wakeShortcut" => {
                let s = value
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "wakeShortcut 必须是非空字符串".to_string())?;
                if s.len() > 100 {
                    return Err("wakeShortcut 过长".to_string());
                }
            }
            "focusMode" => {
                let s = value
                    .as_str()
                    .ok_or_else(|| "focusMode 必须是字符串".to_string())?;
                let _ = parse_focus_mode(s)?;
            }
            "autoStart" if !value.is_boolean() => {
                return Err("autoStart 必须是布尔值".to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn validate_toast_message(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("提示消息不能为空".to_string());
    }
    Ok(trimmed.to_string())
}

pub(crate) fn handle_info(app: &AppHandle) -> ApiResult {
    let pkg = app.package_info();
    let control = crate::cli_control::current_status_view(app);
    ok_data(json!({
        "name": pkg.name,
        "version": pkg.version.to_string(),
        "profile": if crate::dev_profile::is_dev_profile() { "dev" } else { "release" },
        "instance": crate::launch_config::current().instance(),
        "dataDir": crate::app_data_dir(app).to_string_lossy().to_string(),
        "appsDir": crate::app_apps_dir(app).to_string_lossy().to_string(),
        "pluginsDir": crate::app_plugins_dir(app).to_string_lossy().to_string(),
        "cliControl": control,
    }))
}

pub(crate) fn format_host_env_vars(raw_vars: Vec<(String, String)>) -> Value {
    let vars = raw_vars
        .into_iter()
        .map(|(name, value)| {
            let masked = if name.to_ascii_uppercase().contains("TOKEN") {
                "…".to_string()
            } else {
                value
            };
            json!({ "name": name, "value": masked })
        })
        .collect::<Vec<_>>();
    json!({ "vars": vars })
}

pub(crate) fn handle_env() -> ApiResult {
    ok_data(format_host_env_vars(
        crate::service_platform::host_service_env_vars(),
    ))
}

pub(crate) fn handle_settings_get(app: &AppHandle) -> ApiResult {
    ok_data(current_settings_snapshot(app))
}

pub(crate) fn handle_settings_set(body: &[u8], app: &AppHandle) -> ApiResult {
    let mut req: HostSettingsPatchRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    req.patch.remove("dryRun");
    if let Err(error) = validate_host_settings_patch(&req.patch) {
        return err_response(400, "INVALID_SETTINGS", error);
    }

    let before = current_settings_snapshot(app);
    if req.dry_run {
        let mut after = before.clone();
        if let Some(obj) = after.as_object_mut() {
            for (k, v) in &req.patch {
                if k == "autoStart" {
                    if let Some(auto) = obj.get_mut("autoStart").and_then(Value::as_object_mut) {
                        auto.insert("enabled".to_string(), v.clone());
                    }
                } else {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        return ok_data(json!({
            "dryRun": true,
            "before": before,
            "after": after,
        }));
    }

    if let Some(shortcut) = req.patch.get("wakeShortcut").and_then(Value::as_str) {
        if let Err(error) = crate::set_wake_shortcut_internal(app, shortcut.to_string()) {
            return err_response(400, "SETTINGS_UPDATE_FAILED", error);
        }
    }
    if let Some(mode_raw) = req.patch.get("focusMode").and_then(Value::as_str) {
        let mode = match parse_focus_mode(mode_raw) {
            Ok(mode) => mode,
            Err(error) => return err_response(400, "INVALID_SETTINGS", error),
        };
        if let Err(error) = crate::set_main_window_focus_mode_internal(app, mode) {
            return err_response(400, "SETTINGS_UPDATE_FAILED", error);
        }
    }
    if let Some(enabled) = req.patch.get("autoStart").and_then(Value::as_bool) {
        if let Err(error) = crate::set_auto_start_internal(app, enabled) {
            return err_response(400, "SETTINGS_UPDATE_FAILED", error);
        }
    }

    let after = current_settings_snapshot(app);
    ok_data(json!({
        "dryRun": false,
        "before": before,
        "after": after,
    }))
}

pub(crate) fn handle_window(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: HostWindowRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let action = match parse_window_action(&req.action) {
        Ok(action) => action,
        Err(error) => return err_response(400, "INVALID_ACTION", error),
    };

    match action {
        HostWindowAction::Show => {
            crate::show_main_window(app);
            ok_data(json!({ "action": "show", "applied": true }))
        }
        HostWindowAction::Hide => {
            crate::hide_main_window(app);
            ok_data(json!({ "action": "hide", "applied": true }))
        }
        HostWindowAction::Toggle => {
            crate::handle_wake_shortcut(app);
            ok_data(json!({ "action": "toggle", "applied": true }))
        }
        HostWindowAction::CycleFocusMode => match crate::cycle_main_window_focus_mode_internal(app) {
            Ok(next) => ok_data(json!({
                "action": "cycleFocusMode",
                "applied": true,
                "focusMode": next,
            })),
            Err(error) => err_response(500, "WINDOW_ACTION_FAILED", error),
        },
    }
}

pub(crate) fn handle_toast(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: HostToastRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let message = match validate_toast_message(&req.message) {
        Ok(message) => message,
        Err(error) => return err_response(400, "INVALID_ARGUMENT", error),
    };
    crate::host_primitives::emit_toast(app, message.clone());
    ok_data(json!({ "message": message, "sent": true }))
}

fn current_settings_snapshot(app: &AppHandle) -> Value {
    let wake_shortcut = crate::get_wake_shortcut_internal(app);
    let focus_mode = crate::get_main_window_focus_mode_internal(app);
    let auto_start = crate::get_auto_start_internal(app);
    let cli_control = crate::cli_control::current_status_view(app);
    json!({
        "wakeShortcut": wake_shortcut,
        "focusMode": focus_mode,
        "autoStart": auto_start,
        "cliControl": cli_control,
    })
}
