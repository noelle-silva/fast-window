use serde_json::Value;
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// 建连超时：快速发现目标进程未启动或端口不可达，与执行面超时严格分离。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// 写入请求超时：请求体只在本机回环上传输，5 秒足够且不会掩盖真实故障。
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// 控制面（窗口控制与轻量声明）的短读取超时，保持既有语义。
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 等待下游响应时的轮询粒度：每个 tick 检查取消信号与截止时间。
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(crate) struct AppControlEndpoint {
    pub(crate) url: String,
    pub(crate) token: String,
}

/// 控制通道转发选项，把“建连 / 写入 / 读取 / 取消”四个关注点显式化。
///
/// - `timeout_ms`：上游透传的执行预算（毫秒），既写入下游 `X-FW-Timeout-Ms` 头，
///   也作为本次读取等待的截止时间；
/// - `default_read_timeout`：没有透传预算时的默认读取上限；`None` 表示不设硬上限，
///   由下游业务执行端作唯一权威超时判决；
/// - `cancel_watcher`：上游连接的克隆套接字，轮询 `peek` 探测上游是否已断开。
#[derive(Default)]
pub(crate) struct ControlRequestOptions {
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) default_read_timeout: Option<Duration>,
    pub(crate) cancel_watcher: Option<TcpStream>,
}

impl ControlRequestOptions {
    /// 控制面（窗口控制 / 轻量声明）使用的短读取超时策略。
    pub(crate) fn control() -> Self {
        Self {
            default_read_timeout: Some(CONTROL_READ_TIMEOUT),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlChannelStage {
    Connect,
    Write,
    Read,
}

impl ControlChannelStage {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Connect => "建连",
            Self::Write => "写入请求",
            Self::Read => "等待目标应用响应",
        }
    }
}

/// 控制通道的结构化错误：调用方可据此区分连接失败、超时、取消与协议异常。
#[derive(Debug)]
pub(crate) enum ControlChannelError {
    Connect {
        message: String,
    },
    Timeout {
        stage: ControlChannelStage,
        waited_ms: u64,
    },
    /// 下游应用以 504 明确宣告执行超时。
    DownstreamTimeout {
        message: String,
    },
    Cancelled,
    HttpStatus {
        status_line: String,
        detail: Option<String>,
    },
    Protocol(String),
}

impl fmt::Display for ControlChannelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect { message } => write!(formatter, "连接应用控制通道失败: {message}"),
            Self::Timeout { stage, waited_ms } => write!(
                formatter,
                "应用控制通道{}超时（已等待 {} ms）",
                stage.label(),
                waited_ms
            ),
            Self::DownstreamTimeout { message } => formatter.write_str(message),
            Self::Cancelled => write!(formatter, "调用方已断开连接，能力调用被取消"),
            Self::HttpStatus {
                status_line,
                detail: Some(detail),
            } => write!(formatter, "应用控制指令失败（{status_line}）: {detail}"),
            Self::HttpStatus {
                status_line,
                detail: None,
            } => write!(formatter, "应用控制指令失败: {status_line}"),
            Self::Protocol(message) => formatter.write_str(message),
        }
    }
}

/// 控制面短超时入口：保持 `show` / `hide` / `toggle` / `close` 与声明读取的既有语义。
pub(crate) fn send_control_json(
    endpoint: AppControlEndpoint,
    body_value: Value,
) -> Result<Value, String> {
    send_control_json_with_options(endpoint, body_value, ControlRequestOptions::control())
        .map_err(|error| error.to_string())
}

