//! `/v1/service/*` 处理器：服务类应用声明/连接状态查看与固定画像配置保存。

use serde::Deserialize;
use serde_json::{json, Map, Value};
use tauri::AppHandle;

use crate::app_registry::load_registered_app_record;
use crate::app_service_config::app_service_config_save;
use crate::app_service_info::app_service_info;
use crate::cli_control::handlers::{err_response, ok_data, parse_body, resolve_single_app, ApiResult};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServiceInfoRequest {
    target: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServiceConfigRequest {
    target: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub(crate) fn validate_service_config_input(
    port: Option<u16>,
    key: Option<&str>,
) -> Result<(Option<u16>, Option<String>), String> {
    if port.is_none() && key.is_none() {
        return Err("至少需要指定 port 或 key 其中之一".to_string());
    }
    if let Some(p) = port {
        if p < crate::launch_config::MIN_USABLE_PORT {
            return Err(format!(
                "服务端口 {p} 不可用：必须在 {}-65535 之间",
                crate::launch_config::MIN_USABLE_PORT
            ));
        }
    }
    let normalized_key = match key {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("服务密钥不能为空白".to_string());
            }
            Some(trimmed.to_string())
        }
    };
    Ok((port, normalized_key))
}

pub(crate) fn handle_info(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: ServiceInfoRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let (app_id, name, exe_path) = match resolve_app_exe(app, &req.target) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    match app_service_info(exe_path) {
        Ok(info) => ok_data(json!({
            "appId": app_id,
            "name": name,
            "service": info,
        })),
        Err(error) => err_response(400, "SERVICE_INFO_FAILED", error),
    }
}

pub(crate) fn handle_config(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: ServiceConfigRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let (port, key) = match validate_service_config_input(req.port, req.key.as_deref()) {
        Ok(validated) => validated,
        Err(error) => return err_response(400, "INVALID_ARGUMENT", error),
    };
    let (app_id, name, exe_path) = match resolve_app_exe(app, &req.target) {
        Ok(found) => found,
        Err(resp) => return resp,
    };

    if req.dry_run {
        let mut planned = Map::new();
        if let Some(p) = port {
            planned.insert("port".to_string(), Value::from(p));
        }
        if key.is_some() {
            planned.insert("key".to_string(), Value::String("(will-update)".to_string()));
        }
        return ok_data(json!({
            "appId": app_id,
            "name": name,
            "dryRun": true,
            "planned": planned,
        }));
    }

    let mut updated = Map::new();
    if let Some(p) = port {
        match app_service_config_save(exe_path.clone(), "port".to_string(), p.to_string()) {
            Ok(saved) => {
                updated.insert("port".to_string(), Value::String(saved.value));
            }
            Err(error) => return err_response(400, "SERVICE_CONFIG_FAILED", error),
        }
    }
    if let Some(k) = key {
        match app_service_config_save(exe_path, "key".to_string(), k) {
            Ok(_) => {
                updated.insert("key".to_string(), Value::String("updated".to_string()));
            }
            Err(error) => return err_response(400, "SERVICE_CONFIG_FAILED", error),
        }
    }

    ok_data(json!({
        "appId": app_id,
        "name": name,
        "dryRun": false,
        "updated": updated,
    }))
}

fn resolve_app_exe(app: &AppHandle, raw_target: &str) -> Result<(String, String, String), ApiResult> {
    let entry = resolve_single_app(app, raw_target)?;
    let Some(record) = load_registered_app_record(app, &entry.id)
        .map_err(|error| err_response(500, "CATALOG_UNAVAILABLE", error))?
    else {
        return Err(err_response(
            404,
            "TARGET_NOT_FOUND",
            format!("找不到应用「{}」", entry.id),
        ));
    };
    let exe = record
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err_response(400, "INVALID_APP", format!("应用「{}」缺少可执行文件路径", entry.id)))?;
    Ok((entry.id, entry.name, exe.to_string()))
}
