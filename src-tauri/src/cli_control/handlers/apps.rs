//! `/v1/apps/*` 处理器：应用注册信息查看/修改/取消注册与宿主快捷命令管理。

use std::str::FromStr;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::Shortcut;

use crate::app_capabilities::{describe_app_host_shortcuts, AppCapabilityLaunchPolicy};
use crate::app_lifecycle::manager::{app_status_inner, app_stop_with_mode, AppLifecycleManager, AppStopMode};
use crate::app_lifecycle::{AppLaunchOptions, RegisteredAppLaunchConfig};
use crate::app_registry::{
    app_registry_remove, app_registry_update, load_registered_app_record,
    load_registered_app_records, upsert_registered_app_record,
};
use crate::cli_control::handlers::{err_response, ok_data, parse_body, resolve_single_app, ApiResult};

const ALLOWED_PATCH_KEYS: [&str; 12] = [
    "name",
    "icon",
    "path",
    "displayMode",
    "hotkey",
    "hotkeyLaunchBehavior",
    "autoStart",
    "windowX",
    "windowY",
    "windowWidth",
    "windowHeight",
    "commands",
];

const HIDDEN_POSITION_THRESHOLD: i64 = -9_000;
const MAX_ABS_POSITION: i64 = 100_000;
const MIN_WINDOW_WIDTH: u64 = 200;
const MIN_WINDOW_HEIGHT: u64 = 150;
const MAX_WINDOW_SIZE: u64 = 20_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetRequest {
    target: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterRequest {
    path: String,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateRequest {
    target: String,
    patch: Map<String, Value>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnregisterRequest {
    target: String,
    #[serde(default)]
    stop_first: bool,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShortcutListRequest {
    target: String,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    wake: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShortcutUpsertInput {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) hotkey: Option<String>,
    #[serde(default)]
    pub(crate) icon: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShortcutUpsertRequest {
    target: String,
    shortcut: ShortcutUpsertInput,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShortcutRemoveRequest {
    target: String,
    shortcut_id: String,
    #[serde(default)]
    dry_run: bool,
}

pub(crate) fn handle_list(app: &AppHandle, lifecycle: &Arc<AppLifecycleManager>) -> ApiResult {
    let records = match load_registered_app_records(app) {
        Ok(records) => records,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    };
    let apps = records
        .into_iter()
        .map(|record| attach_runtime_status(record, lifecycle))
        .collect::<Vec<_>>();
    ok_data(json!({ "apps": apps }))
}

pub(crate) fn handle_get(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: TargetRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let Some(record) = (match load_registered_app_record(app, &entry.id) {
        Ok(record) => record,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    }) else {
        return err_response(404, "TARGET_NOT_FOUND", format!("找不到应用「{}」", entry.id));
    };
    ok_data(attach_runtime_status(record, lifecycle))
}

/// 构造 CLI 注册记录：新应用默认不添加快捷图标（`commands: []`），
/// 重复注册既有应用时保留其宿主配置与用户已登记的快捷命令。
pub(crate) fn build_cli_register_record(
    info: &crate::app_installer::InstalledAppInfo,
    existing: Option<&Value>,
) -> Value {
    let mut record = json!({
        "id": info.id,
        "name": info.name,
        "icon": info.icon,
        "path": info.path,
        "displayMode": "default",
        "autoStart": false,
        "commands": [],
    });
    if let (Some(old), Some(new_obj)) = (
        existing.and_then(Value::as_object),
        record.as_object_mut(),
    ) {
        for key in [
            "displayMode",
            "hotkey",
            "hotkeyLaunchBehavior",
            "autoStart",
            "windowX",
            "windowY",
            "windowWidth",
            "windowHeight",
        ] {
            if let Some(val) = old.get(key) {
                new_obj.insert(key.to_string(), val.clone());
            }
        }
        if let Some(commands) = old.get("commands").filter(|value| value.is_array()) {
            new_obj.insert("commands".to_string(), commands.clone());
        }
    }
    record
}

pub(crate) fn handle_register(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: RegisterRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let exe_path = req.path.trim();
    if exe_path.is_empty() {
        return err_response(400, "INVALID_ARGUMENT", "path 不能为空");
    }
    let info = match crate::app_installer::resolve_installed_app_info(std::path::Path::new(exe_path)) {
        Ok(Some(info)) => info,
        Ok(None) => {
            return err_response(
                404,
                "MANIFEST_NOT_FOUND",
                format!("无法定位该应用的 fw-app.json（输入路径：{exe_path}）"),
            )
        }
        Err(error) => return err_response(400, "INVALID_APP", error),
    };
    let existing = match load_registered_app_record(app, &info.id) {
        Ok(existing) => existing,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    };
    let replaced = existing.is_some();
    if !req.dry_run {
        let record = build_cli_register_record(&info, existing.as_ref());
        if let Err(error) = upsert_registered_app_record(app, record) {
            return err_response(400, "REGISTER_FAILED", error);
        }
    }
    ok_data(json!({
        "appId": info.id,
        "name": info.name,
        "path": info.path,
        "version": info.version,
        "appKind": info.app_kind,
        "replaced": replaced,
        "dryRun": req.dry_run,
    }))
}

pub(crate) fn handle_update(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: UpdateRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let patch = match validate_app_patch(&req.patch) {
        Ok(patch) => patch,
        Err(error) => return err_response(400, "INVALID_PATCH", error),
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let Some(before) = (match load_registered_app_record(app, &entry.id) {
        Ok(record) => record,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    }) else {
        return err_response(404, "TARGET_NOT_FOUND", format!("找不到应用「{}」", entry.id));
    };

    let preview = preview_app_patch(&before, &patch);
    if req.dry_run {
        return ok_data(json!({
            "appId": entry.id,
            "dryRun": true,
            "before": before,
            "after": preview,
        }));
    }

    if let Err(error) = app_registry_update(app.clone(), entry.id.clone(), patch) {
        return err_response(400, "UPDATE_FAILED", error);
    }
    let after = load_registered_app_record(app, &entry.id)
        .ok()
        .flatten()
        .unwrap_or(preview);
    ok_data(json!({
        "appId": entry.id,
        "dryRun": false,
        "before": before,
        "after": after,
    }))
}

pub(crate) fn handle_unregister(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: UnregisterRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let running = app_status_inner(lifecycle, &entry.id)
        .map(|s| s.running)
        .unwrap_or(false);

    if req.dry_run {
        return ok_data(json!({
            "appId": entry.id,
            "name": entry.name,
            "running": running,
            "stopFirst": req.stop_first,
            "removed": false,
            "dryRun": true,
        }));
    }

    if req.stop_first && running {
        if let Err(error) = tauri::async_runtime::block_on(app_stop_with_mode(
            lifecycle,
            entry.id.clone(),
            AppStopMode::Graceful,
        )) {
            return err_response(500, "STOP_FAILED", format!("停止应用失败: {error}"));
        }
    }

    if let Err(error) = app_registry_remove(app.clone(), entry.id.clone()) {
        return err_response(400, "UNREGISTER_FAILED", error);
    }
    ok_data(json!({
        "appId": entry.id,
        "name": entry.name,
        "removed": true,
        "dryRun": false,
    }))
}

pub(crate) fn handle_shortcuts_list(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: ShortcutListRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let Some(record) = (match load_registered_app_record(app, &entry.id) {
        Ok(record) => record,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    }) else {
        return err_response(404, "TARGET_NOT_FOUND", format!("找不到应用「{}」", entry.id));
    };

    let registered = record
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if !req.live {
        return ok_data(json!({
            "appId": entry.id,
            "name": entry.name,
            "registered": registered,
        }));
    }

    let launch_cfg = match launch_config_from_record(&record) {
        Ok(cfg) => cfg,
        Err(error) => return err_response(400, "INVALID_APP", error),
    };
    let policy = if req.wake {
        AppCapabilityLaunchPolicy::AllowLaunch
    } else {
        AppCapabilityLaunchPolicy::RunningOnly
    };
    let live = match tauri::async_runtime::block_on(describe_app_host_shortcuts(
        app.clone(),
        lifecycle.clone(),
        &launch_cfg,
        AppLaunchOptions::default(),
        policy,
    )) {
        Ok(items) => items,
        Err(error) => return err_response(400, "LIVE_QUERY_FAILED", error),
    };
    ok_data(json!({
        "appId": entry.id,
        "name": entry.name,
        "registered": registered,
        "live": live,
    }))
}

pub(crate) fn handle_shortcuts_upsert(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: ShortcutUpsertRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let Some(record) = (match load_registered_app_record(app, &entry.id) {
        Ok(record) => record,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    }) else {
        return err_response(404, "TARGET_NOT_FOUND", format!("找不到应用「{}」", entry.id));
    };

    let existing = record
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let (next_commands, replaced) = match apply_shortcut_upsert(&existing, &req.shortcut) {
        Ok(res) => res,
        Err(error) => return err_response(400, "INVALID_SHORTCUT", error),
    };

    if !req.dry_run {
        let mut patch = Map::new();
        patch.insert("commands".to_string(), Value::Array(next_commands.clone()));
        if let Err(error) = app_registry_update(app.clone(), entry.id.clone(), patch) {
            return err_response(400, "UPDATE_FAILED", error);
        }
    }

    ok_data(json!({
        "appId": entry.id,
        "shortcutId": req.shortcut.id.trim(),
        "replaced": replaced,
        "dryRun": req.dry_run,
        "commands": next_commands,
    }))
}

pub(crate) fn handle_shortcuts_remove(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: ShortcutRemoveRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let entry = match resolve_single_app(app, &req.target) {
        Ok(entry) => entry,
        Err(resp) => return resp,
    };
    let Some(record) = (match load_registered_app_record(app, &entry.id) {
        Ok(record) => record,
        Err(error) => return err_response(500, "CATALOG_UNAVAILABLE", error),
    }) else {
        return err_response(404, "TARGET_NOT_FOUND", format!("找不到应用「{}」", entry.id));
    };

    let existing = record
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let next_commands = match apply_shortcut_remove(&existing, &req.shortcut_id) {
        Ok(res) => res,
        Err(error) => return err_response(404, "SHORTCUT_NOT_FOUND", error),
    };

    if !req.dry_run {
        let mut patch = Map::new();
        patch.insert("commands".to_string(), Value::Array(next_commands.clone()));
        if let Err(error) = app_registry_update(app.clone(), entry.id.clone(), patch) {
            return err_response(400, "UPDATE_FAILED", error);
        }
    }

    ok_data(json!({
        "appId": entry.id,
        "shortcutId": req.shortcut_id.trim(),
        "removed": !req.dry_run,
        "dryRun": req.dry_run,
        "commands": next_commands,
    }))
}

pub(crate) fn launch_config_from_record(record: &Value) -> Result<RegisteredAppLaunchConfig, String> {
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "应用记录缺少 id".to_string())?
        .to_string();
    let path = record
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("应用「{id}」缺少可执行文件路径"))?
        .to_string();
    let display_mode = record
        .get("displayMode")
        .and_then(Value::as_str)
        .map(str::to_string);
    let window_width = record
        .get("windowWidth")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let window_height = record
        .get("windowHeight")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok());
    let window_x = record
        .get("windowX")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let window_y = record
        .get("windowY")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let auto_start = record
        .get("autoStart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(RegisteredAppLaunchConfig {
        id,
        path,
        display_mode,
        window_width,
        window_height,
        window_x,
        window_y,
        auto_start,
    })
}

fn attach_runtime_status(mut record: Value, lifecycle: &Arc<AppLifecycleManager>) -> Value {
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let status = app_status_inner(lifecycle, &id).ok();
    if let Some(obj) = record.as_object_mut() {
        obj.insert(
            "running".to_string(),
            Value::Bool(status.as_ref().map(|s| s.running).unwrap_or(false)),
        );
        if let Some(phase) = status.as_ref().and_then(|s| s.phase) {
            if let Ok(val) = serde_json::to_value(phase) {
                obj.insert("phase".to_string(), val);
            }
        }
        if let Some(pid) = status.as_ref().and_then(|s| s.pid) {
            obj.insert("pid".to_string(), Value::from(pid));
        }
        if let Some(started_at) = status.as_ref().and_then(|s| s.started_at) {
            obj.insert("startedAt".to_string(), Value::from(started_at));
        }
    }
    record
}

/// 严格校验应用注册信息的修改补丁：拒绝未知字段与非法值，避免静默忽略拼写错误。
pub(crate) fn validate_app_patch(patch: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    if patch.is_empty() {
        return Err("修改补丁不能为空".to_string());
    }
    let mut normalized = Map::new();
    for (key, value) in patch {
        if key == "id" {
            return Err("不允许通过 update 修改应用 id".to_string());
        }
        if !ALLOWED_PATCH_KEYS.contains(&key.as_str()) {
            return Err(format!("不支持的注册信息字段: {key}"));
        }
        let validated = validate_patch_field(key, value)?;
        normalized.insert(key.clone(), validated);
    }
    Ok(normalized)
}

fn validate_patch_field(key: &str, value: &Value) -> Result<Value, String> {
    match key {
        "name" | "path" => validate_non_empty_string(key, value),
        "icon" => value
            .as_str()
            .map(|s| Value::String(s.trim().to_string()))
            .ok_or_else(|| "icon 必须是字符串".to_string()),
        "displayMode" => validate_display_mode(value),
        "hotkey" => validate_optional_hotkey(value),
        "hotkeyLaunchBehavior" => validate_optional_launch_behavior(value),
        "autoStart" => value
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| "autoStart 必须是布尔值".to_string()),
        "windowX" | "windowY" => validate_window_position(key, value),
        "windowWidth" => validate_window_size(key, value, MIN_WINDOW_WIDTH),
        "windowHeight" => validate_window_size(key, value, MIN_WINDOW_HEIGHT),
        "commands" => {
            if value.is_array() {
                Ok(value.clone())
            } else {
                Err("commands 必须是数组".to_string())
            }
        }
        _ => Err(format!("不支持的注册信息字段: {key}")),
    }
}

fn validate_non_empty_string(key: &str, value: &Value) -> Result<Value, String> {
    let text = value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{key} 必须是非空字符串"))?;
    Ok(Value::String(text.to_string()))
}

fn validate_display_mode(value: &Value) -> Result<Value, String> {
    let mode = value
        .as_str()
        .map(str::trim)
        .ok_or_else(|| "displayMode 必须是字符串".to_string())?;
    if !matches!(mode, "default" | "window" | "top") {
        return Err(format!("displayMode 仅支持 default / window / top，收到: {mode}"));
    }
    Ok(Value::String(mode.to_string()))
}

fn validate_optional_hotkey(value: &Value) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let raw = value
        .as_str()
        .map(str::trim)
        .ok_or_else(|| "hotkey 必须是字符串或 null".to_string())?;
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    Shortcut::from_str(raw).map_err(|e| format!("hotkey 格式不合法「{raw}」: {e}"))?;
    Ok(Value::String(raw.to_string()))
}

fn validate_optional_launch_behavior(value: &Value) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let raw = value
        .as_str()
        .map(str::trim)
        .ok_or_else(|| "hotkeyLaunchBehavior 必须是字符串或 null".to_string())?;
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if !matches!(raw, "launch" | "runningOnly") {
        return Err(format!(
            "hotkeyLaunchBehavior 仅支持 launch / runningOnly，收到: {raw}"
        ));
    }
    Ok(Value::String(raw.to_string()))
}

