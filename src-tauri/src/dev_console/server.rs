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
/// 宿主配置里覆盖默认端口的键名，也是启动配置 `launch.local.json` 里的同名项。
pub(crate) const DEV_CONSOLE_PORT_CONFIG_KEY: &str = "devConsolePort";
const BIND_ADDR: &str = "127.0.0.1";

/// 端口来源。面板要如实说出「这个号是谁定的」，否则使用者会去改一处、被另一处盖住。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DevConsolePortSource {
    /// 启动配置 `launch.local.json` 按分支指定，宿主配置改不动它。
    LaunchConfig,
    /// 宿主配置里声明。
    HostConfig,
    /// 谁都没写，用默认值。
    Default,
}

/// 端口裁决结果：值、来源、以及「配置有问题但仍启动了」的说明。
#[derive(Clone, Debug)]
pub(crate) struct ResolvedDevConsolePort {
    pub(crate) port: u16,
    pub(crate) source: DevConsolePortSource,
    pub(crate) warning: Option<String>,
}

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
/// 端口裁决见 [`resolve_port`]，不合法即按默认值启动并把原因写进状态，由 Dev 面板如实展示。
pub(crate) fn start(app: AppHandle, lifecycle: Arc<AppLifecycleManager>) {
    let resolved = resolve_port(&app);
    let port = resolved.port;
    let config_error = resolved.warning;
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

/// 端口事实源，优先级从高到低：
///
/// 1. 启动配置 `launch.local.json` 的 `devConsolePort`——由 eucli-cf 开分支时分配，
///    代表「这个分支就该用这个号」，因此压过宿主配置；
/// 2. 宿主配置里的同名项——单开时由 Dev 面板写入；
/// 3. [`DEFAULT_DEV_CONSOLE_PORT`]。
///
/// `warning` 是「配置有问题但仍启动了」的说明，不影响监听。
fn resolve_port(app: &AppHandle) -> ResolvedDevConsolePort {
    let configured = crate::config_store::read_app_config_map(app)
        .get(DEV_CONSOLE_PORT_CONFIG_KEY)
        .cloned();
    decide_port(
        crate::launch_config::current().dev_console_port(),
        configured.as_ref(),
    )
}

/// 纯裁决函数：三个候选值从高到低排一次，测试直接盯这一层。
fn decide_port(
    from_launch_config: Option<u16>,
    from_host_config: Option<&Value>,
) -> ResolvedDevConsolePort {
    if let Some(port) = from_launch_config {
        return ResolvedDevConsolePort {
            port,
            source: DevConsolePortSource::LaunchConfig,
            warning: None,
        };
    }

    match parse_configured_port(from_host_config) {
        Ok(Some(port)) => ResolvedDevConsolePort {
            port,
            source: DevConsolePortSource::HostConfig,
            warning: None,
        },
        Ok(None) => ResolvedDevConsolePort {
            port: DEFAULT_DEV_CONSOLE_PORT,
            source: DevConsolePortSource::Default,
            warning: None,
        },
        Err(message) => ResolvedDevConsolePort {
            port: DEFAULT_DEV_CONSOLE_PORT,
            source: DevConsolePortSource::Default,
            warning: Some(message),
        },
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
        Some(port) if port >= crate::launch_config::MIN_USABLE_PORT => Ok(Some(port)),
        _ => Err(format!(
            "配置项 {DEV_CONSOLE_PORT_CONFIG_KEY} 不是合法端口（{}-65535），已回落默认端口 {DEFAULT_DEV_CONSOLE_PORT}",
            crate::launch_config::MIN_USABLE_PORT
        )),
    }
}

/// 读取当前生效的端口裁决结果，供 Dev 面板展示「这个号是谁定的」。
pub(crate) fn resolved_port(app: &AppHandle) -> ResolvedDevConsolePort {
    resolve_port(app)
}

/// 写入端口配置。
///
/// 只接受合法端口：写进一个用不了的值，只会让下次启动悄悄回落到默认值，
/// 使用者反而更难发现配错了。写盘立即生效，重启宿主后由新端口监听。
///
/// 启动配置已指定端口时拒绝写入：那份文件才是这个分支的事实源，
/// 让它被一个永远不生效的值悄悄盖住，比直接报错更难查。
pub(crate) fn save_configured_port(app: &AppHandle, port: u16) -> Result<(), String> {
    ensure_host_config_writable(crate::launch_config::current().dev_console_port())?;
    let value = Value::from(port);
    parse_configured_port(Some(&value))?;
    crate::config_store::update_app_config_map(app, |map| {
        map.insert(DEV_CONSOLE_PORT_CONFIG_KEY.to_string(), value);
        Ok(())
    })
}

/// 端口由启动配置指定时，宿主配置这条路要关上。
///
/// 说清「谁在压着它、该去改哪」，比让人在面板里改完发现没反应强得多。
fn ensure_host_config_writable(from_launch_config: Option<u16>) -> Result<(), String> {
    match from_launch_config {
        None => Ok(()),
        Some(port) => Err(format!(
            "当前端口 {port} 由启动配置 {} 指定，宿主设置改不动它；\
             要换端口请改那份文件里的 {DEV_CONSOLE_PORT_CONFIG_KEY}",
            crate::launch_config::LAUNCH_CONFIG_FILE
        )),
    }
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

    #[test]
    fn launch_config_wins_over_host_config() {
        // 分支里那份启动配置代表「这个分支就该用这个号」，面板里改的宿主配置压不过它。
        let resolved = decide_port(Some(20002), Some(&json!(50001)));
        assert_eq!(resolved.port, 20002);
        assert_eq!(resolved.source, DevConsolePortSource::LaunchConfig);
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn host_config_is_used_when_launch_config_is_silent() {
        let resolved = decide_port(None, Some(&json!(50001)));
        assert_eq!(resolved.port, 50001);
        assert_eq!(resolved.source, DevConsolePortSource::HostConfig);
    }

    #[test]
    fn default_port_is_used_when_nobody_speaks() {
        let resolved = decide_port(None, None);
        assert_eq!(resolved.port, DEFAULT_DEV_CONSOLE_PORT);
        assert_eq!(resolved.source, DevConsolePortSource::Default);
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn unusable_host_config_falls_back_and_explains_itself() {
        let resolved = decide_port(None, Some(&json!(80)));
        assert_eq!(resolved.port, DEFAULT_DEV_CONSOLE_PORT);
        assert_eq!(resolved.source, DevConsolePortSource::Default);
        assert!(
            resolved.warning.is_some(),
            "回落必须带原因，否则使用者查不到为什么端口没生效"
        );
    }

    #[test]
    fn launch_config_shadows_a_broken_host_config_without_warning() {
        // 启动配置已经定死端口时，宿主配置里的旧值连警告都不该产生：它根本不参与裁决。
        let resolved = decide_port(Some(20002), Some(&json!(80)));
        assert_eq!(resolved.port, 20002);
        assert_eq!(resolved.source, DevConsolePortSource::LaunchConfig);
        assert_eq!(resolved.warning, None);
    }

    #[test]
    fn port_source_serializes_to_camel_case_for_the_panel() {
        for (source, expected) in [
            (DevConsolePortSource::LaunchConfig, "\"launchConfig\""),
            (DevConsolePortSource::HostConfig, "\"hostConfig\""),
            (DevConsolePortSource::Default, "\"default\""),
        ] {
            assert_eq!(serde_json::to_string(&source).unwrap(), expected);
        }
    }

    #[test]
    fn saving_host_config_is_refused_when_launch_config_pins_the_port() {
        // 面板里写一个永远不生效的值，比不让写更糟：这里必须明确拒绝并指出该改哪。
        let error = ensure_host_config_writable(Some(20002))
            .expect_err("端口被启动配置钉住时不应允许写宿主配置");
        assert!(error.contains("20002"), "报错要指出当前端口：{error}");
        assert!(
            error.contains(crate::launch_config::LAUNCH_CONFIG_FILE),
            "报错要指出该改哪份文件：{error}"
        );
        assert!(
            error.contains(DEV_CONSOLE_PORT_CONFIG_KEY),
            "报错要指出该改哪个字段：{error}"
        );
    }

    #[test]
    fn saving_host_config_is_allowed_when_launch_config_is_silent() {
        assert_eq!(ensure_host_config_writable(None), Ok(()));
    }
}
