//! 正式版命令行控制服务的本地 HTTP 监听器与路由分发。
//!
//! 特点：
//! - 严格绑定 `127.0.0.1` 回环地址；
//! - 支持运行时按需启动、停止与切换端口（通过 `AtomicBool` + 自连唤醒退出 accept 循环，零阻塞睡眠）；
//! - 令牌存储在共享 `RwLock` 中，保存/重置后即时生效；
//! - 完整兼容旧 `/health`、`/apps`、`/actions` 入口与新版 `/v1/...` 全部控制域。

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};

use serde_json::{json, Value};
use tauri::AppHandle;

use crate::app_lifecycle::manager::{app_status_inner, AppLifecycleManager};
use crate::cli_control::auth::{authorize_request, AUTHORIZATION_HEADER, CONTROL_TOKEN_HEADER};
use crate::cli_control::handlers::{self, err_response, host_action_error_to_api, ApiResult};
use crate::host_actions::{self, HostActionRequest};
use crate::local_http::{self, LocalHttpRequest};

const BIND_ADDR: &str = "127.0.0.1";

pub(crate) struct RunningServer {
    port: u16,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub(crate) fn start(
        port: u16,
        app: AppHandle,
        lifecycle: Arc<AppLifecycleManager>,
        token: Arc<RwLock<Option<String>>>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind((BIND_ADDR, port))
            .map_err(|error| format!("绑定 {BIND_ADDR}:{port} 失败: {error}"))?;
        let actual_port = listener
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or(port);
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop_flag = shutdown.clone();

        let join = thread::Builder::new()
            .name("fw-cli-control-server".to_string())
            .spawn(move || {
                accept_loop(listener, stop_flag, move |req| {
                    let expected = token.read().ok().and_then(|g| g.clone());
                    handle_host_request(&req, &app, &lifecycle, actual_port, expected.as_deref())
                });
            })
            .map_err(|error| format!("启动命令行控制服务线程失败: {error}"))?;

        Ok(Self {
            port: actual_port,
            shutdown,
            join: Some(join),
        })
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn stop(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect((BIND_ADDR, self.port));
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.shutdown.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect((BIND_ADDR, self.port));
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }
}

fn accept_loop<F>(listener: TcpListener, shutdown: Arc<AtomicBool>, dispatch: F)
where
    F: Fn(LocalHttpRequest) -> ApiResult + Send + Sync + 'static,
{
    let dispatch = Arc::new(dispatch);
    for incoming in listener.incoming() {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(mut stream) = incoming else {
            break;
        };
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let handler = dispatch.clone();
        // 每个请求在独立线程处理，避免耗时商店等待或能力调用阻塞 `/health` 与其他请求。
        let _ = thread::Builder::new()
            .name("fw-cli-control-req".to_string())
            .spawn(move || {
                let (status, body) = match local_http::read_request(&mut stream) {
                    Ok(request) => handler(request),
                    Err(error) => err_response(400, "BAD_REQUEST", error),
                };
                local_http::write_json(&mut stream, status, &body);
            });
    }
}

fn handle_host_request(
    request: &LocalHttpRequest,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
    listening_port: u16,
    expected_token: Option<&str>,
) -> ApiResult {
    let route = request.path.split('?').next().unwrap_or_default();
    if let Err(message) = authorize_request(
        request.method.as_str(),
        route,
        expected_token,
        request.header(CONTROL_TOKEN_HEADER),
        request.header(AUTHORIZATION_HEADER),
    ) {
        return err_response(401, "UNAUTHORIZED", message);
    }

    match (request.method.as_str(), route) {
        ("GET", "/health") => (200, health_body(app, listening_port, expected_token.is_some())),
        ("GET", "/apps") => legacy_apps_body(app, lifecycle),
        ("POST", "/actions") => legacy_actions_body(request, app, lifecycle),
        _ => dispatch_v1(request, route, app, lifecycle),
    }
}

fn dispatch_v1(
    request: &LocalHttpRequest,
    route: &str,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let method = request.method.as_str();
    match (method, route) {
        ("GET", "/v1/apps") => handlers::apps::handle_list(app, lifecycle),
        ("POST", "/v1/apps/get") => handlers::apps::handle_get(&request.body, app, lifecycle),
        ("POST", "/v1/apps/register") => handlers::apps::handle_register(&request.body, app),
        ("POST", "/v1/apps/update") => handlers::apps::handle_update(&request.body, app),
        ("POST", "/v1/apps/unregister") => {
            handlers::apps::handle_unregister(&request.body, app, lifecycle)
        }
        ("POST", "/v1/apps/shortcuts/list") => {
            handlers::apps::handle_shortcuts_list(&request.body, app, lifecycle)
        }
        ("POST", "/v1/apps/shortcuts/upsert") => {
            handlers::apps::handle_shortcuts_upsert(&request.body, app)
        }
        ("POST", "/v1/apps/shortcuts/remove") => {
            handlers::apps::handle_shortcuts_remove(&request.body, app)
        }
        ("POST", "/v1/store/catalog") => handlers::store::handle_catalog(&request.body, app),
        ("POST", "/v1/store/install") => {
            handlers::store::handle_install(&request.body, app, lifecycle)
        }
        ("POST", "/v1/store/update") => {
            handlers::store::handle_update(&request.body, app, lifecycle)
        }
        ("GET", "/v1/store/tasks") => handlers::store::handle_tasks_list(app),
        ("POST", "/v1/store/tasks/cancel") => {
            handlers::store::handle_tasks_cancel(&request.body, app)
        }
        ("POST", "/v1/store/tasks/dismiss") => {
            handlers::store::handle_tasks_dismiss(&request.body, app)
        }
        ("POST", "/v1/service/info") => handlers::service::handle_info(&request.body, app),
        ("POST", "/v1/service/config") => handlers::service::handle_config(&request.body, app),
        ("POST", "/v1/capabilities/list") => {
            handlers::capabilities::handle_list(&request.body, app, lifecycle)
        }
        ("POST", "/v1/capabilities/options") => {
            handlers::capabilities::handle_options(&request.body, app, lifecycle)
        }
        ("POST", "/v1/capabilities/invoke") => {
            handlers::capabilities::handle_invoke(&request.body, app, lifecycle)
        }
        ("GET", "/v1/host/info") => handlers::host::handle_info(app),
        ("GET", "/v1/host/env") => handlers::host::handle_env(),
        ("GET", "/v1/host/settings") => handlers::host::handle_settings_get(app),
        ("POST", "/v1/host/settings") => handlers::host::handle_settings_set(&request.body, app),
        ("POST", "/v1/host/window") => handlers::host::handle_window(&request.body, app),
        ("POST", "/v1/host/toast") => handlers::host::handle_toast(&request.body, app),
        ("POST", "/v1/host/update/check") => handlers::store::handle_host_update_check(&request.body),
        ("POST", "/v1/host/update/download") => {
            handlers::store::handle_host_update_download(&request.body, app)
        }
        _ => err_response(404, "NOT_FOUND", format!("控制入口不存在: {method} {route}")),
    }
}

fn health_body(app: &AppHandle, port: u16, auth_required: bool) -> Value {
    let package = app.package_info();
    let profile = if crate::dev_profile::is_dev_profile() {
        "dev"
    } else {
        "release"
    };
    json!({
        "ok": true,
        "name": package.name,
        "version": package.version.to_string(),
        "profile": profile,
        "port": port,
        "authRequired": auth_required,
        "apiVersion": "v1",
    })
}

fn legacy_apps_body(app: &AppHandle, lifecycle: &Arc<AppLifecycleManager>) -> ApiResult {
    let catalog = match host_actions::list_catalog(app) {
        Ok(catalog) => catalog,
        Err(error) => return host_action_error_to_api(error),
    };
    let apps = catalog
        .iter()
        .map(|entry| {
            let status = app_status_inner(lifecycle, &entry.id).ok();
            json!({
                "id": entry.id,
                "name": entry.name,
                "running": status.as_ref().map(|v| v.running).unwrap_or(false),
                "phase": status.as_ref().and_then(|v| v.phase),
                "pid": status.as_ref().and_then(|v| v.pid),
            })
        })
        .collect::<Vec<_>>();
    (200, json!({ "ok": true, "apps": apps }))
}

fn legacy_actions_body(
    request: &LocalHttpRequest,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let payload = match serde_json::from_slice::<HostActionRequest>(&request.body) {
        Ok(payload) => payload,
        Err(error) => return err_response(400, "BAD_REQUEST", format!("请求体解析失败: {error}")),
    };
    let target = match payload.resolve_target() {
        Ok(target) => target,
        Err(error) => return host_action_error_to_api(error),
    };
    let outcome = tauri::async_runtime::block_on(host_actions::dispatch(
        app,
        lifecycle,
        payload.action,
        target,
    ));
    match outcome {
        Ok(response) => match serde_json::to_value(response) {
            Ok(val) => (200, val),
            Err(error) => err_response(500, "SERIALIZE_FAILED", format!("结果序列化失败: {error}")),
        },
        Err(error) => host_action_error_to_api(error),
    }
}

/// 供单元测试验证「零睡眠动态启停 + 鉴权中间件」的临时端口服务（绑定 `127.0.0.1:0`）。
#[cfg(test)]
pub(crate) struct EphemeralTestServer {
    running: RunningServer,
}

#[cfg(test)]
impl EphemeralTestServer {
    pub(crate) fn start(token: Option<String>) -> Result<Self, String> {
        let listener = TcpListener::bind((BIND_ADDR, 0))
            .map_err(|error| format!("绑定测试端口失败: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("读取测试端口失败: {error}"))?
            .port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop_flag = shutdown.clone();
        let expected = Arc::new(token);

        let join = thread::Builder::new()
            .name("fw-cli-control-test".to_string())
            .spawn(move || {
                accept_loop(listener, stop_flag, move |req| {
                    let route = req.path.split('?').next().unwrap_or_default();
                    if let Err(msg) = authorize_request(
                        req.method.as_str(),
                        route,
                        expected.as_deref(),
                        req.header(CONTROL_TOKEN_HEADER),
                        req.header(AUTHORIZATION_HEADER),
                    ) {
                        return err_response(401, "UNAUTHORIZED", msg);
                    }
                    if req.method == "GET" && route == "/health" {
                        return (
                            200,
                            json!({
                                "ok": true,
                                "name": "Fast Window",
                                "version": env!("CARGO_PKG_VERSION"),
                                "port": port,
                                "authRequired": expected.is_some(),
                                "apiVersion": "v1"
                            }),
                        );
                    }
                    err_response(404, "NOT_FOUND", "test route")
                });
            })
            .map_err(|error| format!("启动测试线程失败: {error}"))?;

        Ok(Self {
            running: RunningServer {
                port,
                shutdown,
                join: Some(join),
            },
        })
    }

    pub(crate) fn port(&self) -> u16 {
        self.running.port()
    }

    pub(crate) fn stop(self) {
        self.running.stop();
    }
}