/// 带选项的控制通道转发入口，供能力执行链路按上游预算定制读取策略。
pub(crate) fn send_control_json_with_options(
    endpoint: AppControlEndpoint,
    body_value: Value,
    options: ControlRequestOptions,
) -> Result<Value, ControlChannelError> {
    let started = Instant::now();
    let deadline = options
        .timeout_ms
        .map(|timeout_ms| started + Duration::from_millis(timeout_ms));
    let read_deadline = deadline.or_else(|| {
        options
            .default_read_timeout
            .map(|timeout| started + timeout)
    });

    let url = endpoint.url.trim().trim_end_matches('/');
    let Some(addr) = url.strip_prefix("http://") else {
        return Err(ControlChannelError::Protocol(
            "应用控制地址不支持".to_string(),
        ));
    };

    if let Some(watcher) = options.cancel_watcher.as_ref() {
        watcher.set_nonblocking(true).map_err(|error| {
            ControlChannelError::Protocol(format!("设置上游断连探测失败: {error}"))
        })?;
    }

    let mut stream = connect_with_timeout(addr, CONNECT_TIMEOUT)
        .map_err(|error| connect_error(error, started))?;
    stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(|error| {
            ControlChannelError::Protocol(format!("设置应用控制写入超时失败: {error}"))
        })?;
    stream
        .set_read_timeout(Some(POLL_INTERVAL))
        .map_err(|error| {
            ControlChannelError::Protocol(format!("设置应用控制读取轮询超时失败: {error}"))
        })?;

    let request = build_control_request(addr, &endpoint.token, &body_value, options.timeout_ms);
    if let Err(error) = stream.write_all(request.as_bytes()) {
        return Err(write_error(error, started));
    }

    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if upstream_disconnected(options.cancel_watcher.as_ref())? {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(ControlChannelError::Cancelled);
        }
        if read_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(ControlChannelError::Timeout {
                stage: ControlChannelStage::Read,
                waited_ms: elapsed_ms(started),
            });
        }

        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => response.extend_from_slice(&chunk[..read]),
            Err(error) if is_poll_timeout(&error) => continue,
            Err(error) => {
                return Err(ControlChannelError::Protocol(format!(
                    "读取应用控制响应失败: {error}"
                )))
            }
        }
    }

    parse_control_response(&response)
}

fn build_control_request(
    addr: &str,
    token: &str,
    body_value: &Value,
    timeout_ms: Option<u64>,
) -> String {
    let body = body_value.to_string();
    let mut request = format!(
        "POST /control HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-FW-Control-Token: {token}\r\n",
        body.len(),
    );
    if let Some(timeout_ms) = timeout_ms {
        request.push_str(&format!("X-FW-Timeout-Ms: {timeout_ms}\r\n"));
    }
    request.push_str("Connection: close\r\n\r\n");
    request.push_str(&body);
    request
}

fn connect_with_timeout(addr: &str, timeout: Duration) -> std::io::Result<TcpStream> {
    let mut last_error = None;
    let socket_addrs = addr.to_socket_addrs().map_err(|error| {
        std::io::Error::new(
            ErrorKind::InvalidInput,
            format!("解析应用控制地址失败: {error}"),
        )
    })?;
    for socket_addr in socket_addrs {
        match TcpStream::connect_timeout(&socket_addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(ErrorKind::NotFound, "目标地址无可用套接字")
    }))
}

fn connect_error(error: std::io::Error, started: Instant) -> ControlChannelError {
    if is_poll_timeout(&error) {
        return ControlChannelError::Timeout {
            stage: ControlChannelStage::Connect,
            waited_ms: elapsed_ms(started),
        };
    }
    ControlChannelError::Connect {
        message: error.to_string(),
    }
}

/// 探测上游是否已断开：非阻塞 `peek` 返回 `Ok(0)` 或其他错误即视为取消。
fn upstream_disconnected(watcher: Option<&TcpStream>) -> Result<bool, ControlChannelError> {
    let Some(watcher) = watcher else {
        return Ok(false);
    };
    let mut probe = [0u8; 1];
    match watcher.peek(&mut probe) {
        Ok(0) => Ok(true),
        Ok(_) => Ok(false),
        Err(error) if is_poll_timeout(&error) => Ok(false),
        Err(_) => Ok(true),
    }
}

