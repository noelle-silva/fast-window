use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::thread;

use serde::Serialize;
use serde_json::Value;
use tauri::AppHandle;

use crate::app_capabilities::CapabilityTimeoutBudget;
use crate::app_lifecycle::manager::AppLifecycleManager;

pub(super) mod capability_service;
pub(super) mod http_transport;

use capability_service::CapabilityService;

const BIND_ADDR: &str = "127.0.0.1:0";

static CAPABILITY_ENDPOINT: OnceLock<CapabilityServerEndpoint> = OnceLock::new();

pub(crate) fn capability_server_env_vars() -> Vec<(String, String)> {
    CAPABILITY_ENDPOINT.get().map_or(Vec::new(), |ep| {
        vec![
            ("FW_HOST_CAPABILITY_URL".to_string(), ep.url.clone()),
            ("FW_HOST_CAPABILITY_TOKEN".to_string(), ep.token.clone()),
        ]
    })
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CapabilityServerEndpoint {
    pub(crate) url: String,
    pub(crate) token: String,
}

pub(crate) fn start_capability_server(
    app: AppHandle,
    lifecycle: Arc<AppLifecycleManager>,
) -> Result<CapabilityServerEndpoint, String> {
    let listener =
        TcpListener::bind(BIND_ADDR).map_err(|e| format!("启动能力HTTP服务失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取能力HTTP服务端口失败: {e}"))?
        .port();
    let endpoint = CapabilityServerEndpoint {
        url: format!("http://127.0.0.1:{port}"),
        token: random_token("fw-host-capability"),
    };

    let _ = CAPABILITY_ENDPOINT.set(endpoint.clone());
    announce_server_ready(&endpoint);

    let expected_token = endpoint.token.clone();
    let service = Arc::new(CapabilityService::new(app, lifecycle));
    thread::Builder::new()
        .name("fw-capability-server".to_string())
        .spawn(move || {
            serve_connections(listener.incoming(), move |stream| {
                http_transport::handle_connection(stream, &expected_token, service.as_ref());
            });
        })
        .map_err(|e| format!("启动能力HTTP服务线程失败: {e}"))?;

    Ok(endpoint)
}

/// 每条接入连接派生独立工作线程，慢能力调用不会阻塞 `accept` 循环与其他请求。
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
                    .name("fw-capability-conn".to_string())
                    .spawn(move || handler(stream))
                {
                    eprintln!("[capability-server] 连接处理线程启动失败: {error}");
                }
            }
            Err(error) => {
                eprintln!("[capability-server] connection failed: {error}");
                break;
            }
        }
    }
}

fn announce_server_ready(endpoint: &CapabilityServerEndpoint) {
    write_stdout_json_line(serde_json::json!({
        "type": "fw-host-capability-server-ready",
        "capabilityServer": {
            "mode": "http",
            "url": endpoint.url,
            "token": endpoint.token,
            "protocolVersion": 1
        }
    }));
}

pub(super) struct CapabilityHttpResponse {
    pub(super) status: u16,
    pub(super) body: Value,
}

impl CapabilityHttpResponse {
    pub(super) fn json(status: u16, body: Value) -> Self {
        Self { status, body }
    }

    pub(super) fn error(status: u16, error: impl Into<String>) -> Self {
        Self {
            status,
            body: error_body(error),
        }
    }

    pub(super) fn serialized<T: Serialize>(status: u16, value: T) -> Self {
        match serde_json::to_value(value) {
            Ok(body) => Self::json(status, body),
            Err(error) => Self::error(500, format!("响应序列化失败: {error}")),
        }
    }
}

fn error_body(error: impl Into<String>) -> Value {
    serde_json::json!({ "ok": false, "error": error.into() })
}

/// 一条接入请求的传输层上下文：透传预算与上游断连探测器。
pub(super) struct CapabilityRequestContext {
    pub(super) timeout_budget: Option<CapabilityTimeoutBudget>,
    pub(super) cancel_watcher: Option<TcpStream>,
}

/// HTTP 传输层与业务处理之间的抽象。
///
/// 返回 `None` 表示调用方已断开，连接应安静结束、不再写响应。
pub(super) trait CapabilityRequestHandler: Send + Sync {
    fn handle_request(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        context: CapabilityRequestContext,
    ) -> Option<CapabilityHttpResponse>;
}

fn random_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("failed to generate capability server token");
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

