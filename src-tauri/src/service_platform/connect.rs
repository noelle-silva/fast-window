use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::app_lifecycle::manager::same_executable_path;
use crate::app_lifecycle::AppControlEndpoint;

use super::declaration::{load_app_service_declaration, DeclarationLoadResult};
use super::discovery::RegisteredAppMeta;
use super::protocol::{
    error_codes, http_status_for_app_error, is_valid_app_error_code, is_valid_protocol_id,
    is_valid_semver, PlatformHttpError,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectRequest {
    pub(crate) app_id: String,
    pub(crate) protocol: String,
    pub(crate) version: String,
}

#[derive(Clone, Debug)]
pub(crate) enum ManagedRuntimeState {
    NotRunning,
    PathMismatch,
    Starting,
    ControlNotReady,
    ControlReady {
        instance_seq: u64,
        endpoint: AppControlEndpoint,
    },
}

#[derive(Debug)]
pub(crate) struct ProviderControlReply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum ProviderControlFailure {
    ConnectFailed,
    Timeout,
    InstanceChanged,
    InvalidProtocol,
}

pub(crate) trait ConnectRuntimeBackend: Send + Sync {
    fn find_registered_app(&self, app_id: &str) -> Result<Option<RegisteredAppMeta>, String>;
    fn inspect_runtime(
        &self,
        app_id: &str,
        expected_exe_path: &Path,
    ) -> Result<ManagedRuntimeState, String>;
    fn is_instance_current(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
    ) -> Result<bool, String>;
    #[allow(clippy::too_many_arguments)]
    fn request_connection(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
        endpoint: &AppControlEndpoint,
        protocol: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<ProviderControlReply, ProviderControlFailure>;
}

/// 严格解析 `POST /services/connect` 请求体（要求精确字符串，不做隐式裁剪）。
pub(crate) fn parse_connect_request(body: &[u8]) -> Result<ConnectRequest, PlatformHttpError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|error| invalid_request(format!("连接请求 JSON 解析失败: {error}")))?;
    let Some(obj) = value.as_object() else {
        return Err(invalid_request("连接请求体必须是 JSON 对象"));
    };
    let app_id = require_exact_string(obj, "appId")?;
    if !crate::is_safe_id(&app_id) {
        return Err(invalid_request("appId 不合法"));
    }
    let protocol = require_exact_string(obj, "protocol")?;
    if !is_valid_protocol_id(&protocol) {
        return Err(invalid_request("protocol 不合法"));
    }
    let version = require_exact_string(obj, "version")?;
    if !is_valid_semver(&version) {
        return Err(invalid_request("version 不是合法 SemVer"));
    }
    Ok(ConnectRequest {
        app_id,
        protocol,
        version,
    })
}

fn require_exact_string(
    obj: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<String, PlatformHttpError> {
    let Some(text) = obj.get(field).and_then(Value::as_str) else {
        return Err(invalid_request(format!("缺少字符串字段 {field}")));
    };
    if text.is_empty() {
        return Err(invalid_request(format!("字段 {field} 不能为空")));
    }
    Ok(text.to_string())
}

fn invalid_request(message: impl Into<String>) -> PlatformHttpError {
    PlatformHttpError::new(400, error_codes::INVALID_REQUEST, message)
}

/// 校验提供方对 `getServiceConnection` 的应答：
/// - 成功时保留 `connection` 对象全部结构与字段，原样封装返回；
/// - 显式 `FW_APP_*` 错误原码保留并按约定映射 HTTP 503/502；
/// - 任何非法结构、非对象 `connection` 或伪造 `FW_HOST_*` 均判为 502 `FW_HOST_INVALID_RESPONSE`。
pub(crate) fn parse_provider_control_reply(
    status: u16,
    body: &[u8],
) -> Result<Value, PlatformHttpError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        invalid_response("提供方返回的控制响应不是合法 JSON")
    })?;
    let Some(obj) = value.as_object() else {
        return Err(invalid_response("提供方返回的控制响应顶层必须是 JSON 对象"));
    };

    let has_non_null_error = obj.get("error").is_some_and(|v| !v.is_null());
    let has_connection = obj.contains_key("connection");

    if status == 200 && has_connection && !has_non_null_error {
        if obj.get("ok") == Some(&Value::Bool(false)) {
            return Err(invalid_response("提供方返回矛盾响应：ok=false 且携带 connection"));
        }
        let Some(connection) = obj.get("connection") else {
            return Err(invalid_response("提供方响应缺少 connection 对象"));
        };
        if !connection.is_object() {
            return Err(invalid_response("提供方返回的 connection 必须是 JSON 对象"));
        }
        return Ok(json!({ "connection": connection.clone() }));
    }

    if has_non_null_error && !has_connection {
        return Err(parse_provider_app_error(obj.get("error")));
    }

    Err(invalid_response("提供方响应不符合 getServiceConnection 平台约定"))
}

