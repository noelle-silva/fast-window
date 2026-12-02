use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::thread;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;

use crate::app_lifecycle::manager::{app_status_inner, AppLifecycleManager};
use crate::host_actions::{self, HostActionErrorCode, HostActionRequest};
use crate::local_http::{self, LocalHttpRequest};

/// 默认端口：脚本需要一个可写死的地址，因此端口被占用时宁可启动失败也不静默换端口。
pub(crate) const DEFAULT_DEV_CONSOLE_PORT: u16 = 47821;
/// 宿主配置里覆盖默认端口的键名：CLI 与本服务各自持有一份端口，改一侧需同步改另一侧。
pub(crate) const DEV_CONSOLE_PORT_CONFIG_KEY: &str = "devConsolePort";
const BIND_ADDR: &str = "127.0.0.1";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevConsoleServerStatus {
    pub(crate) port: u16,
    pub(crate) listening: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

static SERVER_STATUS: OnceLock<DevConsoleServerStatus> = OnceLock::new();

pub(crate) fn status() -> Option<&'static DevConsoleServerStatus> {
    SERVER_STATUS.get()
}

/// 启动本地脚本入口。
///
/// 只在 dev profile 由 setup 调用；正式宿主不监听该端口。
/// 端口取自宿主配置（缺省 [`DEFAULT_DEV_CONSOLE_PORT`]），配置不合法即按默认值启动，
/// 与被占用时一样把原因写进状态，由 Dev 面板如实展示。
pub(crate) fn start(app: AppHandle, lifecycle: Arc<AppLifecycleManager>) {
    let (port, config_error) = resolve_port(&app);
    let status = match TcpListener::bind((BIND_ADDR, port)) {
        Ok(listener) => match thread::Builder::new()
            .name("fw-dev-console-server".to_string())
            .spawn(move || accept_loop(listener, app, lifecycle))
        {
            Ok(_) => DevConsoleServerStatus {
                port,
                listening: true,
                error: config_error,
            },
            Err(error) => DevConsoleServerStatus {
                port,
                listening: false,
                error: Some(format!("启动 Dev 控制台服务线程失败: {error}")),
            },
        },
        Err(error) => {
            let message = format!("绑定 {BIND_ADDR}:{port} 失败: {error}");
            eprintln!("[dev-console] {message}");
            DevConsoleServerStatus {
                port,
                listening: false,
                error: Some(message),
            }
        }
    };

    let _ = SERVER_STATUS.set(status);
}

/// 端口事实源：宿主配置 `devConsolePort` 优先，非法或缺失时回落到默认端口。
/// 返回值第二项是「配置有问题但仍启动了」的说明，不影响监听。
fn resolve_port(app: &AppHandle) -> (u16, Option<String>) {
    let configured = crate::config_store::read_app_config_map(app)
        .get(DEV_CONSOLE_PORT_CONFIG_KEY)
        .cloned();
    match parse_configured_port(configured.as_ref()) {
        Ok(port) => (port.unwrap_or(DEFAULT_DEV_CONSOLE_PORT), None),
        Err(message) => (DEFAULT_DEV_CONSOLE_PORT, Some(message)),
    }
}

/// 把配置里的原始值判成一个端口。
///
/// 三种结局：缺失即 `Ok(None)` 用默认端口；合法即 `Ok(Some(port))`；
/// 存在但不可用即 `Err(说明)`，由调用方回落默认端口并把原因挂到状态上。
fn parse_configured_port(raw: Option<&Value>) -> Result<Option<u16>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.as_u64().and_then(|value| u16::try_from(value).ok()) {
        Some(port) if port >= 1024 => Ok(Some(port)),
        _ => Err(format!(
            "配置项 {DEV_CONSOLE_PORT_CONFIG_KEY} 不是合法端口（1024-65535），已回落默认端口 {DEFAULT_DEV_CONSOLE_PORT}"
        )),
    }
}

/// 读取当前配置里声明的端口。缺失即默认值，配置不合法同样回落默认值。
pub(crate) fn configured_port(app: &AppHandle) -> u16 {
    let raw = crate::config_store::read_app_config_map(app)
        .get(DEV_CONSOLE_PORT_CONFIG_KEY)
        .cloned();
    parse_configured_port(raw.as_ref())
        .ok()
        .flatten()
        .unwrap_or(DEFAULT_DEV_CONSOLE_PORT)
}

/// 写入端口配置。
///
/// 只接受合法端口：写进一个用不了的值，只会让下次启动悄悄回落到默认值，
/// 使用者反而更难发现配错了。写盘立即生效，重启宿主后由新端口监听。
pub(crate) fn save_configured_port(app: &AppHandle, port: u16) -> Result<(), String> {
    let value = Value::from(port);
    parse_configured_port(Some(&value))?;
    crate::config_store::update_app_config_map(app, |map| {
        map.insert(DEV_CONSOLE_PORT_CONFIG_KEY.to_string(), value);
        Ok(())
    })
}