fn validate_window_position(key: &str, value: &Value) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let pos = value
        .as_i64()
        .ok_or_else(|| format!("{key} 必须是整数或 null"))?;
    if pos <= HIDDEN_POSITION_THRESHOLD || pos.abs() > MAX_ABS_POSITION {
        return Err(format!("{key} 超出有效范围: {pos}"));
    }
    Ok(Value::from(pos))
}

fn validate_window_size(key: &str, value: &Value, min_value: u64) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    let size = value
        .as_u64()
        .ok_or_else(|| format!("{key} 必须是正整数或 null"))?;
    if size < min_value || size > MAX_WINDOW_SIZE {
        return Err(format!("{key} 必须在 {min_value}-{MAX_WINDOW_SIZE} 之间，收到: {size}"));
    }
    Ok(Value::from(size))
}

/// 纯函数预览补丁生效后的注册信息（供 `--dry-run` 使用）。
pub(crate) fn preview_app_patch(before: &Value, patch: &Map<String, Value>) -> Value {
    let mut after = before.clone();
    if let Some(record) = after.as_object_mut() {
        for (key, value) in patch {
            if value.is_null() {
                record.remove(key);
            } else {
                record.insert(key.clone(), value.clone());
            }
        }
    }
    after
}

pub(crate) fn apply_shortcut_upsert(
    existing: &[Value],
    input: &ShortcutUpsertInput,
) -> Result<(Vec<Value>, bool), String> {
    let id = input.id.trim();
    if id.is_empty() || !crate::is_safe_id(id) {
        return Err(format!("快捷命令 id 不合法: {id}"));
    }
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 80 {
        return Err("快捷命令标题必须为 1-80 个字符".to_string());
    }
    let mut item = Map::new();
    item.insert("id".to_string(), Value::String(id.to_string()));
    item.insert("title".to_string(), Value::String(title.to_string()));
    if let Some(hotkey) = input.hotkey.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Shortcut::from_str(hotkey).map_err(|e| format!("快捷命令快捷键格式不合法: {e}"))?;
        item.insert("hotkey".to_string(), Value::String(hotkey.to_string()));
    }
    if let Some(icon) = input.icon.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        item.insert("icon".to_string(), Value::String(icon.to_string()));
    }

    let mut next = existing.to_vec();
    let mut replaced = false;
    for slot in &mut next {
        if slot.get("id").and_then(Value::as_str).map(str::trim) == Some(id) {
            *slot = Value::Object(item.clone());
            replaced = true;
            break;
        }
    }
    if !replaced {
        next.push(Value::Object(item));
    }
    Ok((next, replaced))
}

pub(crate) fn apply_shortcut_remove(existing: &[Value], shortcut_id: &str) -> Result<Vec<Value>, String> {
    let id = shortcut_id.trim();
    if id.is_empty() || !crate::is_safe_id(id) {
        return Err(format!("快捷命令 id 不合法: {id}"));
    }
    let before_len = existing.len();
    let next: Vec<Value> = existing
        .iter()
        .filter(|slot| slot.get("id").and_then(Value::as_str).map(str::trim) != Some(id))
        .cloned()
        .collect();
    if next.len() == before_len {
        return Err(format!("未找到快捷命令「{id}」"));
    }
    Ok(next)
}