fn is_poll_timeout(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn write_error(error: std::io::Error, started: Instant) -> ControlChannelError {
    if is_poll_timeout(&error) {
        return ControlChannelError::Timeout {
            stage: ControlChannelStage::Write,
            waited_ms: elapsed_ms(started),
        };
    }
    ControlChannelError::Protocol(format!("发送应用控制指令失败: {error}"))
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn parse_control_response(response: &[u8]) -> Result<Value, ControlChannelError> {
    let response = String::from_utf8_lossy(response);
    let Some((head, body)) = response.split_once("\r\n\r\n") else {
        return Err(ControlChannelError::Protocol(
            "应用控制响应缺少响应头".to_string(),
        ));
    };
    let status_line = head.lines().next().unwrap_or_default().to_string();

    match parse_status_code(&status_line) {
        Some(200) => serde_json::from_str::<Value>(body).map_err(|error| {
            ControlChannelError::Protocol(format!("应用控制响应不是有效 JSON: {error}"))
        }),
        Some(504) => {
            let message = match response_error_detail(body) {
                Some(detail) => format!("目标应用响应超时（{status_line}）: {detail}"),
                None => format!("目标应用响应超时（{status_line}）"),
            };
            Err(ControlChannelError::DownstreamTimeout { message })
        }
        _ => Err(ControlChannelError::HttpStatus {
            status_line,
            detail: response_error_detail(body),
        }),
    }
}

fn parse_status_code(status_line: &str) -> Option<u16> {
    status_line.split_whitespace().nth(1)?.parse().ok()
}

/// 提取下游错误详情：优先取 JSON 对象的非空 `error` 字段，否则回退为非空正文。
fn response_error_detail(body: &str) -> Option<String> {
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(body) {
        if let Some(error) = object.get("error").and_then(Value::as_str) {
            let error = error.trim();
            if !error.is_empty() {
                return Some(error.to_string());
            }
        }
    }
    let body = body.trim();
    if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::{SocketAddr, TcpListener};
    use std::sync::mpsc;
    use std::thread;

    fn test_endpoint(address: SocketAddr) -> AppControlEndpoint {
        AppControlEndpoint {
            url: format!("http://{address}"),
            token: "test-token".to_string(),
        }
    }

    /// 从真实连接上读到完整 HTTP 请求（头 + 按 Content-Length 对齐的正文）。
    fn read_full_request(stream: &mut TcpStream) -> String {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read request header");
            assert!(read > 0, "请求在读取完成前被关闭");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let header = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        let content_length = header
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buffer.len() < header_end + content_length {
            let read = stream.read(&mut chunk).expect("read request body");
            assert!(read > 0, "请求体不完整");
            buffer.extend_from_slice(&chunk[..read]);
        }
        String::from_utf8_lossy(&buffer).to_string()
    }

    fn write_response(stream: &mut TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body,
        );
        stream.write_all(response.as_bytes()).expect("write response");
        let _ = stream.flush();
    }

    fn write_success(stream: &mut TcpStream, text: &str) {
        write_response(stream, "200 OK", &format!(r#"{{"text":"{text}"}}"#));
    }

    /// 等待对端关闭连接，返回从开始观察到关闭经历的时长；超时则 panic。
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
                Err(error) if is_poll_timeout(&error) => {
                    assert!(
                        started.elapsed() < limit,
                        "下游连接在 {limit:?} 内未被宿主关闭",
                    );
                }
                Err(_) => return started.elapsed(),
            }
        }
    }

    fn endpoint_request_header(request: &str, name: &str) -> Option<String> {
        request.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    }

    /// 可中断的定时等待：用通道超时代替阻塞睡眠。
    fn wait_for(duration: Duration) {
        let (_sender, receiver) = mpsc::channel::<()>();
        let _ = receiver.recv_timeout(duration);
    }

    #[test]
    fn slow_downstream_response_is_not_capped_at_five_seconds() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let request = read_full_request(&mut stream);
            assert!(request.starts_with("POST /control"), "unexpected request: {request}");
            wait_for(Duration::from_secs(6));
            write_success(&mut stream, "ok");
        });

        let value = send_control_json_with_options(
            test_endpoint(address),
            json!({ "action": "invoke" }),
            ControlRequestOptions::default(),
        )
        .expect("慢响应不应触发短超时");

        assert_eq!(value["text"], "ok");
        server.join().expect("join mock downstream");
    }

    #[test]
    fn control_channel_keeps_short_read_timeout() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let _ = read_full_request(&mut stream);
            let waited = observe_downstream_close(stream, Duration::from_secs(8));
            assert!(
                waited >= Duration::from_secs(4),
                "控制面读取超时不应早于 5 秒: {waited:?}",
            );
        });

        let started = Instant::now();
        let error = send_control_json(test_endpoint(address), json!({ "action": "show" }))
            .expect_err("下游不回包时控制面应短超时");
        let elapsed = started.elapsed();

        assert!(error.contains("超时"), "unexpected error: {error}");
        assert!(
            elapsed >= Duration::from_secs(4) && elapsed <= Duration::from_secs(7),
            "控制面读取超时应在 5 秒附近: {elapsed:?}",
        );
        server.join().expect("join mock downstream");
    }

    #[test]
    fn forwards_timeout_budget_header_to_downstream() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let (header_tx, header_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let request = read_full_request(&mut stream);
            header_tx.send(request).expect("send captured request");
            write_success(&mut stream, "ok");
        });

        let value = send_control_json_with_options(
            test_endpoint(address),
            json!({ "action": "invoke" }),
            ControlRequestOptions {
                timeout_ms: Some(2000),
                ..ControlRequestOptions::default()
            },
        )
        .expect("下游应立即返回");
        assert_eq!(value["text"], "ok");

        let request = header_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("mock downstream 应收到请求");
        let forwarded = endpoint_request_header(&request, "X-FW-Timeout-Ms")
            .expect("转发请求应携带 X-FW-Timeout-Ms")
            .parse::<u64>()
            .expect("X-FW-Timeout-Ms 应为整数");
        assert!(
            forwarded > 0 && forwarded <= 2000,
            "透传预算应在 (0, 2000] 内: {forwarded}",
        );
        server.join().expect("join mock downstream");
    }

    #[test]
    fn read_budget_timeout_closes_downstream() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let (close_tx, close_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let _ = read_full_request(&mut stream);
            let waited = observe_downstream_close(stream, Duration::from_secs(3));
            close_tx.send(waited).expect("send close observation");
        });

        let started = Instant::now();
        let error = send_control_json_with_options(
            test_endpoint(address),
            json!({ "action": "invoke" }),
            ControlRequestOptions {
                timeout_ms: Some(250),
                ..ControlRequestOptions::default()
            },
        )
        .expect_err("250ms 预算内下游不回包应超时");
        let elapsed = started.elapsed();

        match error {
            ControlChannelError::Timeout { stage, waited_ms } => {
                assert_eq!(stage, ControlChannelStage::Read);
                assert!((250..=600).contains(&waited_ms), "waited_ms={waited_ms}");
            }
            other => panic!("预期读取超时，实际: {other}"),
        }
        assert!(
            elapsed >= Duration::from_millis(240) && elapsed <= Duration::from_millis(600),
            "宿主应在预算附近返回超时: {elapsed:?}",
        );

        let downstream_close = close_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("mock downstream 应观测到连接被关闭");
        assert!(
            downstream_close <= Duration::from_millis(500),
            "下游应在 500ms 内被关闭: {downstream_close:?}",
        );
        server.join().expect("join mock downstream");
    }

    #[test]
    fn upstream_disconnect_cancels_downstream_wait() {
        let downstream = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let downstream_address = downstream.local_addr().expect("mock address");

        let upstream = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock upstream");
        let upstream_address = upstream.local_addr().expect("upstream address");
        let upstream_client = thread::spawn(move || {
            let client = TcpStream::connect(upstream_address).expect("connect host");
            wait_for(Duration::from_millis(150));
            drop(client);
        });
        let (upstream_peer, _) = upstream.accept().expect("accept upstream client");

        let (close_tx, close_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = downstream.accept().expect("accept host");
            let _ = read_full_request(&mut stream);
            let waited = observe_downstream_close(stream, Duration::from_secs(3));
            close_tx.send(waited).expect("send close observation");
        });

        let watcher = upstream_peer.try_clone().expect("clone upstream socket");
        let started = Instant::now();
        let error = send_control_json_with_options(
            test_endpoint(downstream_address),
            json!({ "action": "invoke" }),
            ControlRequestOptions {
                cancel_watcher: Some(watcher),
                ..ControlRequestOptions::default()
            },
        )
        .expect_err("上游断开后应取消等待");

        assert!(matches!(error, ControlChannelError::Cancelled), "unexpected: {error}");
        assert!(
            started.elapsed() <= Duration::from_millis(800),
            "取消应在 800ms 内生效: {:?}",
            started.elapsed(),
        );

        let downstream_close = close_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("mock downstream 应观测到连接被关闭");
        assert!(
            downstream_close <= Duration::from_millis(800),
            "取消信号应穿透到下游: {downstream_close:?}",
        );

        upstream_client.join().expect("join upstream client");
        server.join().expect("join mock downstream");
        assert_eq!(upstream_peer.peek(&mut [0u8; 1]).unwrap_or(0), 0);
    }

    #[test]
    fn preserves_downstream_business_error_detail() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let _ = read_full_request(&mut stream);
            write_response(
                &mut stream,
                "400 Bad Request",
                r#"{"ok":false,"error":"AI 请求超时（600 秒）"}"#,
            );
        });

        let error = send_control_json_with_options(
            test_endpoint(address),
            json!({ "action": "invokeCapability" }),
            ControlRequestOptions::default(),
        )
        .expect_err("下游 400 应向上报告");

        assert!(matches!(
            &error,
            ControlChannelError::HttpStatus { detail: Some(_), .. }
        ));
        let message = error.to_string();
        assert!(
            message.contains("AI 请求超时（600 秒）"),
            "下游业务错误详情被丢弃: {message}",
        );
        assert!(
            message.contains("HTTP/1.1 400 Bad Request"),
            "状态行丢失: {message}",
        );
        server.join().expect("join mock downstream");
    }

    #[test]
    fn extracts_fallback_error_detail_from_body() {
        assert_eq!(
            response_error_detail(" 纯文本错误 "),
            Some("纯文本错误".to_string()),
        );
        assert_eq!(
            response_error_detail(r#"{"ok":false}"#),
            Some(r#"{"ok":false}"#.to_string()),
        );
        assert_eq!(response_error_detail("   "), None);
    }

    #[test]
    fn unreachable_endpoint_fails_fast_at_connect_stage() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe port");
        let address = listener.local_addr().expect("probe address");
        drop(listener);

        let started = Instant::now();
        let error = send_control_json_with_options(
            test_endpoint(address),
            json!({ "action": "invoke" }),
            ControlRequestOptions::default(),
        )
        .expect_err("未监听端口应快速失败");

        // Windows 对刚释放的回环端口可能返回 SYN 超时而非立即拒绝，
        // 两者都属于“建连阶段”的快速失败语义。
        match error {
            ControlChannelError::Connect { .. } => {}
            ControlChannelError::Timeout {
                stage: ControlChannelStage::Connect,
                ..
            } => {}
            other => panic!("预期建连阶段错误，实际: {other}"),
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "建连失败应快速返回: {:?}",
            started.elapsed(),
        );
    }
}