fn accept_loop(listener: TcpListener, app: AppHandle, lifecycle: Arc<AppLifecycleManager>) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => handle_connection(stream, &app, &lifecycle),
            Err(error) => {
                eprintln!("[dev-console] connection failed: {error}");
                break;
            }
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) {
    let request = match local_http::read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            local_http::write_json(&mut stream, 400, &error_body("BAD_REQUEST", error));
            return;
        }
    };

    let (status, body) = route(&request, app, lifecycle);
    local_http::write_json(&mut stream, status, &body);
}

fn route(
    request: &LocalHttpRequest,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> (u16, Value) {
    let route = request.path.split('?').next().unwrap_or_default();
    match (request.method.as_str(), route) {
        ("GET", "/health") => (200, health_body(app)),
        ("GET", "/apps") => apps_body(app, lifecycle),
        ("POST", "/actions") => actions_body(request, app, lifecycle),
        (_, "/health") | (_, "/apps") | (_, "/actions") => (
            405,
            error_body("METHOD_NOT_ALLOWED", "该入口不支持此请求方法"),
        ),
        _ => (404, error_body("NOT_FOUND", "Dev 控制台入口不存在")),
    }
}

fn health_body(app: &AppHandle) -> Value {
    let package = app.package_info();
    // 端口以实际监听值为准：配置改过之后，这里必须回传真实的那个。
    let port = status().map_or(DEFAULT_DEV_CONSOLE_PORT, |status| status.port);
    json!({
        "ok": true,
        "name": package.name,
        "version": package.version.to_string(),
        "profile": "dev",
        "port": port,
    })
}

fn apps_body(app: &AppHandle, lifecycle: &Arc<AppLifecycleManager>) -> (u16, Value) {
    let catalog = match host_actions::list_catalog(app) {
        Ok(catalog) => catalog,
        Err(error) => return (500, to_value(error, "读取应用注册表失败")),
    };

    let apps = catalog
        .iter()
        .map(|entry| {
            let status = app_status_inner(lifecycle, &entry.id).ok();
            json!({
                "id": entry.id,
                "name": entry.name,
                "running": status.as_ref().map(|value| value.running).unwrap_or(false),
                "phase": status.as_ref().and_then(|value| value.phase.clone()),
                "pid": status.as_ref().and_then(|value| value.pid),
            })
        })
        .collect::<Vec<_>>();

    (200, json!({ "ok": true, "apps": apps }))
}

fn actions_body(
    request: &LocalHttpRequest,
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> (u16, Value) {
    let payload = match serde_json::from_slice::<HostActionRequest>(&request.body) {
        Ok(payload) => payload,
        Err(error) => {
            return (
                400,
                error_body("BAD_REQUEST", format!("请求体解析失败: {error}")),
            )
        }
    };

    let target = match payload.resolve_target() {
        Ok(target) => target,
        Err(error) => return (error_status(error.code), to_value(error, "错误序列化失败")),
    };
    let outcome = tauri::async_runtime::block_on(host_actions::dispatch(
        app,
        lifecycle,
        payload.action,
        target,
    ));

    match outcome {
        Ok(response) => (200, to_value(response, "结果序列化失败")),
        Err(error) => (error_status(error.code), to_value(error, "错误序列化失败")),
    }
}

fn error_status(code: HostActionErrorCode) -> u16 {
    match code {
        HostActionErrorCode::DevProfileRequired => 403,
        HostActionErrorCode::CatalogUnavailable => 500,
        _ => 400,
    }
}

fn to_value<T: Serialize>(value: T, fallback: &str) -> Value {
    serde_json::to_value(value).unwrap_or_else(|error| {
        error_body("SERIALIZE_FAILED", format!("{fallback}: {error}"))
    })
}

fn error_body(code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "code": code, "message": message.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn configured_port_is_used_when_present() {
        assert_eq!(parse_configured_port(Some(&json!(50001))), Ok(Some(50001)));
    }

    #[test]
    fn missing_configuration_falls_back_to_default() {
        assert_eq!(parse_configured_port(None), Ok(None));
    }

    #[test]
    fn unusable_values_are_rejected_rather_than_silently_ignored() {
        // 端口 0 / 特权端口 / 越界 / 非数字都必须报错，而不是悄悄用默认值糊过去。
        for raw in [json!(0), json!(80), json!(70000), json!("abc"), json!(-1)] {
            assert!(
                parse_configured_port(Some(&raw)).is_err(),
                "值 {raw} 应当被判为不合法"
            );
        }
    }

    #[test]
    fn rejects_fractional_and_null_values() {
        assert!(parse_configured_port(Some(&json!(5000.5))).is_err());
        assert!(parse_configured_port(Some(&Value::Null)).is_err());
    }
}
