use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tauri::AppHandle;

use crate::app_lifecycle::{request_service_connection, AppControlEndpoint, AppLifecycleManager};
use crate::local_http;

use super::connect::{
    connect_service, parse_connect_request, ConnectRequest, ConnectRuntimeBackend,
    ManagedRuntimeState, ProviderControlFailure, ProviderControlReply,
};
use super::discovery::{
    discover_services_with_resolvers, parse_discover_query, DiscoverQuery, RegisteredAppMeta,
    ServiceDiscoveryResponse,
};
use super::protocol::{error_codes, PlatformHttpError};
use super::{CONTROL_TOKEN_HEADER, SERVICE_CONNECTION_TIMEOUT};

pub(crate) trait HostServiceHandler: Send + Sync {
    fn discover(&self, query: DiscoverQuery) -> Result<ServiceDiscoveryResponse, PlatformHttpError>;
    fn connect(&self, request: ConnectRequest) -> Result<Value, PlatformHttpError>;
}

pub(crate) struct TauriHostServiceHandler {
    app: AppHandle,
    lifecycle: Arc<AppLifecycleManager>,
}

impl TauriHostServiceHandler {
    pub(crate) fn new(app: AppHandle, lifecycle: Arc<AppLifecycleManager>) -> Self {
        Self { app, lifecycle }
    }
}

impl ConnectRuntimeBackend for TauriHostServiceHandler {
    fn find_registered_app(&self, app_id: &str) -> Result<Option<RegisteredAppMeta>, String> {
        crate::app_registry::load_registered_app_meta(&self.app, app_id)
    }

    fn inspect_runtime(
        &self,
        app_id: &str,
        expected_exe_path: &Path,
    ) -> Result<ManagedRuntimeState, String> {
        self.lifecycle
            .inspect_service_runtime(app_id, expected_exe_path)
    }

    fn is_instance_current(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
    ) -> Result<bool, String> {
        self.lifecycle
            .is_instance_current(app_id, instance_seq, expected_exe_path)
    }

    fn request_connection(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
        endpoint: &AppControlEndpoint,
        protocol: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<ProviderControlReply, ProviderControlFailure> {
        let lifecycle = Arc::clone(&self.lifecycle);
        let target_id = app_id.to_string();
        let target_exe = expected_exe_path.to_path_buf();
        request_service_connection(endpoint, protocol, version, timeout, move || {
            lifecycle
                .is_instance_current(&target_id, instance_seq, &target_exe)
                .unwrap_or(false)
        })
    }
}

impl HostServiceHandler for TauriHostServiceHandler {
    fn discover(&self, query: DiscoverQuery) -> Result<ServiceDiscoveryResponse, PlatformHttpError> {
        let apps = crate::app_registry::load_registered_app_metas(&self.app, query.include_icon)
            .map_err(|error| PlatformHttpError::new(500, error_codes::INTERNAL_ERROR, error))?;
        Ok(discover_services_with_resolvers(
            &apps,
            &query,
            crate::app_registry::resolve_registered_app_name_fallback,
            crate::app_registry::resolve_registered_app_icon_data_url,
        ))
    }

    fn connect(&self, request: ConnectRequest) -> Result<Value, PlatformHttpError> {
        connect_service(self, &request, SERVICE_CONNECTION_TIMEOUT)
    }
}

pub(crate) fn handle_connection(
    mut stream: TcpStream,
    expected_token: &str,
    handler: &dyn HostServiceHandler,
) {
    let request = match local_http::read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            write_error(
                &mut stream,
                &PlatformHttpError::new(400, error_codes::INVALID_REQUEST, error),
            );
            return;
        }
    };

    let provided_token = request.header(CONTROL_TOKEN_HEADER).unwrap_or_default();
    if !constant_time_eq(provided_token.as_bytes(), expected_token.as_bytes()) {
        write_error(
            &mut stream,
            &PlatformHttpError::new(401, error_codes::INVALID_SESSION, "宿主会话凭据无效"),
        );
        return;
    }

    let (status, body) = route_request(&request.method, &request.path, &request.body, handler);
    local_http::write_json(&mut stream, status, &body);
}

fn route_request(
    method: &str,
    path: &str,
    body: &[u8],
    handler: &dyn HostServiceHandler,
) -> (u16, Value) {
    let (route, query) = match path.split_once('?') {
        Some((route, query)) => (route, Some(query)),
        None => (path, None),
    };

    match (method, route) {
        ("GET", "/services") => match parse_discover_query(path).and_then(|q| handler.discover(q)) {
            Ok(response) => serialize_ok(response),
            Err(error) => (error.status, error.to_json()),
        },
        ("POST", "/services/connect") => {
            if query.is_some_and(|q| !q.is_empty()) {
                let err = PlatformHttpError::new(
                    400,
                    error_codes::INVALID_REQUEST,
                    "/services/connect 不接受查询参数",
                );
                return (err.status, err.to_json());
            }
            match parse_connect_request(body).and_then(|req| handler.connect(req)) {
                Ok(value) => (200, value),
                Err(error) => (error.status, error.to_json()),
            }
        }
        (_, "/services" | "/services/connect") => {
            let err = PlatformHttpError::new(
                405,
                error_codes::INVALID_REQUEST,
                "平台服务接口不支持该请求方法",
            );
            (err.status, err.to_json())
        }
        _ => {
            let err = PlatformHttpError::new(
                404,
                error_codes::INVALID_REQUEST,
                "平台服务接口不存在",
            );
            (err.status, err.to_json())
        }
    }
}

fn serialize_ok<T: serde::Serialize>(value: T) -> (u16, Value) {
    match serde_json::to_value(value) {
        Ok(json) => (200, json),
        Err(error) => {
            let err = PlatformHttpError::new(
                500,
                error_codes::INTERNAL_ERROR,
                format!("响应序列化失败: {error}"),
            );
            (err.status, err.to_json())
        }
    }
}

fn write_error(stream: &mut TcpStream, error: &PlatformHttpError) {
    local_http::write_json(stream, error.status, &error.to_json());
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}
