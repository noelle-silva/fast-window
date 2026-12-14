//! `/v1/...` 命令行控制处理器总入口与公共工具。

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::host_actions::target::{self, AppCatalogEntry, TargetResolution};
use crate::host_actions::{self, HostActionError};

pub(crate) mod apps;
pub(crate) mod capabilities;
pub(crate) mod host;
pub(crate) mod service;
pub(crate) mod store;

pub(crate) type ApiResult = (u16, Value);

pub(crate) fn ok_data<T: Serialize>(data: T) -> ApiResult {
    match serde_json::to_value(data) {
        Ok(value) => (200, json!({ "ok": true, "data": value })),
        Err(error) => err_response(500, "SERIALIZE_FAILED", format!("结果序列化失败: {error}")),
    }
}

pub(crate) fn err_response(status: u16, code: &str, message: impl Into<String>) -> ApiResult {
    (
        status,
        json!({
            "ok": false,
            "code": code,
            "message": message.into(),
        }),
    )
}

pub(crate) fn err_with_candidates(
    status: u16,
    code: &str,
    message: impl Into<String>,
    candidates: Vec<target::AppCandidate>,
) -> ApiResult {
    (
        status,
        json!({
            "ok": false,
            "code": code,
            "message": message.into(),
            "candidates": candidates,
        }),
    )
}

pub(crate) fn parse_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiResult> {
    serde_json::from_slice::<T>(body)
        .map_err(|error| err_response(400, "BAD_REQUEST", format!("请求体解析失败: {error}")))
}

pub(crate) fn parse_optional_body<T: DeserializeOwned + Default>(body: &[u8]) -> Result<T, ApiResult> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    parse_body(body)
}

pub(crate) fn host_action_error_to_api(error: HostActionError) -> ApiResult {
    let status = match error.code {
        host_actions::HostActionErrorCode::TargetNotFound => 404,
        host_actions::HostActionErrorCode::TargetAmbiguous => 409,
        host_actions::HostActionErrorCode::DevProfileRequired => 403,
        host_actions::HostActionErrorCode::CatalogUnavailable => 500,
        _ => 400,
    };
    let value = serde_json::to_value(error).unwrap_or_else(|e| {
        json!({
            "ok": false,
            "code": "SERIALIZE_FAILED",
            "message": format!("错误序列化失败: {e}")
        })
    });
    (status, value)
}

/// 按 id / 精确名称 / 无歧义前缀解析单个已注册应用，复用 `host_actions::target` 单一事实源。
pub(crate) fn resolve_single_app(app: &AppHandle, raw_target: &str) -> Result<AppCatalogEntry, ApiResult> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(err_response(400, "MISSING_TARGET", "目标应用不能为空"));
    }
    let catalog = host_actions::list_catalog(app).map_err(host_action_error_to_api)?;
    match target::resolve_app_target(trimmed, &catalog) {
        TargetResolution::Unique(entry) => Ok(entry),
        TargetResolution::NotFound => Err(err_response(
            404,
            "TARGET_NOT_FOUND",
            format!("找不到已注册应用「{trimmed}」"),
        )),
        TargetResolution::Ambiguous(candidates) => Err(err_with_candidates(
            409,
            "TARGET_AMBIGUOUS",
            format!("「{trimmed}」匹配到多个应用，请写更完整的名称或 id"),
            candidates,
        )),
    }
}