fn parse_provider_app_error(error_value: Option<&Value>) -> PlatformHttpError {
    let Some(error_obj) = error_value.and_then(Value::as_object) else {
        return invalid_response("提供方返回的 error 字段不是有效对象");
    };
    let Some(code) = error_obj.get("code").and_then(Value::as_str) else {
        return invalid_response("提供方错误对象缺少字符串错误码");
    };
    if !is_valid_app_error_code(code) {
        return invalid_response(format!("提供方返回非法错误码来源: {code}"));
    }
    let Some(message) = error_obj
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
    else {
        return invalid_response("提供方错误对象缺少非空 message");
    };
    PlatformHttpError::new(http_status_for_app_error(code), code, message)
}

fn invalid_response(message: impl Into<String>) -> PlatformHttpError {
    PlatformHttpError::new(502, error_codes::INVALID_RESPONSE, message)
}

/// 精确目标连接编排：核验注册 -> 现场读盘核验三元组 -> 核验受管运行态 -> 单次控制请求 -> 复核进程未变更。
pub(crate) fn connect_service(
    backend: &dyn ConnectRuntimeBackend,
    request: &ConnectRequest,
    timeout: Duration,
) -> Result<Value, PlatformHttpError> {
    let app = backend
        .find_registered_app(&request.app_id)
        .map_err(|error| PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error))?
        .ok_or_else(|| {
            PlatformHttpError::new(
                404,
                error_codes::APP_NOT_REGISTERED,
                format!("目标应用未在当前宿主注册: {}", request.app_id),
            )
        })?;

    let loaded = load_app_service_declaration(&app.app_id, &app.exe_path);
    verify_target_declaration(&loaded, &app.app_id, &request.protocol, &request.version)?;

    let (instance_seq, endpoint) = match backend
        .inspect_runtime(&app.app_id, &app.exe_path)
        .map_err(|error| PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error))?
    {
        ManagedRuntimeState::NotRunning => {
            return Err(PlatformHttpError::new(
                503,
                error_codes::APP_NOT_RUNNING,
                format!("{} 尚未在当前宿主运行", app.display_name()),
            ));
        }
        ManagedRuntimeState::PathMismatch => {
            return Err(PlatformHttpError::new(
                503,
                error_codes::APP_NOT_RUNNING,
                format!(
                    "{} 当前运行中的旧程序与已注册路径不一致，新目标尚未运行，请先手动停止或重启该应用",
                    app.display_name()
                ),
            ));
        }
        ManagedRuntimeState::Starting => {
            return Err(PlatformHttpError::new(
                503,
                error_codes::APP_STARTING,
                format!("{} 正在启动中", app.display_name()),
            ));
        }
        ManagedRuntimeState::ControlNotReady => {
            return Err(PlatformHttpError::new(
                503,
                error_codes::SERVICE_NOT_READY,
                format!("{} 控制通道尚未就绪", app.display_name()),
            ));
        }
        ManagedRuntimeState::ControlReady {
            instance_seq,
            endpoint,
        } => (instance_seq, endpoint),
    };

    let reply = match backend.request_connection(
        &app.app_id,
        instance_seq,
        &app.exe_path,
        &endpoint,
        &request.protocol,
        &request.version,
        timeout,
    ) {
        Ok(reply) => reply,
        Err(ProviderControlFailure::Timeout) => {
            return Err(PlatformHttpError::new(
                504,
                error_codes::CONNECTION_TIMEOUT,
                format!(
                    "向 {} 索取连接信息超时（超过 {} 秒上限）",
                    app.display_name(),
                    timeout.as_secs()
                ),
            ));
        }
        Err(ProviderControlFailure::InstanceChanged) => {
            verify_post_flight_consistency(backend, &app, instance_seq)?;
            return Err(runtime_changed_error(backend, &app));
        }
        Err(ProviderControlFailure::ConnectFailed) => {
            verify_post_flight_consistency(backend, &app, instance_seq)?;
            return Err(PlatformHttpError::new(
                503,
                error_codes::SERVICE_NOT_READY,
                format!("无法连接 {} 的控制通道", app.display_name()),
            ));
        }
        Err(ProviderControlFailure::InvalidProtocol) => {
            verify_post_flight_consistency(backend, &app, instance_seq)?;
            return Err(invalid_response(format!(
                "{} 返回的控制通道响应格式不合法",
                app.display_name()
            )));
        }
    };

    // 请求期间目标退出、取消注册、注册路径改指向另一份程序或进程切换时，一律丢弃旧进程迟到应答。
    verify_post_flight_consistency(backend, &app, instance_seq)?;

    parse_provider_control_reply(reply.status, &reply.body)
}

