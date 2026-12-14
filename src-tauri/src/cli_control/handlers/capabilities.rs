//! `/v1/capabilities/*` 处理器：实时询问应用能力清单、查询动态选项与按需唤醒调用。
//!
//! 严格遵守 Fast Window 宪章：
//! - 平台不做能力事实源，不读取旧缓存伪造清单；
//! - 调用结果以发布方返回的 `text` 与原始响应为准，绝不编造成功文案。

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::app_capabilities::{
    describe_app_capabilities, invoke_app_capability, query_app_capability_options,
    AppCapabilityError, AppCapabilityExecutionOptions, AppCapabilityInvokeRequest,
    AppCapabilityLaunchPolicy, AppCapabilityOptionsRequest, CapabilityTimeoutBudget,
};
use crate::app_lifecycle::{AppLaunchOptions, AppLifecycleManager, RegisteredAppLaunchConfig};
use crate::app_registry::load_registered_app_record;
use crate::cli_control::handlers::apps::launch_config_from_record;
use crate::cli_control::handlers::{err_response, ok_data, parse_body, resolve_single_app, ApiResult};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapListRequest {
    target: String,
    #[serde(default)]
    wake: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapOptionsRequest {
    target: String,
    capability_id: String,
    option_source: String,
    #[serde(default)]
    config: Value,
    #[serde(default)]
    wake: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CapInvokeRequest {
    target: String,
    capability_id: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    config: Value,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

pub(crate) fn handle_list(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: CapListRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let (app_id, name, launch_cfg) = match resolve_launch_config(app, &req.target) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let policy = if req.wake {
        AppCapabilityLaunchPolicy::AllowLaunch
    } else {
        AppCapabilityLaunchPolicy::RunningOnly
    };
    match tauri::async_runtime::block_on(describe_app_capabilities(
        app.clone(),
        lifecycle.clone(),
        &launch_cfg,
        AppLaunchOptions::default(),
        policy,
    )) {
        Ok(items) => ok_data(json!({
            "appId": app_id,
            "name": name,
            "items": items,
        })),
        Err(error) => err_response(400, "CAPABILITY_LIST_FAILED", error),
    }
}

pub(crate) fn handle_options(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: CapOptionsRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let (_, _, launch_cfg) = match resolve_launch_config(app, &req.target) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let policy = if req.wake {
        AppCapabilityLaunchPolicy::AllowLaunch
    } else {
        AppCapabilityLaunchPolicy::RunningOnly
    };
    let execution = execution_options(req.timeout_ms);
    let forward = AppCapabilityOptionsRequest {
        app: launch_cfg,
        capability_id: req.capability_id,
        option_source: req.option_source,
        config: req.config,
        launch_policy: policy,
    };
    match tauri::async_runtime::block_on(query_app_capability_options(
        app.clone(),
        lifecycle.clone(),
        forward,
        execution,
    )) {
        Ok(result) => ok_data(result),
        Err(error) => capability_error_to_api(error),
    }
}

pub(crate) fn handle_invoke(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: CapInvokeRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let (_, _, launch_cfg) = match resolve_launch_config(app, &req.target) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let execution = execution_options(req.timeout_ms);
    let forward = AppCapabilityInvokeRequest {
        app: launch_cfg,
        capability_id: req.capability_id,
        input: req.input,
        config: req.config,
        launch_options: AppLaunchOptions::default(),
    };
    match tauri::async_runtime::block_on(invoke_app_capability(
        app.clone(),
        lifecycle.clone(),
        forward,
        execution,
    )) {
        Ok(result) => ok_data(result),
        Err(error) => capability_error_to_api(error),
    }
}

fn execution_options(timeout_ms: Option<u64>) -> AppCapabilityExecutionOptions {
    AppCapabilityExecutionOptions {
        timeout_budget: timeout_ms
            .filter(|ms| *ms > 0)
            .map(CapabilityTimeoutBudget::start),
        cancel_watcher: None,
    }
}

fn capability_error_to_api(error: AppCapabilityError) -> ApiResult {
    match error {
        AppCapabilityError::Timeout { message } => err_response(504, "CAPABILITY_TIMEOUT", message),
        AppCapabilityError::Cancelled => err_response(499, "CAPABILITY_CANCELLED", "能力调用已取消"),
        AppCapabilityError::Message(message) => err_response(400, "CAPABILITY_ERROR", message),
    }
}

fn resolve_launch_config(
    app: &AppHandle,
    raw_target: &str,
) -> Result<(String, String, RegisteredAppLaunchConfig), ApiResult> {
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
    let launch_cfg = launch_config_from_record(&record)
        .map_err(|error| err_response(400, "INVALID_APP", error))?;
    Ok((entry.id, entry.name, launch_cfg))
}