fn write_stdout_json_line(value: Value) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{}", value);
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::capability_service::capability_error_response;
    use super::*;
    use crate::app_capabilities::{
        build_control_request_options, AppCapabilityError, AppCapabilityExecutionOptions,
    };
    use crate::app_lifecycle::{
        send_control_json_with_options, AppControlEndpoint, ControlChannelError,
    };
    use crate::local_http;
    use serde_json::Value;
    use std::io::{ErrorKind, Read, Write};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    const TEST_TOKEN: &str = "test-capability-token";

    fn start_host<H: CapabilityRequestHandler + 'static>(
        handler: Arc<H>,
        connections: usize,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind host");
        let address = listener.local_addr().expect("host address");
        let server = thread::spawn(move || {
            serve_connections(listener.incoming().take(connections), move |stream| {
                http_transport::handle_connection(stream, TEST_TOKEN, handler.as_ref());
            });
        });
        (address, server)
    }

    /// 可中断的定时等待：用通道超时代替阻塞睡眠。
    fn wait_for(duration: Duration) {
        let (_sender, receiver) = mpsc::channel::<()>();
        let _ = receiver.recv_timeout(duration);
    }

    fn raw_post(path: &str, body: &str, extra_headers: &str) -> String {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-FW-Control-Token: {TEST_TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
            body.len(),
        )
    }

    fn send_http(address: SocketAddr, request: &str) -> (Duration, String) {
        let mut stream = TcpStream::connect(address).expect("connect host");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        let started = Instant::now();
        stream
            .write_all(request.as_bytes())
            .expect("write request");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        (started.elapsed(), String::from_utf8_lossy(&response).to_string())
    }

    fn response_status(response: &str) -> u16 {
        response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .expect("response status")
    }

    fn response_json_body(response: &str) -> Value {
        let (_, body) = response.split_once("\r\n\r\n").expect("response body");
        serde_json::from_str(body).expect("response json")
    }

    /// mock 下游：读走一条控制请求后执行 `after_request`。
    fn spawn_downstream<F>(after_request: F) -> (SocketAddr, thread::JoinHandle<()>)
    where
        F: FnOnce(local_http::LocalHttpRequest, TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind downstream");
        let address = listener.local_addr().expect("downstream address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let request = local_http::read_request(&mut stream).expect("read downstream request");
            after_request(request, stream);
        });
        (address, server)
    }

    fn write_downstream_response(stream: &mut TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body,
        );
        stream
            .write_all(response.as_bytes())
            .expect("write downstream response");
    }

    fn write_downstream_success(stream: &mut TcpStream, text: &str) {
        write_downstream_response(stream, "200 OK", &format!(r#"{{"text":"{text}"}}"#));
    }

    fn observe_downstream_close(mut stream: TcpStream, limit: Duration) -> Duration {
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("set observe timeout");
        let started = Instant::now();
        let mut buffer = [0u8; 64];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => return started.elapsed(),
                Ok(_) => continue,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    assert!(
                        started.elapsed() < limit,
                        "下游连接在 {limit:?} 内未被宿主关闭",
                    );
                }
                Err(_) => return started.elapsed(),
            }
        }
    }

    struct ConcurrentHandler;

    impl CapabilityRequestHandler for ConcurrentHandler {
        fn handle_request(
            &self,
            _method: &str,
            _path: &str,
            body: &[u8],
            _context: CapabilityRequestContext,
        ) -> Option<CapabilityHttpResponse> {
            if body.windows(4).any(|window| window == b"slow") {
                wait_for(Duration::from_millis(1500));
            }
            Some(CapabilityHttpResponse::json(
                200,
                serde_json::json!({ "ok": true }),
            ))
        }
    }

    #[test]
    fn slow_request_does_not_block_concurrent_request() {
        let (address, server) = start_host(Arc::new(ConcurrentHandler), 2);

        let slow_client = thread::spawn(move || {
            send_http(
                address,
                &raw_post("/capability/invoke", r#"{"slow":true}"#, ""),
            )
        });
        wait_for(Duration::from_millis(150));

        let (fast_elapsed, fast_response) =
            send_http(address, &raw_post("/capability/invoke", "{}", ""));
        assert_eq!(response_status(&fast_response), 200);
        assert!(
            fast_elapsed <= Duration::from_millis(300),
            "快速请求被慢请求阻塞: {fast_elapsed:?}",
        );

        let (slow_elapsed, slow_response) = slow_client.join().expect("join slow client");
        assert_eq!(response_status(&slow_response), 200);
        assert!(
            slow_elapsed >= Duration::from_millis(1400),
            "慢请求应持续约 1.5s: {slow_elapsed:?}",
        );
        server.join().expect("join host");
    }

    struct RecordingHandler {
        calls: Arc<AtomicUsize>,
    }

    impl CapabilityRequestHandler for RecordingHandler {
        fn handle_request(
            &self,
            _method: &str,
            _path: &str,
            _body: &[u8],
            _context: CapabilityRequestContext,
        ) -> Option<CapabilityHttpResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Some(CapabilityHttpResponse::json(
                200,
                serde_json::json!({ "ok": true }),
            ))
        }
    }

    #[test]
    fn invalid_timeout_header_returns_400_before_handler() {
        let calls = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(RecordingHandler {
            calls: Arc::clone(&calls),
        });
        let (address, server) = start_host(handler, 3);

        for raw in ["0", "-5", "abc"] {
            let request = raw_post(
                "/capability/invoke",
                "{}",
                &format!("X-FW-Timeout-Ms: {raw}\r\n"),
            );
            let (_, response) = send_http(address, &request);
            assert_eq!(
                response_status(&response),
                400,
                "raw={raw}, response={response}",
            );
            let body = response_json_body(&response);
            assert!(
                body["error"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("X-FW-Timeout-Ms"),
                "错误文案应指明非法请求头: {response}",
            );
        }

        assert_eq!(calls.load(Ordering::SeqCst), 0, "非法预算不应进入业务处理");
        server.join().expect("join host");
    }

    /// 取消事件探针：处理器置位并唤醒，测试侧限时等待，避免轮询。
    #[derive(Default)]
    struct CancelSignal {
        cancelled: Mutex<bool>,
        changed: Condvar,
    }

    impl CancelSignal {
        fn notify(&self) {
            *self.cancelled.lock().expect("lock cancel signal") = true;
            self.changed.notify_all();
        }

        fn wait(&self, timeout: Duration) -> bool {
            let cancelled = self.cancelled.lock().expect("lock cancel signal");
            let (cancelled, _) = self
                .changed
                .wait_timeout_while(cancelled, timeout, |cancelled| !*cancelled)
                .expect("wait cancel signal");
            *cancelled
        }
    }

    struct DownstreamHandler {
        endpoint: AppControlEndpoint,
        default_read_timeout: Option<Duration>,
        cancelled: Arc<CancelSignal>,
    }

    impl CapabilityRequestHandler for DownstreamHandler {
        fn handle_request(
            &self,
            _method: &str,
            _path: &str,
            body: &[u8],
            context: CapabilityRequestContext,
        ) -> Option<CapabilityHttpResponse> {
            let execution = AppCapabilityExecutionOptions {
                timeout_budget: context.timeout_budget,
                cancel_watcher: context.cancel_watcher,
            };
            let options =
                match build_control_request_options(execution, self.default_read_timeout) {
                    Ok(options) => options,
                    Err(error) => return capability_error_response(error),
                };
            let body_value = serde_json::from_slice(body).unwrap_or(Value::Null);
            match send_control_json_with_options(self.endpoint.clone(), body_value, options) {
                Ok(value) => Some(CapabilityHttpResponse::json(200, value)),
                Err(error) => {
                    if matches!(&error, ControlChannelError::Cancelled) {
                        self.cancelled.notify();
                    }
                    capability_error_response(AppCapabilityError::from(error))
                }
            }
        }
    }

    fn downstream_handler(address: SocketAddr, cancelled: Arc<CancelSignal>) -> DownstreamHandler {
        DownstreamHandler {
            endpoint: AppControlEndpoint {
                url: format!("http://{address}"),
                token: "downstream-token".to_string(),
            },
            default_read_timeout: None,
            cancelled,
        }
    }

    #[test]
    fn forwards_timeout_budget_from_upstream_http_request() {
        let (header_tx, header_rx) = mpsc::channel();
        let (downstream_address, downstream) = spawn_downstream(move |request, mut stream| {
            header_tx
                .send(request.header("x-fw-timeout-ms").map(str::to_string))
                .expect("send captured header");
            write_downstream_success(&mut stream, "ok");
        });

        let handler = downstream_handler(downstream_address, Arc::new(CancelSignal::default()));
        let (address, server) = start_host(Arc::new(handler), 1);
        let (_, response) = send_http(
            address,
            &raw_post(
                "/capability/invoke",
                "{}",
                "X-FW-Timeout-Ms: 2000\r\n",
            ),
        );

        assert_eq!(response_status(&response), 200, "response={response}");
        let forwarded = header_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("下游应收到控制请求")
            .expect("下游应收到 X-FW-Timeout-Ms")
            .parse::<u64>()
            .expect("X-FW-Timeout-Ms 应为整数");
        assert!(
            forwarded > 0 && forwarded <= 2000,
            "透传预算应在 (0, 2000] 内: {forwarded}",
        );
        server.join().expect("join host");
        downstream.join().expect("join downstream");
    }

    #[test]
    fn downstream_read_timeout_returns_504_and_closes_downstream() {
        let (close_tx, close_rx) = mpsc::channel();
        let (downstream_address, downstream) = spawn_downstream(move |_request, stream| {
            let waited = observe_downstream_close(stream, Duration::from_secs(3));
            close_tx.send(waited).expect("send close observation");
        });

        let handler = downstream_handler(downstream_address, Arc::new(CancelSignal::default()));
        let (address, server) = start_host(Arc::new(handler), 1);
        let (elapsed, response) = send_http(
            address,
            &raw_post(
                "/capability/invoke",
                "{}",
                "X-FW-Timeout-Ms: 250\r\n",
            ),
        );

        assert_eq!(response_status(&response), 504, "response={response}");
        let body = response_json_body(&response);
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains("超时"), "超时文案不清晰: {error}");
        assert!(!error.contains("os error"), "不应暴露裸系统错误: {error}");
        assert!(
            elapsed >= Duration::from_millis(240) && elapsed <= Duration::from_millis(600),
            "宿主应在预算附近返回 504: {elapsed:?}",
        );

        let downstream_close = close_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("下游应观测到连接被关闭");
        assert!(
            downstream_close <= Duration::from_millis(500),
            "下游应在 500ms 内被关闭: {downstream_close:?}",
        );
        server.join().expect("join host");
        downstream.join().expect("join downstream");
    }

    #[test]
    fn downstream_504_is_forwarded_with_detail() {
        let (downstream_address, downstream) = spawn_downstream(move |_request, mut stream| {
            write_downstream_response(
                &mut stream,
                "504 Gateway Timeout",
                r#"{"ok":false,"error":"后台能力响应超时"}"#,
            );
        });

        let handler = downstream_handler(downstream_address, Arc::new(CancelSignal::default()));
        let (address, server) = start_host(Arc::new(handler), 1);
        let (_, response) =
            send_http(address, &raw_post("/capability/invoke", "{}", ""));

        assert_eq!(response_status(&response), 504, "response={response}");
        let body = response_json_body(&response);
        let error = body["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("后台能力响应超时"),
            "下游 504 错误详情被丢弃: {error}",
        );
        server.join().expect("join host");
        downstream.join().expect("join downstream");
    }

    #[test]
    fn upstream_disconnect_cancels_downstream_call() {
        let (close_tx, close_rx) = mpsc::channel();
        let (downstream_address, downstream) = spawn_downstream(move |_request, stream| {
            let waited = observe_downstream_close(stream, Duration::from_secs(3));
            close_tx.send(waited).expect("send close observation");
        });

        let cancelled = Arc::new(CancelSignal::default());
        let handler = downstream_handler(downstream_address, Arc::clone(&cancelled));
        let (address, server) = start_host(Arc::new(handler), 1);

        let mut client = TcpStream::connect(address).expect("connect host");
        client
            .write_all(raw_post("/capability/invoke", "{}", "").as_bytes())
            .expect("write request");
        let started = Instant::now();
        wait_for(Duration::from_millis(150));
        drop(client);

        let downstream_close = close_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("取消信号应穿透到下游");
        assert!(
            downstream_close <= Duration::from_millis(800),
            "下游应在 800ms 内被关闭: {downstream_close:?}",
        );
        assert!(
            started.elapsed() <= Duration::from_millis(800),
            "取消应在 800ms 内生效: {:?}",
            started.elapsed(),
        );

        assert!(
            cancelled.wait(Duration::from_secs(1)),
            "处理器应观察到 Cancelled",
        );

        server.join().expect("join host");
        downstream.join().expect("join downstream");
    }
}