fn verify_post_flight_consistency(
    backend: &dyn ConnectRuntimeBackend,
    original_app: &RegisteredAppMeta,
    instance_seq: u64,
) -> Result<(), PlatformHttpError> {
    let latest_app = backend
        .find_registered_app(&original_app.app_id)
        .map_err(|error| PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error))?
        .ok_or_else(|| {
            PlatformHttpError::new(
                404,
                error_codes::APP_NOT_REGISTERED,
                format!("目标应用在索取连接期间已取消注册: {}", original_app.app_id),
            )
        })?;

    if !same_executable_path(&latest_app.exe_path, &original_app.exe_path) {
        return Err(runtime_changed_error(backend, &latest_app));
    }

    let still_current = backend
        .is_instance_current(&latest_app.app_id, instance_seq, &latest_app.exe_path)
        .map_err(|error| PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error))?;
    if !still_current {
        return Err(runtime_changed_error(backend, &latest_app));
    }
    Ok(())
}

fn verify_target_declaration(
    loaded: &DeclarationLoadResult,
    app_id: &str,
    protocol: &str,
    version: &str,
) -> Result<(), PlatformHttpError> {
    if let Some(file_error) = &loaded.file_error {
        return Err(PlatformHttpError::new(
            409,
            file_error.code.clone(),
            file_error.message.clone(),
        ));
    }
    if loaded
        .valid
        .iter()
        .any(|s| s.protocol == protocol && s.version == version)
    {
        return Ok(());
    }
    if loaded
        .duplicate_targets
        .contains(&(protocol.to_string(), version.to_string()))
    {
        return Err(PlatformHttpError::new(
            409,
            error_codes::DUPLICATE_SERVICE,
            format!("{app_id} 重复声明了 {protocol}@{version}，冲突项已全部隔离"),
        ));
    }
    let has_other_version_for_protocol = loaded.valid.iter().any(|s| s.protocol == protocol)
        || loaded.duplicate_targets.iter().any(|(p, _)| p == protocol);
    if has_other_version_for_protocol {
        return Err(PlatformHttpError::new(
            404,
            error_codes::VERSION_NOT_DECLARED,
            format!("{app_id} 未声明 {protocol} 的版本 {version}"),
        ));
    }
    if loaded.invalid_version_protocols.contains(protocol) {
        return Err(PlatformHttpError::new(
            409,
            error_codes::INVALID_DECLARATION,
            format!("{app_id} 对 {protocol} 的服务声明条目格式不合法"),
        ));
    }
    Err(PlatformHttpError::new(
        404,
        error_codes::SERVICE_NOT_DECLARED,
        format!("{app_id} 未声明服务协议 {protocol}"),
    ))
}

fn runtime_changed_error(
    backend: &dyn ConnectRuntimeBackend,
    app: &RegisteredAppMeta,
) -> PlatformHttpError {
    match backend.inspect_runtime(&app.app_id, &app.exe_path) {
        Ok(ManagedRuntimeState::NotRunning) => PlatformHttpError::new(
            503,
            error_codes::APP_NOT_RUNNING,
            format!("{} 当前注册目标未运行", app.display_name()),
        ),
        Ok(ManagedRuntimeState::PathMismatch) => PlatformHttpError::new(
            503,
            error_codes::APP_NOT_RUNNING,
            format!(
                "{} 已注册路径已变更为另一份程序，旧进程响应已丢弃，请先手动停止或重启该应用",
                app.display_name()
            ),
        ),
        Ok(ManagedRuntimeState::Starting) => PlatformHttpError::new(
            503,
            error_codes::APP_STARTING,
            format!("{} 正在重启，旧进程响应已丢弃", app.display_name()),
        ),
        Ok(ManagedRuntimeState::ControlNotReady | ManagedRuntimeState::ControlReady { .. }) => {
            PlatformHttpError::new(
                503,
                error_codes::SERVICE_NOT_READY,
                format!(
                    "{} 实例已切换，旧进程响应已丢弃，请重新获取连接",
                    app.display_name()
                ),
            )
        }
        Err(error) => PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error),
    }
}
