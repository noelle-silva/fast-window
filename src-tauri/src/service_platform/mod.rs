use std::io;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::AppHandle;

use crate::app_lifecycle::manager::AppLifecycleManager;

pub(crate) mod connect;
pub(crate) mod declaration;
pub(crate) mod discovery;
pub(crate) mod http_server;
pub(crate) mod protocol;

#[cfg(test)]
mod tests;

pub(crate) const HOST_SERVICE_URL_ENV: &str = "FW_HOST_SERVICE_URL";
pub(crate) const HOST_SERVICE_TOKEN_ENV: &str = "FW_HOST_SERVICE_TOKEN";
pub(crate) const LEGACY_CAPABILITY_URL_ENV: &str = "FW_HOST_CAPABILITY_URL";
pub(crate) const LEGACY_CAPABILITY_TOKEN_ENV: &str = "FW_HOST_CAPABILITY_TOKEN";
pub(crate) const CONTROL_TOKEN_HEADER: &str = "x-fw-control-token";
pub(crate) const SERVICE_DECLARATION_FILE: &str = "fw-capabilities.json";
pub(crate) const SUPPORTED_SCHEMA_VERSION: &str = "1.0.0";
pub(crate) const SERVICE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(3);

const BIND_ADDR: &str = "127.0.0.1:0";
const TOKEN_PREFIX: &str = "fw-host-service";

static HOST_SERVICE_ENDPOINT: OnceLock<HostServiceEndpoint> = OnceLock::new();

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostServiceEndpoint {
    pub(crate) url: String,
    pub(crate) token: String,
}

/// 所有受管子应用启动时统一获得的宿主服务连接环境变量。
pub(crate) fn host_service_env_vars() -> Vec<(String, String)> {
    HOST_SERVICE_ENDPOINT.get().map_or(Vec::new(), |endpoint| {
        vec![
            (HOST_SERVICE_URL_ENV.to_string(), endpoint.url.clone()),
            (HOST_SERVICE_TOKEN_ENV.to_string(), endpoint.token.clone()),
        ]
    })
}

/// 启动当前宿主会话的本机服务发现与连接协调 HTTP 服务（不向日志或 stdout 输出凭据）。
pub(crate) fn start_host_service_server(
    app: AppHandle,
    lifecycle: Arc<AppLifecycleManager>,
) -> Result<HostServiceEndpoint, String> {
    let listener =
        TcpListener::bind(BIND_ADDR).map_err(|e| format!("启动平台服务发现 HTTP 失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取平台服务发现端口失败: {e}"))?
        .port();
    let endpoint = HostServiceEndpoint {
        url: format!("http://127.0.0.1:{port}"),
        token: random_token(TOKEN_PREFIX),
    };

    let _ = HOST_SERVICE_ENDPOINT.set(endpoint.clone());

    let expected_token = endpoint.token.clone();
    let handler = Arc::new(http_server::TauriHostServiceHandler::new(app, lifecycle));
    thread::Builder::new()
        .name("fw-service-platform".to_string())
        .spawn(move || {
            serve_connections(listener.incoming(), move |stream| {
                http_server::handle_connection(stream, &expected_token, handler.as_ref());
            });
        })
        .map_err(|e| format!("启动平台服务发现线程失败: {e}"))?;

    Ok(endpoint)
}

/// 每条连接独立工作线程处理，避免单次 `getServiceConnection` 超时等待阻塞其他请求。
fn serve_connections<I, F>(connections: I, handler: F)
where
    I: Iterator<Item = io::Result<TcpStream>>,
    F: Fn(TcpStream) + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    for stream in connections {
        match stream {
            Ok(stream) => {
                let handler = Arc::clone(&handler);
                if let Err(error) = thread::Builder::new()
                    .name("fw-service-conn".to_string())
                    .spawn(move || handler(stream))
                {
                    eprintln!("[service-platform] 连接处理线程启动失败: {error}");
                }
            }
            Err(error) => {
                eprintln!("[service-platform] accept failed: {error}");
                break;
            }
        }
    }
}

fn random_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("failed to generate host service token");
    format!("{prefix}-{}", hex_token(&bytes))
}

fn hex_token(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
