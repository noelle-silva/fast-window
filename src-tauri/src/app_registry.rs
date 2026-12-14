use std::collections::HashMap;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::{AppHandle, Emitter};
use tauri_plugin_global_shortcut::Shortcut;

const REGISTRY_KEY: &str = "registeredApps";
const REGISTERED_APPS_CHANGED_EVENT: &str = "fast-window:registered-apps-changed";
const COMMAND_ICON_DATA_URL_MAX_LEN: usize = 700 * 1024;
/// 应用侧内容键：默认值在首次安装时由应用清单写入注册信息，之后以注册信息为准、允许用户编辑。
const APP_CONTENT_KEYS: [&str; 2] = ["name", "icon"];
/// 宿主配置键：由宿主持久化，只由用户操作改变，商店更新不得改动。
/// 窗口模式属于宿主配置，应用侧不再声明。
const HOST_CONFIG_KEYS: [&str; 8] = [
    "displayMode",
    "hotkey",
    "hotkeyLaunchBehavior",
    "autoStart",
    "windowX",
    "windowY",
    "windowWidth",
    "windowHeight",
];
const HIDDEN_POSITION_THRESHOLD: i32 = -9_000;
const MAX_ABS_POSITION: i32 = 100_000;
const MIN_WINDOW_WIDTH: u32 = 200;
const MIN_WINDOW_HEIGHT: u32 = 150;
const MAX_WINDOW_SIZE: u32 = 20_000;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppWindowBounds {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppRuntimeDeclaration {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hotkey: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) config_fields: Vec<AppCapabilityConfigField>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppCapabilityConfigField {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) option_source: String,
}

#[derive(Clone, Debug)]
struct AppCapabilityConfigFieldInput {
    id: Option<String>,
    label: Option<String>,
    option_source: Option<String>,
}

impl From<AppCapabilityConfigField> for AppCapabilityConfigFieldInput {
    fn from(field: AppCapabilityConfigField) -> Self {
        Self {
            id: Some(field.id),
            label: Some(field.label),
            option_source: Some(field.option_source),
        }
    }
}

fn without_app_runtime_declarations(mut value: Value) -> Value {
    if let Some(record) = value.as_object_mut() {
        record.remove("availableCommands");
        record.remove("capabilities");
        record.remove("hostShortcuts");
    }
    value
}

impl AppWindowBounds {
    pub(crate) fn from_value(value: &Value) -> Option<Self> {
        let x = i32::try_from(value.get("x")?.as_i64()?).ok()?;
        let y = i32::try_from(value.get("y")?.as_i64()?).ok()?;
        let width = u32::try_from(value.get("width")?.as_u64()?).ok()?;
        let height = u32::try_from(value.get("height")?.as_u64()?).ok()?;
        let bounds = Self {
            x,
            y,
            width,
            height,
        };
        bounds.is_valid().then_some(bounds)
    }

    fn is_valid(self) -> bool {
        if self.x <= HIDDEN_POSITION_THRESHOLD || self.y <= HIDDEN_POSITION_THRESHOLD {
            return false;
        }
        if self.x.abs() > MAX_ABS_POSITION || self.y.abs() > MAX_ABS_POSITION {
            return false;
        }
        if self.width < MIN_WINDOW_WIDTH || self.height < MIN_WINDOW_HEIGHT {
            return false;
        }
        self.width <= MAX_WINDOW_SIZE && self.height <= MAX_WINDOW_SIZE
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisteredAppsChangedPayload {
    app_id: String,
    reason: &'static str,
    window_bounds: AppWindowBounds,
}

fn emit_registry_changed(app: &AppHandle) {
    let _ = app.emit(
        REGISTERED_APPS_CHANGED_EVENT,
        serde_json::json!({ "reason": "registryChanged" }),
    );
}

fn load_registry_array(app: &AppHandle) -> Result<Vec<Value>, String> {
    match load_registry_value(app)? {
        Value::Array(items) => Ok(items),
        _ => Ok(Vec::new()),
    }
}

/// 读取持久化登记记录（未装配展示字段）。调用方不必持锁。
fn load_persisted_app_records(app: &AppHandle) -> Result<Vec<Value>, String> {
    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    load_persisted_app_records_locked(app)
}

/// 读取持久化登记记录（未装配展示字段）。调用方必须已持有宿主存储锁。
fn load_persisted_app_records_locked(app: &AppHandle) -> Result<Vec<Value>, String> {
    Ok(load_registry_array(app)?
        .into_iter()
        .map(without_app_runtime_declarations)
        .collect())
}

fn record_path(value: &Value) -> Option<&str> {
    value
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
}

fn non_empty_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// 读取应用侧内容字段：注册信息为准，缺失时回落到应用清单默认值。
fn app_content_string(record: &Value, manifest: &Value, key: &str) -> String {
    non_empty_string(record, key)
        .or_else(|| non_empty_string(manifest, key))
        .unwrap_or_default()
}

fn manifest_view_for_exe_path(exe_path: &str) -> Option<Value> {
    let path = std::path::PathBuf::from(exe_path.trim());
    if path.as_os_str().is_empty() {
        return None;
    }
    match crate::app_installer::resolve_installed_app_info(&path) {
        Ok(Some(info)) => match serde_json::to_value(info) {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("[app-registry] failed to serialize installed app info: {error}");
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            eprintln!(
                "[app-registry] failed to read installed app manifest at {}: {error}",
                path.display()
            );
            None
        }
    }
}

/// 读取命令列表：仅以注册信息为准；未显式登记时默认为空，不再从应用清单自动填充快捷图标。
fn app_content_commands(record: &Value) -> Value {
    record
        .get("commands")
        .filter(|value| value.is_array())
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

/// 合成应用视图：宿主侧（注册事实 + 宿主配置 + 应用侧内容）取自注册记录，
/// 应用元数据（版本、类别）实时取自应用清单。应用侧内容缺失时回落清单默认值。
fn merge_app_view(record: &Value, manifest: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "path"] {
        if let Some(value) = record.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }

    // 应用侧内容：名称、图标，注册信息为准。
    out.insert(
        "name".to_string(),
        Value::String(app_content_string(record, manifest, "name")),
    );
    out.insert(
        "icon".to_string(),
        Value::String(app_content_string(record, manifest, "icon")),
    );

    // 应用元数据：实时读清单。
    if let Some(version) = non_empty_string(manifest, "version") {
        out.insert("version".to_string(), Value::String(version));
    }
    if let Some(app_kind) = non_empty_string(manifest, "appKind") {
        out.insert("appKind".to_string(), Value::String(app_kind));
    }

    out.insert("commands".to_string(), app_content_commands(record));

    // 宿主配置：注册信息为准。
    for key in HOST_CONFIG_KEYS {
        if let Some(value) = record.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    if !out.contains_key("displayMode") {
        out.insert("displayMode".to_string(), Value::String("default".to_string()));
    }
    if !out.contains_key("autoStart") {
        out.insert("autoStart".to_string(), Value::Bool(false));
    }

    Value::Object(out)
}

/// 清单不可用时的视图：注册事实、应用侧内容与宿主配置照旧取自注册信息。
fn compose_host_only_view(record: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "path"] {
        if let Some(value) = record.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    for key in APP_CONTENT_KEYS {
        let value = non_empty_string(record, key).unwrap_or_default();
        out.insert(key.to_string(), Value::String(value));
    }
    for key in HOST_CONFIG_KEYS {
        if let Some(value) = record.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    if !out.contains_key("displayMode") {
        out.insert("displayMode".to_string(), Value::String("default".to_string()));
    }
    if !out.contains_key("autoStart") {
        out.insert("autoStart".to_string(), Value::Bool(false));
    }
    out.insert(
        "commands".to_string(),
        record
            .get("commands")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );
    Value::Object(out)
}

fn compose_registered_app_view(record: &Value) -> Value {
    match record_path(record).and_then(manifest_view_for_exe_path) {
        Some(manifest) => merge_app_view(record, &manifest),
        None => compose_host_only_view(record),
    }
}

/// 提取宿主侧持久化内容：注册事实（id、path）、应用侧内容（名称、图标、命令）与宿主配置。
/// 应用侧内容允许用户编辑，落盘后即注册信息的事实来源。
fn extract_persisted_app_record(record: &Value) -> Result<Value, String> {
    let id = app_id_from_value(record)
        .ok_or_else(|| "appId 不能为空".to_string())?
        .to_string();
    if !crate::is_safe_id(&id) {
        return Err("appId 不合法".to_string());
    }

    let mut out = Map::new();
    out.insert("id".to_string(), Value::String(id));
    out.insert(
        "path".to_string(),
        Value::String(record_path(record).unwrap_or("").to_string()),
    );

    for key in APP_CONTENT_KEYS.iter().copied().chain(HOST_CONFIG_KEYS) {
        let Some(value) = record.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        out.insert(key.to_string(), value.clone());
    }
    if let Some(commands) = record.get("commands") {
        if !commands.is_null() {
            out.insert("commands".to_string(), commands.clone());
        }
    }

    Ok(Value::Object(out))
}

pub(crate) fn load_registered_app_records(app: &AppHandle) -> Result<Vec<Value>, String> {
    Ok(load_persisted_app_records(app)?
        .iter()
        .map(compose_registered_app_view)
        .collect())
}

pub(crate) fn load_registered_app_record(
    app: &AppHandle,
    app_id: &str,
) -> Result<Option<Value>, String> {
    let id = app_id.trim();
    if !crate::is_safe_id(id) {
        return Err("appId 不合法".to_string());
    }

    Ok(load_registered_app_records(app)?
        .into_iter()
        .find(|item| app_id_from_value(item) == Some(id)))
}

pub(crate) fn upsert_registered_app_record(
    app: &AppHandle,
    app_record: Value,
) -> Result<(), String> {
    let id = validate_app_value(&app_record)?;
    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let mut registry = load_persisted_app_records_locked(app)?;
    if let Some(existing) = registry
        .iter_mut()
        .find(|item| app_id_from_value(item) == Some(id.as_str()))
    {
        *existing = app_record;
    } else {
        registry.push(app_record);
    }
    save_registry_and_refresh_shortcuts_locked(app, registry)
}

pub(crate) fn replace_registered_app_record(
    app: &AppHandle,
    previous_id: &str,
    app_record: Value,
) -> Result<(), String> {
    let previous_id = previous_id.trim();
    if !crate::is_safe_id(previous_id) {
        return Err("previousAppId 不合法".to_string());
    }

    let next_id = validate_app_value(&app_record)?;
    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let mut registry = load_persisted_app_records_locked(app)?;
    let mut replaced = false;
    let mut next = Vec::with_capacity(registry.len());

    for item in registry.drain(..) {
        let item_id = app_id_from_value(&item);
        if item_id == Some(previous_id) {
            if !replaced {
                next.push(app_record.clone());
                replaced = true;
            }
            continue;
        }
        if item_id == Some(next_id.as_str()) {
            continue;
        }
        next.push(item);
    }

    if !replaced {
        next.push(app_record);
    }

    save_registry_and_refresh_shortcuts_locked(app, next)
}

fn save_registry_array(app: &AppHandle, items: &[Value]) -> Result<(), String> {
    let path = crate::storage_value_path(app, crate::APP_STORAGE_ID, REGISTRY_KEY)?;
    crate::write_json_value(&path, &Value::Array(items.to_vec()))
}

fn normalize_registry_records(registry: Vec<Value>) -> Result<Vec<Value>, String> {
    registry
        .iter()
        .map(extract_persisted_app_record)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("注册应用配置不合法: {error}"))
}

/// 保存注册表并刷新快捷键。调用方不必持锁，本函数负责整体互斥。
fn save_registry_and_refresh_shortcuts(
    app: &AppHandle,
    registry: Vec<Value>,
) -> Result<(), String> {
    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    save_registry_and_refresh_shortcuts_locked(app, registry)
}

/// 保存注册表并刷新快捷键。
/// 调用方必须已持有宿主存储锁：保证「读-改-写」在并发下不互相覆盖。
fn save_registry_and_refresh_shortcuts_locked(
    app: &AppHandle,
    registry: Vec<Value>,
) -> Result<(), String> {
    let registry = normalize_registry_records(registry)?;
    for item in &registry {
        validate_app_value(item)?;
    }
    validate_app_host_shortcuts(&registry)?;
    validate_app_hotkeys(&registry)?;
    validate_app_hotkey_launch_behaviors(&registry)?;
    crate::app_shortcuts::validate_registered_app_shortcuts_available(app, &registry)?;

    save_registry_array(app, &registry)?;

    crate::app_shortcuts::refresh_registered_app_shortcuts_for_records(app, &registry)?;
    emit_registry_changed(app);
    Ok(())
}

fn app_id_from_value(value: &Value) -> Option<&str> {
    value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn validate_app_value(value: &Value) -> Result<String, String> {
    let id = app_id_from_value(value).ok_or_else(|| "appId 不能为空".to_string())?;
    if !crate::is_safe_id(id) {
        return Err("appId 不合法".to_string());
    }
    Ok(id.to_string())
}

fn app_hotkey_from_value(value: &Value) -> Option<&str> {
    value
        .get("hotkey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|hotkey| !hotkey.is_empty())
}

fn validate_app_hotkeys(apps: &[Value]) -> Result<(), String> {
    let mut seen: HashMap<String, String> = HashMap::new();
    for item in apps {
        let app_id = app_id_from_value(item).unwrap_or("");
        if let Some(raw_hotkey) = app_hotkey_from_value(item) {
            register_unique_shortcut(
                &mut seen,
                raw_hotkey,
                format!("{app_id} 的应用快捷键"),
                format!("{app_id} 的快捷键格式不合法"),
            )?;
        }

        let Some(commands) = item.get("commands").and_then(Value::as_array) else {
            continue;
        };
        for command in commands {
            let command_id = command
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let Some(raw_hotkey) = command_hotkey_from_value(command) else {
                continue;
            };
            register_unique_shortcut(
                &mut seen,
                raw_hotkey,
                format!("{app_id}/{command_id} 的宿主快捷命令快捷键"),
                format!("{app_id}/{command_id} 的宿主快捷命令快捷键格式不合法"),
            )?;
        }
    }
    Ok(())
}

fn command_hotkey_from_value(command: &Value) -> Option<&str> {
    command
        .get("hotkey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|hotkey| !hotkey.is_empty())
}

fn register_unique_shortcut(
    seen: &mut HashMap<String, String>,
    raw_hotkey: &str,
    owner: String,
    invalid_message: String,
) -> Result<(), String> {
    let shortcut = Shortcut::from_str(raw_hotkey).map_err(|e| format!("{invalid_message}: {e}"))?;
    let normalized = shortcut.to_string();
    if let Some(existing_owner) = seen.insert(normalized.clone(), owner.clone()) {
        return Err(format!(
            "快捷键重复: {normalized}（{existing_owner} 和 {owner}）"
        ));
    }
    Ok(())
}

fn validate_app_hotkey_launch_behaviors(apps: &[Value]) -> Result<(), String> {
    for item in apps {
        let app_id = app_id_from_value(item).unwrap_or("");
        let Some(behavior) = item
            .get("hotkeyLaunchBehavior")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|behavior| !behavior.is_empty())
        else {
            continue;
        };
        if !matches!(behavior, "launch" | "runningOnly") {
            return Err(format!("{app_id} 的快捷键启动方式不合法: {behavior}"));
        }
    }
    Ok(())
}

fn validate_app_host_shortcuts(apps: &[Value]) -> Result<(), String> {
    for item in apps {
        let app_id = app_id_from_value(item).unwrap_or("");
        validate_host_shortcut_array(app_id, item.get("commands"), "宿主快捷命令")?;
    }
    Ok(())
}

fn validate_host_shortcut_array(
    app_id: &str,
    value: Option<&Value>,
    label: &str,
) -> Result<(), String> {
    let Some(commands) = value.and_then(Value::as_array) else {
        return Ok(());
    };

    let mut seen: HashMap<String, ()> = HashMap::new();
    for command in commands {
        let command_id = command
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("{app_id} 的{label} ID 不能为空"))?;
        if !crate::is_safe_id(command_id) {
            return Err(format!("{app_id} 的{label} ID 不合法: {command_id}"));
        }
        let title = command
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .ok_or_else(|| format!("{app_id} 的{label}名称不能为空"))?;
        if seen.insert(command_id.to_string(), ()).is_some() {
            return Err(format!("{app_id} 的{label} ID 重复: {command_id}"));
        }
        if title.chars().count() > 80 {
            return Err(format!("{app_id} 的{label}名称过长: {title}"));
        }
        validate_declaration_description(command.get("description"), app_id, label, command_id)?;
        validate_declaration_config_fields(command.get("configFields"), app_id, label, command_id)?;
        validate_host_shortcut_icon(command.get("icon"), app_id, label, command_id)?;
        if let Some(raw_hotkey) = command_hotkey_from_value(command) {
            Shortcut::from_str(raw_hotkey)
                .map_err(|e| format!("{app_id} 的{label}快捷键格式不合法: {e}"))?;
        }
    }
    Ok(())
}

fn validate_declaration_description(
    value: Option<&Value>,
    app_id: &str,
    label: &str,
    command_id: &str,
) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let Some(description) = value.as_str().map(str::trim) else {
        return Err(format!("{app_id} 的{label}说明必须是字符串: {command_id}"));
    };
    if description.len() > 240 {
        return Err(format!("{app_id} 的{label}说明过长: {command_id}"));
    }
    Ok(())
}

fn validate_declaration_config_fields(
    value: Option<&Value>,
    app_id: &str,
    label: &str,
    command_id: &str,
) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let Some(fields) = value.as_array() else {
        return Err(format!("{app_id} 的{label}配置项必须是数组: {command_id}"));
    };
    let fields = fields
        .iter()
        .map(config_field_input_from_value)
        .collect::<Vec<_>>();
    let message_subject = format!("{app_id} 的{label}");
    normalize_config_field_inputs(&message_subject, command_id, fields)?;
    Ok(())
}

fn config_field_input_from_value(value: &Value) -> AppCapabilityConfigFieldInput {
    AppCapabilityConfigFieldInput {
        id: value.get("id").and_then(Value::as_str).map(str::to_string),
        label: value
            .get("label")
            .and_then(Value::as_str)
            .map(str::to_string),
        option_source: value
            .get("optionSource")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn normalize_config_field_inputs(
    message_subject: &str,
    command_id: &str,
    fields: Vec<AppCapabilityConfigFieldInput>,
) -> Result<Vec<Value>, String> {
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut normalized = Vec::with_capacity(fields.len());
    for field in fields {
        let id = field
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("{message_subject}配置项 ID 不能为空: {command_id}"))?
            .to_string();
        if !crate::is_safe_id(&id) {
            return Err(format!(
                "{message_subject}配置项 ID 不合法: {command_id}/{id}"
            ));
        }
        if seen.insert(id.clone(), ()).is_some() {
            return Err(format!(
                "{message_subject}配置项 ID 重复: {command_id}/{id}"
            ));
        }
        let field_label = field
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .ok_or_else(|| format!("{message_subject}配置项名称不能为空: {command_id}/{id}"))?
            .to_string();
        if field_label.len() > 80 {
            return Err(format!(
                "{message_subject}配置项名称过长: {command_id}/{id}"
            ));
        }
        let option_source = field
            .option_source
            .as_deref()
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .ok_or_else(|| format!("{message_subject}配置项选项来源不能为空: {command_id}/{id}"))?
            .to_string();
        if !crate::is_safe_id(&option_source) {
            return Err(format!(
                "{message_subject}配置项选项来源不合法: {command_id}/{id}"
            ));
        }
        normalized.push(serde_json::json!({
            "id": id,
            "label": field_label,
            "optionSource": option_source,
        }));
    }
    Ok(normalized)
}

fn validate_host_shortcut_icon(
    value: Option<&Value>,
    app_id: &str,
    label: &str,
    command_id: &str,
) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let Some(icon) = value
        .as_str()
        .map(str::trim)
        .filter(|icon| !icon.is_empty())
    else {
        return Err(format!("{app_id} 的{label}图标必须是字符串: {command_id}"));
    };
    if icon.starts_with("data:image/") && icon.len() > COMMAND_ICON_DATA_URL_MAX_LEN {
        return Err(format!("{app_id} 的{label}图标过大: {command_id}"));
    }
    if is_valid_host_shortcut_icon(icon) {
        return Ok(());
    }
    Err(format!("{app_id} 的{label}图标不合法: {command_id}"))
}

fn is_short_icon_text(icon: &str) -> bool {
    icon.len() <= 8
        && !icon.contains('/')
        && !icon.contains('\\')
        && !icon.contains('.')
        && !icon.contains(':')
}

fn is_valid_host_shortcut_icon(icon: &str) -> bool {
    if icon.starts_with("data:image/") {
        return icon.len() <= COMMAND_ICON_DATA_URL_MAX_LEN;
    }
    is_short_icon_text(icon)
}

#[tauri::command]
pub(crate) fn app_registry_load(app: AppHandle) -> Result<Vec<Value>, String> {
    load_registered_app_records(&app)
}

#[tauri::command]
pub(crate) fn app_registry_save(app: AppHandle, apps: Vec<Value>) -> Result<(), String> {
    save_registry_and_refresh_shortcuts(&app, apps)
}

#[tauri::command]
pub(crate) fn app_registry_add(app: AppHandle, app_record: Value) -> Result<(), String> {
    upsert_registered_app_record(&app, app_record)
}

#[tauri::command]
pub(crate) fn app_registry_replace(
    app: AppHandle,
    previous_app_id: String,
    app_record: Value,
) -> Result<(), String> {
    replace_registered_app_record(&app, &previous_app_id, app_record)
}

#[tauri::command]
pub(crate) fn app_registry_remove(app: AppHandle, app_id: String) -> Result<(), String> {
    let id = app_id.trim().to_string();
    if !crate::is_safe_id(&id) {
        return Err("appId 不合法".to_string());
    }

    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let registry = load_persisted_app_records_locked(&app)?;
    let next: Vec<Value> = registry
        .into_iter()
        .filter(|item| app_id_from_value(item) != Some(id.as_str()))
        .collect();
    save_registry_and_refresh_shortcuts_locked(&app, next)
}

#[tauri::command]
pub(crate) fn app_registry_update(
    app: AppHandle,
    app_id: String,
    patch: Map<String, Value>,
) -> Result<(), String> {
    let id = app_id.trim().to_string();
    if !crate::is_safe_id(&id) {
        return Err("appId 不合法".to_string());
    }

    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let mut registry = load_persisted_app_records_locked(&app)?;
    let mut changed = false;
    for item in &mut registry {
        if app_id_from_value(item) != Some(id.as_str()) {
            continue;
        }
        let Some(record) = item.as_object_mut() else {
            continue;
        };
        for (key, value) in patch {
            if key == "id" {
                continue;
            }
            if value.is_null() {
                record.remove(&key);
                continue;
            }
            record.insert(key, value);
        }
        changed = true;
        break;
    }
    if changed {
        save_registry_and_refresh_shortcuts_locked(&app, registry)?;
    }
    Ok(())
}

fn load_registry_value(app: &AppHandle) -> Result<Value, String> {
    let path = crate::storage_value_path(app, crate::APP_STORAGE_ID, REGISTRY_KEY)?;
    if path.is_file() {
        return crate::read_json_value(&path);
    }
    Ok(
        crate::read_legacy_storage_value(app, crate::APP_STORAGE_ID, REGISTRY_KEY)
            .unwrap_or_else(|| Value::Array(Vec::new())),
    )
}

fn app_bounds_unchanged(app: &Map<String, Value>, bounds: AppWindowBounds) -> bool {
    app.get("windowX").and_then(Value::as_i64) == Some(bounds.x as i64)
        && app.get("windowY").and_then(Value::as_i64) == Some(bounds.y as i64)
        && app.get("windowWidth").and_then(Value::as_u64) == Some(bounds.width as u64)
        && app.get("windowHeight").and_then(Value::as_u64) == Some(bounds.height as u64)
}

fn update_app_bounds(app: &mut Map<String, Value>, bounds: AppWindowBounds) {
    app.insert("windowX".to_string(), Value::from(bounds.x));
    app.insert("windowY".to_string(), Value::from(bounds.y));
    app.insert("windowWidth".to_string(), Value::from(bounds.width));
    app.insert("windowHeight".to_string(), Value::from(bounds.height));
}

pub(crate) fn persist_app_window_bounds(
    app: &AppHandle,
    app_id: &str,
    bounds: AppWindowBounds,
) -> Result<bool, String> {
    if !crate::is_safe_id(app_id) {
        return Err("appId 不合法".to_string());
    }
    if !bounds.is_valid() {
        return Ok(false);
    }

    let lock = crate::storage_lock_for(crate::APP_STORAGE_ID);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    let mut registry = load_registry_value(app)?;
    let Value::Array(items) = &mut registry else {
        return Ok(false);
    };

    let mut changed = false;
    for item in items {
        let Some(app_record) = item.as_object_mut() else {
            continue;
        };
        if app_record.get("id").and_then(Value::as_str) != Some(app_id) {
            continue;
        }
        if app_bounds_unchanged(app_record, bounds) {
            return Ok(false);
        }
        update_app_bounds(app_record, bounds);
        changed = true;
        break;
    }

    if !changed {
        return Ok(false);
    }

    let normalized = normalize_registry_records(
        registry
            .as_array()
            .cloned()
            .unwrap_or_default(),
    )?;
    let path = crate::storage_value_path(app, crate::APP_STORAGE_ID, REGISTRY_KEY)?;
    crate::write_json_value(&path, &Value::Array(normalized))?;

    let _ = app.emit(
        REGISTERED_APPS_CHANGED_EVENT,
        RegisteredAppsChangedPayload {
            app_id: app_id.to_string(),
            reason: "windowBoundsChanged",
            window_bounds: bounds,
        },
    );

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{
        compose_registered_app_view, extract_persisted_app_record, merge_app_view,
        validate_app_value,
    };
    use serde_json::{json, Value};

    fn manifest(name: &str) -> Value {
        json!({
            "id": "app-1",
            "name": name,
            "version": "2.0.0",
            "path": "C:/apps/app-1/app.exe",
            "icon": "data:image/svg+xml;base64,AAAA",
            "appKind": "desktop-app",
            "commands": [
                { "id": "open", "title": "Open Latest" },
                { "id": "extra", "title": "Extra" }
            ]
        })
    }

    #[test]
    fn accepts_valid_app_ids() {
        assert!(validate_app_value(&json!({ "id": "app-1" })).is_ok());
        assert!(validate_app_value(&json!({ "id": "app 1" })).is_err());
        assert!(validate_app_value(&json!({})).is_err());
    }

    #[test]
    fn compose_view_reads_app_content_from_record() {
        let record = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "name": "My Name",
            "icon": "data:image/svg+xml;base64,MINE",
            "commands": [{ "id": "open", "title": "用户改名", "hotkey": "Alt+O" }]
        });

        let view = merge_app_view(&record, &manifest("App One"));

        assert_eq!(view["name"], "My Name");
        assert_eq!(view["icon"], "data:image/svg+xml;base64,MINE");
        let commands = view["commands"].as_array().unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["title"], "用户改名");
        // 应用元数据实时读清单。
        assert_eq!(view["version"], "2.0.0");
        assert_eq!(view["appKind"], "desktop-app");
    }

    #[test]
    fn compose_view_falls_back_to_manifest_defaults_except_commands() {
        let record = json!({ "id": "app-1", "path": "C:/apps/app-1/app.exe" });

        let view = merge_app_view(&record, &manifest("App One"));

        assert_eq!(view["name"], "App One");
        assert_eq!(view["icon"], "data:image/svg+xml;base64,AAAA");
        let commands = view["commands"].as_array().unwrap();
        assert!(commands.is_empty(), "未显式登记快捷命令时不应回落清单默认快捷图标");
    }

    #[test]
    fn compose_view_keeps_empty_commands_and_ignores_non_array_commands() {
        let explicit_empty = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "commands": []
        });
        let empty_view = merge_app_view(&explicit_empty, &manifest("App One"));
        assert_eq!(empty_view["commands"].as_array().map(Vec::len), Some(0));

        let malformed = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "commands": "not-an-array"
        });
        let malformed_view = merge_app_view(&malformed, &manifest("App One"));
        assert_eq!(malformed_view["commands"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn compose_view_keeps_record_content_regardless_of_manifest_version() {
        let record = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "name": "My Name",
            "version": "1.0.0"
        });

        let view = merge_app_view(&record, &manifest("App One"));

        // 注册信息不携带版本快照，展示内容以注册信息为准。
        assert_eq!(view["name"], "My Name");
        assert_eq!(view["version"], "2.0.0");
    }

    #[test]
    fn compose_view_reads_host_config_from_record() {
        let record = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "displayMode": "top",
            "hotkey": "Alt+A",
            "hotkeyLaunchBehavior": "runningOnly",
            "autoStart": true,
            "windowX": 10,
            "windowY": 20,
            "windowWidth": 800,
            "windowHeight": 600
        });

        let view = merge_app_view(&record, &manifest("App One"));

        assert_eq!(view["displayMode"], "top");
        assert_eq!(view["hotkey"], "Alt+A");
        assert_eq!(view["hotkeyLaunchBehavior"], "runningOnly");
        assert_eq!(view["autoStart"], true);
        assert_eq!(view["windowX"], 10);
        assert_eq!(view["windowWidth"], 800);
    }

    #[test]
    fn compose_view_defaults_display_mode_to_default() {
        let record = json!({ "id": "app-1", "path": "C:/apps/app-1/app.exe" });

        let view = merge_app_view(&record, &manifest("App One"));

        assert_eq!(view["displayMode"], "default");
        assert_eq!(view["autoStart"], false);
    }

    #[test]
    fn compose_view_without_manifest_keeps_record_content() {
        let record = json!({
            "id": "app-1",
            "path": "C:/missing/app.exe",
            "name": "My Name",
            "icon": "My Icon",
            "displayMode": "top",
            "hotkey": "Alt+A",
            "commands": [{ "id": "open", "title": "Old" }]
        });

        let view = compose_registered_app_view(&record);

        assert_eq!(view["name"], "My Name");
        assert_eq!(view["icon"], "My Icon");
        assert_eq!(view["displayMode"], "top");
        assert_eq!(view["hotkey"], "Alt+A");
        assert_eq!(view["commands"][0]["title"], "Old");
    }

    #[test]
    fn persisted_record_keeps_app_content_and_host_config() {
        let record = json!({
            "id": "app-1",
            "path": "C:/apps/app-1/app.exe",
            "name": "App One",
            "icon": "data:image/svg+xml;base64,AAAA",
            "displayMode": "window",
            "version": "2.0.0",
            "appKind": "desktop-app",
            "hotkey": "Alt+A",
            "hotkeyLaunchBehavior": "runningOnly",
            "autoStart": true,
            "windowX": 10,
            "windowY": 20,
            "windowWidth": 800,
            "windowHeight": 600,
            "commands": [{ "id": "open", "title": "Open Latest", "hotkey": "Alt+O" }],
            "availableCommands": []
        });

        let persisted = extract_persisted_app_record(&record).unwrap();
        let object = persisted.as_object().unwrap();

        assert_eq!(persisted["id"], "app-1");
        assert_eq!(persisted["path"], "C:/apps/app-1/app.exe");
        assert_eq!(persisted["name"], "App One");
        assert_eq!(persisted["icon"], "data:image/svg+xml;base64,AAAA");
        assert_eq!(persisted["displayMode"], "window");
        assert_eq!(persisted["hotkey"], "Alt+A");
        assert_eq!(persisted["hotkeyLaunchBehavior"], "runningOnly");
        assert_eq!(persisted["autoStart"], true);
        assert_eq!(persisted["windowX"], 10);
        assert_eq!(persisted["windowWidth"], 800);
        assert_eq!(persisted["commands"].as_array().unwrap().len(), 1);
        assert!(!object.contains_key("version"));
        assert!(!object.contains_key("appKind"));
        assert!(!object.contains_key("availableCommands"));
    }

    #[test]
    fn persisted_record_keeps_app_content_when_manifest_unavailable() {
        let record = json!({
            "id": "app-1",
            "path": "C:/missing/app.exe",
            "name": "My Name",
            "icon": "My Icon",
            "displayMode": "top",
            "version": "2.0.0",
            "appKind": "desktop-app"
        });

        let persisted = extract_persisted_app_record(&record).unwrap();

        assert_eq!(persisted["name"], "My Name");
        assert_eq!(persisted["icon"], "My Icon");
        assert_eq!(persisted["displayMode"], "top");
        assert!(persisted.get("version").is_none());
        assert!(persisted.get("appKind").is_none());
    }

    fn write_installed_test_app(root: &std::path::Path) -> std::path::PathBuf {
        let package_dir = root.join("app-1").join("package");
        std::fs::create_dir_all(&package_dir).expect("创建测试应用目录失败");
        std::fs::write(
            package_dir.join("fw-app.json"),
            r#"{
                "type": "desktop-app",
                "id": "app-1",
                "name": "Manifest Name",
                "version": "3.1.4",
                "package": { "windowsExecutable": "app-1.exe", "icon": "ICON" },
                "commands": [{ "id": "open", "title": "Manifest Open" }]
            }"#,
        )
        .expect("写入清单失败");
        let exe_path = package_dir.join("app-1.exe");
        std::fs::write(&exe_path, b"").expect("写入 exe 失败");
        exe_path
    }

    #[test]
    fn compose_view_reads_manifest_metadata_and_keeps_record_content() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-registry-compose-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let exe_path = write_installed_test_app(&root);

        let record = json!({
            "id": "app-1",
            "path": exe_path.to_string_lossy(),
            "name": "记录名称",
            "icon": "记录图标",
            "displayMode": "top",
            "hotkey": "Alt+A",
            "commands": [{ "id": "open", "title": "记录命令", "hotkey": "Alt+O" }]
        });
        let view = compose_registered_app_view(&record);

        // 应用侧内容以注册信息为准。
        assert_eq!(view["name"], "记录名称");
        assert_eq!(view["icon"], "记录图标");
        assert_eq!(view["commands"][0]["title"], "记录命令");
        assert_eq!(view["commands"][0]["hotkey"], "Alt+O");
        // 应用元数据实时读清单。
        assert_eq!(view["version"], "3.1.4");
        assert_eq!(view["appKind"], "desktop-app");
        // 宿主配置以注册信息为准。
        assert_eq!(view["displayMode"], "top");
        assert_eq!(view["hotkey"], "Alt+A");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compose_view_reads_manifest_defaults_when_record_lacks_content() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-registry-defaults-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let exe_path = write_installed_test_app(&root);

        let record = json!({
            "id": "app-1",
            "path": exe_path.to_string_lossy()
        });
        let view = compose_registered_app_view(&record);

        assert_eq!(view["name"], "Manifest Name");
        assert_eq!(view["commands"].as_array().map(Vec::len), Some(0));
        assert_eq!(view["version"], "3.1.4");

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod property_tests {
    use super::{
        extract_persisted_app_record, validate_app_value, AppWindowBounds, HIDDEN_POSITION_THRESHOLD,
        MAX_ABS_POSITION, MAX_WINDOW_SIZE, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
    };
    use proptest::prelude::*;
    use serde_json::{json, Map, Value};

    fn bounds_value(x: i64, y: i64, width: u64, height: u64) -> Value {
        json!({ "x": x, "y": y, "width": width, "height": height })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn window_bounds_acceptance_matches_range_rules(
            x in any::<i64>(),
            y in any::<i64>(),
            width in any::<u64>(),
            height in any::<u64>(),
        ) {
            let expected = x > HIDDEN_POSITION_THRESHOLD as i64
                && x >= -(MAX_ABS_POSITION as i64)
                && x <= MAX_ABS_POSITION as i64
                && y > HIDDEN_POSITION_THRESHOLD as i64
                && y >= -(MAX_ABS_POSITION as i64)
                && y <= MAX_ABS_POSITION as i64
                && width >= MIN_WINDOW_WIDTH as u64
                && width <= MAX_WINDOW_SIZE as u64
                && height >= MIN_WINDOW_HEIGHT as u64
                && height <= MAX_WINDOW_SIZE as u64;

            let parsed = AppWindowBounds::from_value(&bounds_value(x, y, width, height));
            prop_assert_eq!(parsed.is_some(), expected);
            if let Some(bounds) = parsed {
                prop_assert_eq!(bounds.x as i64, x);
                prop_assert_eq!(bounds.y as i64, y);
                prop_assert_eq!(bounds.width as u64, width);
                prop_assert_eq!(bounds.height as u64, height);
            }
        }

        #[test]
        fn valid_window_bounds_round_trip_through_json(
            x in -MAX_ABS_POSITION..=MAX_ABS_POSITION,
            y in -MAX_ABS_POSITION..=MAX_ABS_POSITION,
            width in MIN_WINDOW_WIDTH..=MAX_WINDOW_SIZE,
            height in MIN_WINDOW_HEIGHT..=MAX_WINDOW_SIZE,
        ) {
            prop_assume!(x > HIDDEN_POSITION_THRESHOLD && y > HIDDEN_POSITION_THRESHOLD);
            let raw = bounds_value(x as i64, y as i64, width as u64, height as u64);
            let bounds = AppWindowBounds::from_value(&raw)
                .ok_or_else(|| TestCaseError::fail("合法窗口范围必须被接受"))?;
            prop_assert_eq!(bounds, AppWindowBounds { x, y, width, height });
            prop_assert_eq!(serde_json::to_value(bounds).unwrap(), raw);
        }

        #[test]
        fn missing_or_non_integer_bounds_are_rejected(
            x in any::<i64>(),
            y in any::<i64>(),
            width in any::<u64>(),
            height in any::<u64>(),
            present in any::<u8>(),
        ) {
            let mut record = Map::new();
            if present & 1 != 0 { record.insert("x".to_string(), json!(x)); }
            if present & 2 != 0 { record.insert("y".to_string(), json!(y)); }
            if present & 4 != 0 { record.insert("width".to_string(), json!(width)); }
            if present & 8 != 0 { record.insert("height".to_string(), json!(height)); }
            let incomplete = present & 15 != 15;
            let parsed = AppWindowBounds::from_value(&Value::Object(record));
            if incomplete {
                prop_assert!(parsed.is_none());
            }
        }

        #[test]
        fn app_id_validation_accepts_exactly_trimmed_safe_ids(id in ".{0,64}") {
            let trimmed = id.trim();
            let expected = !trimmed.is_empty()
                && trimmed
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
            let record = json!({ "id": id });
            prop_assert_eq!(validate_app_value(&record).is_ok(), expected);
        }

        #[test]
        fn persisted_extraction_never_keeps_unknown_fields(
            id in "[A-Za-z0-9_-]{1,16}",
            extra in "[A-Za-z][A-Za-z0-9]{0,16}",
        ) {
            const ALLOWED: [&str; 13] = [
                "id", "path", "name", "icon", "displayMode", "hotkey",
                "hotkeyLaunchBehavior", "autoStart", "windowX", "windowY",
                "windowWidth", "windowHeight", "commands",
            ];
            prop_assume!(!ALLOWED.contains(&extra.as_str()));
            let mut record = Map::new();
            record.insert("id".to_string(), json!(id.clone()));
            record.insert(extra.clone(), json!("should-not-survive"));
            let extracted = extract_persisted_app_record(&Value::Object(record))
                .map_err(TestCaseError::fail)?;
            prop_assert!(!extracted.as_object().unwrap().contains_key(&extra));
            prop_assert_eq!(extracted["id"].as_str(), Some(id.as_str()));
        }
    }

    #[test]
    fn extreme_window_bounds_are_rejected_without_panicking() {
        for raw in [
            bounds_value(i64::MIN, 0, 800, 600),
            bounds_value(0, i64::MAX, 800, 600),
            bounds_value(-9_000, 0, 800, 600),
            bounds_value(-9_001, 0, 800, 600),
            bounds_value(100_001, 0, 800, 600),
            bounds_value(0, 0, 199, 600),
            bounds_value(0, 0, 800, 149),
            bounds_value(0, 0, 20_001, 600),
            bounds_value(0, 0, 800, 20_001),
            bounds_value(0, 0, u64::MAX, u64::MAX),
        ] {
            assert!(AppWindowBounds::from_value(&raw).is_none(), "raw={raw}");
        }
    }
}
