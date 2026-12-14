use serde_json::{json, Value};
use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::service_platform::connect::{ProviderControlFailure, ProviderControlReply};

/// 建连超时：快速发现目标进程未启动或端口不可达。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// 写入请求超时：请求体只在本机回环上传输。
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// 控制面（窗口控制与宿主快捷命令声明）的短读取超时。
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// 等待下游响应时的轮询粒度：每个 tick 检查截止时间与进程存活。
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// HTTP 响应头（及 chunked trailer）大小上限。
const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;
/// HTTP 响应体大小上限。
const MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024 * 1024;
/// 单个 chunk 大小行长度上限。
const MAX_CHUNK_LINE_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct AppControlEndpoint {
    pub(crate) url: String,
    pub(crate) token: String,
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

#[derive(Debug)]
pub(crate) enum ControlChannelError {
    Connect {
        message: String,
    },
    Timeout {
        stage: ControlChannelStage,
        waited_ms: u64,
    },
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

/// 控制面短超时入口：服务窗口控制（show / hide / toggle / close）与宿主快捷命令读取。
pub(crate) fn send_control_json(
    endpoint: AppControlEndpoint,
    body_value: Value,
) -> Result<Value, String> {
    let started = Instant::now();
    let deadline = started + CONTROL_READ_TIMEOUT;
    let addr = extract_http_addr(&endpoint.url)
        .map_err(|msg| ControlChannelError::Protocol(msg).to_string())?;

    let mut stream = connect_with_timeout(addr, CONNECT_TIMEOUT)
        .map_err(|error| connect_error(error, started).to_string())?;
    configure_timeouts(&stream, WRITE_TIMEOUT, POLL_INTERVAL).map_err(|e| e.to_string())?;

    let request = build_control_request(addr, &endpoint.token, &body_value);
    if let Err(error) = stream.write_all(request.as_bytes()) {
        return Err(write_error(error, started).to_string());
    }

    let response = read_http_response_until(&mut stream, deadline, || true)
        .map_err(|error| match error {
            ReadOutcome::Timeout => ControlChannelError::Timeout {
                stage: ControlChannelStage::Read,
                waited_ms: elapsed_ms(started),
            }
            .to_string(),
            ReadOutcome::InstanceChanged => "目标应用进程已切换".to_string(),
            ReadOutcome::InvalidProtocol(reason) => {
                ControlChannelError::Protocol(format!("应用控制 HTTP 响应不合法: {reason}"))
                    .to_string()
            }
            ReadOutcome::Io(io_err) => {
                ControlChannelError::Protocol(format!("读取应用控制响应失败: {io_err}")).to_string()
            }
        })?;

    parse_control_response(&response).map_err(|error| error.to_string())
}

/// 向提供方控制通道发送单次 `getServiceConnection` 请求：
/// 严格执行总时长上限（默认 3 秒），零重试，进程退出或切换时立即中止并丢弃响应。
pub(crate) fn request_service_connection<F>(
    endpoint: &AppControlEndpoint,
    protocol: &str,
    version: &str,
    timeout: Duration,
    is_instance_still_current: F,
) -> Result<ProviderControlReply, ProviderControlFailure>
where
    F: Fn() -> bool,
{
    if !is_instance_still_current() {
        return Err(ProviderControlFailure::InstanceChanged);
    }

    let started = Instant::now();
    let deadline = started + timeout;
    let addr = extract_http_addr(&endpoint.url)
        .map_err(|_| ProviderControlFailure::InvalidProtocol)?;

    let connect_budget = remaining_duration(deadline).min(CONNECT_TIMEOUT);
    if connect_budget.is_zero() {
        return Err(ProviderControlFailure::Timeout);
    }
    let mut stream = connect_with_timeout(addr, connect_budget).map_err(|error| {
        if !is_instance_still_current() {
            ProviderControlFailure::InstanceChanged
        } else if is_poll_timeout(&error) || Instant::now() >= deadline {
            ProviderControlFailure::Timeout
        } else {
            ProviderControlFailure::ConnectFailed
        }
    })?;

    if !is_instance_still_current() {
        let _ = stream.shutdown(Shutdown::Both);
        return Err(ProviderControlFailure::InstanceChanged);
    }

    let write_budget = remaining_duration(deadline);
    if write_budget.is_zero() {
        let _ = stream.shutdown(Shutdown::Both);
        return Err(ProviderControlFailure::Timeout);
    }
    configure_timeouts(&stream, write_budget, POLL_INTERVAL)
        .map_err(|_| ProviderControlFailure::InvalidProtocol)?;

    let body = json!({
        "action": "getServiceConnection",
        "protocol": protocol,
        "version": version,
    });
    let request = build_control_request(addr, &endpoint.token, &body);
    if let Err(error) = stream.write_all(request.as_bytes()) {
        let _ = stream.shutdown(Shutdown::Both);
        if !is_instance_still_current() {
            return Err(ProviderControlFailure::InstanceChanged);
        }
        if is_poll_timeout(&error) || Instant::now() >= deadline {
            return Err(ProviderControlFailure::Timeout);
        }
        return Err(ProviderControlFailure::InvalidProtocol);
    }

    let response = read_http_response_until(&mut stream, deadline, &is_instance_still_current)
        .map_err(|outcome| match outcome {
            ReadOutcome::Timeout => ProviderControlFailure::Timeout,
            ReadOutcome::InstanceChanged => ProviderControlFailure::InstanceChanged,
            ReadOutcome::InvalidProtocol(_) | ReadOutcome::Io(_) => {
                ProviderControlFailure::InvalidProtocol
            }
        })?;

    if !is_instance_still_current() {
        return Err(ProviderControlFailure::InstanceChanged);
    }

    Ok(ProviderControlReply {
        status: response.status_code,
        body: response.body,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedHttpResponse {
    status_line: String,
    status_code: u16,
    body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyFraming {
    Empty,
    ContentLength(usize),
    Chunked,
    CloseDelimited,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HttpParseProgress {
    NeedMore { framing: Option<BodyFraming> },
    Complete(ParsedHttpResponse),
    Invalid(&'static str),
}

enum ChunkParseProgress {
    NeedMore,
    Complete(Vec<u8>),
    Invalid(&'static str),
}

enum ReadOutcome {
    Timeout,
    InstanceChanged,
    InvalidProtocol(&'static str),
    Io(std::io::Error),
}

fn read_http_response_until<F>(
    stream: &mut TcpStream,
    deadline: Instant,
    is_instance_still_current: F,
) -> Result<ParsedHttpResponse, ReadOutcome>
where
    F: Fn() -> bool,
{
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if !is_instance_still_current() {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(ReadOutcome::InstanceChanged);
        }
        if Instant::now() >= deadline {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(ReadOutcome::Timeout);
        }

        match stream.read(&mut chunk) {
            Ok(0) => {
                let _ = stream.shutdown(Shutdown::Both);
                return finalize_response_on_eof(&response).map_err(ReadOutcome::InvalidProtocol);
            }
            Ok(read) => {
                response.extend_from_slice(&chunk[..read]);
                match try_parse_http_response(&response) {
                    HttpParseProgress::Complete(parsed) => {
                        let _ = stream.shutdown(Shutdown::Both);
                        return Ok(parsed);
                    }
                    HttpParseProgress::Invalid(reason) => {
                        let _ = stream.shutdown(Shutdown::Both);
                        return Err(ReadOutcome::InvalidProtocol(reason));
                    }
                    HttpParseProgress::NeedMore { .. } => {}
                }
            }
            Err(error) if is_poll_timeout(&error) => continue,
            Err(error) => return Err(ReadOutcome::Io(error)),
        }
    }
}

fn configure_timeouts(
    stream: &TcpStream,
    write_timeout: Duration,
    read_poll: Duration,
) -> Result<(), ControlChannelError> {
    stream
        .set_write_timeout(Some(write_timeout))
        .map_err(|error| {
            ControlChannelError::Protocol(format!("设置应用控制写入超时失败: {error}"))
        })?;
    stream
        .set_read_timeout(Some(read_poll))
        .map_err(|error| {
            ControlChannelError::Protocol(format!("设置应用控制读取轮询超时失败: {error}"))
        })?;
    Ok(())
}

fn extract_http_addr(raw_url: &str) -> Result<&str, String> {
    raw_url
        .trim()
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or_else(|| "应用控制地址不支持".to_string())
}

fn remaining_duration(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn build_control_request(addr: &str, token: &str, body_value: &Value) -> String {
    let body = body_value.to_string();
    format!(
        "POST /control HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-FW-Control-Token: {token}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    )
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

fn try_parse_http_response(buf: &[u8]) -> HttpParseProgress {
    let Some(split_pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > MAX_RESPONSE_HEADER_BYTES {
            HttpParseProgress::Invalid("HTTP 响应头超过大小上限")
        } else {
            HttpParseProgress::NeedMore { framing: None }
        };
    };
    if split_pos > MAX_RESPONSE_HEADER_BYTES {
        return HttpParseProgress::Invalid("HTTP 响应头超过大小上限");
    }

    let (status_line, status_code, framing) = match parse_response_head(&buf[..split_pos]) {
        Ok(parsed) => parsed,
        Err(reason) => return HttpParseProgress::Invalid(reason),
    };
    let body_bytes = &buf[split_pos + 4..];

    match framing {
        BodyFraming::Empty => HttpParseProgress::Complete(ParsedHttpResponse {
            status_line,
            status_code,
            body: Vec::new(),
        }),
        BodyFraming::ContentLength(expected) => {
            if body_bytes.len() < expected {
                HttpParseProgress::NeedMore {
                    framing: Some(framing),
                }
            } else {
                HttpParseProgress::Complete(ParsedHttpResponse {
                    status_line,
                    status_code,
                    body: body_bytes[..expected].to_vec(),
                })
            }
        }
        BodyFraming::Chunked => {
            match parse_chunked_body_incremental(body_bytes, MAX_RESPONSE_BODY_BYTES) {
                ChunkParseProgress::NeedMore => HttpParseProgress::NeedMore {
                    framing: Some(framing),
                },
                ChunkParseProgress::Complete(body) => {
                    HttpParseProgress::Complete(ParsedHttpResponse {
                        status_line,
                        status_code,
                        body,
                    })
                }
                ChunkParseProgress::Invalid(reason) => HttpParseProgress::Invalid(reason),
            }
        }
        BodyFraming::CloseDelimited => {
            if body_bytes.len() > MAX_RESPONSE_BODY_BYTES {
                HttpParseProgress::Invalid("HTTP 响应体超过大小上限")
            } else {
                HttpParseProgress::NeedMore {
                    framing: Some(framing),
                }
            }
        }
    }
}

fn finalize_response_on_eof(buf: &[u8]) -> Result<ParsedHttpResponse, &'static str> {
    match try_parse_http_response(buf) {
        HttpParseProgress::Complete(parsed) => Ok(parsed),
        HttpParseProgress::Invalid(reason) => Err(reason),
        HttpParseProgress::NeedMore {
            framing: Some(BodyFraming::CloseDelimited),
        } => {
            let split_pos = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or("缺少 HTTP 响应头")?;
            let (status_line, status_code, _) = parse_response_head(&buf[..split_pos])?;
            Ok(ParsedHttpResponse {
                status_line,
                status_code,
                body: buf[split_pos + 4..].to_vec(),
            })
        }
        HttpParseProgress::NeedMore { .. } => Err("对端在 HTTP 响应完整结束前关闭了连接"),
    }
}

fn parse_response_head(head_bytes: &[u8]) -> Result<(String, u16, BodyFraming), &'static str> {
    let head = std::str::from_utf8(head_bytes).map_err(|_| "HTTP 响应头不是合法 UTF-8")?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    if !status_line.starts_with("HTTP/") {
        return Err("缺少合法 HTTP 状态行");
    }
    let status_code = parse_status_code(status_line)
        .filter(|code| (100..=599).contains(code))
        .ok_or("HTTP 状态码不合法")?;

    let framing = parse_header_framing(status_code, lines)?;
    Ok((status_line.to_string(), status_code, framing))
}

fn parse_header_framing<'a, I>(status_code: u16, lines: I) -> Result<BodyFraming, &'static str>
where
    I: Iterator<Item = &'a str>,
{
    let mut transfer_codings: Vec<String> = Vec::new();
    let mut content_length: Option<usize> = None;

    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err("HTTP 响应头格式不合法");
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            return Err("HTTP 响应头名称为空");
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            let before = transfer_codings.len();
            for token in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                transfer_codings.push(token.to_ascii_lowercase());
            }
            if transfer_codings.len() == before {
                return Err("Transfer-Encoding 响应头为空");
            }
        } else if name.eq_ignore_ascii_case("content-length") {
            let parsed = parse_content_length_header(value)?;
            if parsed > MAX_RESPONSE_BODY_BYTES {
                return Err("Content-Length 超过响应体上限");
            }
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err("存在冲突的 Content-Length 响应头");
                }
            } else {
                content_length = Some(parsed);
            }
        }
    }

    if (100..200).contains(&status_code) || status_code == 204 || status_code == 304 {
        return Ok(BodyFraming::Empty);
    }
    if !transfer_codings.is_empty() {
        return if transfer_codings.len() == 1 && transfer_codings[0] == "chunked" {
            Ok(BodyFraming::Chunked)
        } else {
            Err("不支持的 Transfer-Encoding 编码")
        };
    }
    Ok(match content_length {
        Some(len) => BodyFraming::ContentLength(len),
        None => BodyFraming::CloseDelimited,
    })
}

fn parse_content_length_header(value: &str) -> Result<usize, &'static str> {
    let mut expected: Option<usize> = None;
    for part in value.split(',') {
        let digits = part.trim();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Content-Length 格式不合法");
        }
        let parsed = digits
            .parse::<usize>()
            .map_err(|_| "Content-Length 数值溢出")?;
        if let Some(prev) = expected {
            if prev != parsed {
                return Err("存在冲突的 Content-Length 响应头");
            }
        } else {
            expected = Some(parsed);
        }
    }
    expected.ok_or("Content-Length 为空")
}

fn parse_chunked_body_incremental(
    mut remaining: &[u8],
    max_body_bytes: usize,
) -> ChunkParseProgress {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = remaining.windows(2).position(|w| w == b"\r\n") else {
            return if remaining.len() > MAX_CHUNK_LINE_BYTES {
                ChunkParseProgress::Invalid("chunk 大小行过长")
            } else {
                ChunkParseProgress::NeedMore
            };
        };
        let chunk_size = match parse_chunk_size_line(&remaining[..line_end]) {
            Ok(size) => size,
            Err(reason) => return ChunkParseProgress::Invalid(reason),
        };
        remaining = &remaining[line_end + 2..];
        if chunk_size == 0 {
            return parse_chunked_trailers(remaining, out);
        }
        if out.len().saturating_add(chunk_size) > max_body_bytes {
            return ChunkParseProgress::Invalid("chunked 响应体超过大小上限");
        }
        let Some(needed) = chunk_size.checked_add(2) else {
            return ChunkParseProgress::Invalid("chunk 大小溢出");
        };
        if remaining.len() < needed {
            return ChunkParseProgress::NeedMore;
        }
        if &remaining[chunk_size..chunk_size + 2] != b"\r\n" {
            return ChunkParseProgress::Invalid("chunk 正文结尾缺少 CRLF");
        }
        out.extend_from_slice(&remaining[..chunk_size]);
        remaining = &remaining[chunk_size + 2..];
    }
}

fn parse_chunk_size_line(line_bytes: &[u8]) -> Result<usize, &'static str> {
    let size_line = std::str::from_utf8(line_bytes).map_err(|_| "chunk 大小行不是合法 UTF-8")?;
    let hex_part = size_line.split(';').next().unwrap_or_default().trim();
    if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("chunk 大小不是合法十六进制数");
    }
    usize::from_str_radix(hex_part, 16).map_err(|_| "chunk 大小数值溢出")
}

fn parse_chunked_trailers(mut remaining: &[u8], out: Vec<u8>) -> ChunkParseProgress {
    let mut trailer_bytes = 0usize;
    loop {
        let Some(line_end) = remaining.windows(2).position(|w| w == b"\r\n") else {
            return if trailer_bytes.saturating_add(remaining.len()) > MAX_RESPONSE_HEADER_BYTES {
                ChunkParseProgress::Invalid("chunked trailer 超过大小上限")
            } else {
                ChunkParseProgress::NeedMore
            };
        };
        if line_end == 0 {
            return ChunkParseProgress::Complete(out);
        }
        trailer_bytes = trailer_bytes.saturating_add(line_end + 2);
        if trailer_bytes > MAX_RESPONSE_HEADER_BYTES {
            return ChunkParseProgress::Invalid("chunked trailer 超过大小上限");
        }
        let Ok(line) = std::str::from_utf8(&remaining[..line_end]) else {
            return ChunkParseProgress::Invalid("chunked trailer 不是合法 UTF-8");
        };
        let Some((name, _)) = line.split_once(':') else {
            return ChunkParseProgress::Invalid("chunked trailer 缺少冒号分隔符");
        };
        if name.trim().is_empty() {
            return ChunkParseProgress::Invalid("chunked trailer 名称为空");
        }
        remaining = &remaining[line_end + 2..];
    }
}

fn parse_control_response(response: &ParsedHttpResponse) -> Result<Value, ControlChannelError> {
    let body = String::from_utf8_lossy(&response.body);

    match response.status_code {
        200 => serde_json::from_str::<Value>(&body).map_err(|error| {
            ControlChannelError::Protocol(format!("应用控制响应不是有效 JSON: {error}"))
        }),
        _ => Err(ControlChannelError::HttpStatus {
            status_line: response.status_line.clone(),
            detail: response_error_detail(&body),
        }),
    }
}

fn parse_status_code(status_line: &str) -> Option<u16> {
    status_line.split_whitespace().nth(1)?.parse().ok()
}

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
    use std::thread;

    fn test_endpoint(address: SocketAddr) -> AppControlEndpoint {
        AppControlEndpoint {
            url: format!("http://{address}"),
            token: "test-token".to_string(),
        }
    }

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

    #[test]
    fn control_channel_sends_window_action_successfully() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock downstream");
        let address = listener.local_addr().expect("mock address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept host");
            let request = read_full_request(&mut stream);
            assert!(request.starts_with("POST /control"));
            assert!(request.contains("X-FW-Control-Token: test-token"));
            write_response(&mut stream, "200 OK", r#"{"ok":true}"#);
        });

        let value = send_control_json(test_endpoint(address), json!({ "action": "show" }))
            .expect("control action should succeed");
        assert_eq!(value["ok"], true);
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
    fn unreachable_endpoint_fails_fast_on_service_connection_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe port");
        let address = listener.local_addr().expect("probe address");
        drop(listener);

        let started = Instant::now();
        let error = request_service_connection(
            &test_endpoint(address),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect_err("未监听端口应快速失败");

        assert!(
            matches!(
                error,
                ProviderControlFailure::ConnectFailed | ProviderControlFailure::Timeout
            ),
            "unexpected error: {error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn decodes_chunked_transfer_encoding_on_service_connection_reply() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind chunked provider");
        let address = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            let chunk1 = r#"{"connection":{"baseUrl":"#;
            let chunk2 = r#""http://127.0.0.1:41000"}}"#;
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                chunk1.len(),
                chunk1,
                chunk2.len(),
                chunk2,
            );
            stream.write_all(raw.as_bytes()).expect("write chunked");
            let _ = stream.flush();
        });

        let reply = request_service_connection(
            &test_endpoint(address),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("chunked reply should succeed");
        assert_eq!(reply.status, 200);
        let parsed: Value = serde_json::from_slice(&reply.body).expect("decoded json");
        assert_eq!(parsed["connection"]["baseUrl"], "http://127.0.0.1:41000");
        server.join().expect("join server");
    }

    fn hold_socket_open(stream: TcpStream, duration: Duration) {
        let (_tx, rx) = std::sync::mpsc::channel::<()>();
        let _ = rx.recv_timeout(duration);
        drop(stream);
    }

    #[test]
    fn content_length_response_completes_immediately_even_when_peer_delays_close() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind keepalive provider");
        let address = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            let body = r#"{"connection":{"baseUrl":"http://127.0.0.1:42001"}}"#;
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                body.len(),
                body,
            );
            stream.write_all(raw.as_bytes()).expect("write response");
            let _ = stream.flush();
            // 发送完整正文后延迟 4 秒才关闭连接（超过 3 秒超时上限）
            hold_socket_open(stream, Duration::from_secs(4));
        });

        let started = Instant::now();
        let reply = request_service_connection(
            &test_endpoint(address),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("收到完整 Content-Length 正文后应立即完成，不能误报超时");
        let elapsed = started.elapsed();

        assert_eq!(reply.status, 200);
        let parsed: Value = serde_json::from_slice(&reply.body).expect("decoded json");
        assert_eq!(parsed["connection"]["baseUrl"], "http://127.0.0.1:42001");
        assert!(
            elapsed < Duration::from_millis(800),
            "收到完整正文后不应继续等待对端关闭: {elapsed:?}"
        );
        // 不阻塞等待对端 4 秒释放
        drop(server);
    }

    #[test]
    fn chunked_response_with_trailer_completes_immediately_even_when_peer_delays_close() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind chunked keepalive");
        let address = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            let part1 = r#"{"connection":{"baseUrl":"http://127.0.0.1:42002","#;
            let part2 = r#""mode":"chunked"}}"#;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n";
            stream.write_all(head.as_bytes()).expect("write head");
            let _ = stream.flush();
            let (_tx, rx) = std::sync::mpsc::channel::<()>();
            let _ = rx.recv_timeout(Duration::from_millis(40));
            stream
                .write_all(format!("{:x};ext=1\r\n{}\r\n", part1.len(), part1).as_bytes())
                .expect("write chunk1");
            let _ = stream.flush();
            let _ = rx.recv_timeout(Duration::from_millis(40));
            stream
                .write_all(
                    format!("{:x}\r\n{}\r\n0\r\nX-Trailer: ok\r\n\r\n", part2.len(), part2)
                        .as_bytes(),
                )
                .expect("write final chunk");
            let _ = stream.flush();
            hold_socket_open(stream, Duration::from_secs(4));
        });

        let started = Instant::now();
        let reply = request_service_connection(
            &test_endpoint(address),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("收到完整分块响应及尾段后应立即完成，不能误报超时");
        let elapsed = started.elapsed();

        assert_eq!(reply.status, 200);
        let parsed: Value = serde_json::from_slice(&reply.body).expect("decoded json");
        assert_eq!(parsed["connection"]["mode"], "chunked");
        assert!(
            elapsed < Duration::from_millis(800),
            "收到完整分块响应后不应继续等待对端关闭: {elapsed:?}"
        );
        drop(server);
    }

    #[test]
    fn truncated_content_length_and_chunked_bodies_are_rejected_as_invalid_protocol() {
        // 1. Content-Length 截断
        let l1 = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let a1 = l1.local_addr().expect("addr");
        let s1 = thread::spawn(move || {
            let (mut stream, _) = l1.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"partial\":true")
                .expect("write partial");
        });
        let r1 = request_service_connection(
            &test_endpoint(a1),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(2),
            || true,
        );
        assert!(matches!(r1, Err(ProviderControlFailure::InvalidProtocol)));
        s1.join().expect("join");

        // 2. Chunked 缺少终结块 0\r\n\r\n
        let l2 = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let a2 = l2.local_addr().expect("addr");
        let s2 = thread::spawn(move || {
            let (mut stream, _) = l2.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{}\r\n")
                .expect("write partial chunk");
        });
        let r2 = request_service_connection(
            &test_endpoint(a2),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(2),
            || true,
        );
        assert!(matches!(r2, Err(ProviderControlFailure::InvalidProtocol)));
        s2.join().expect("join");
    }

    #[test]
    fn send_control_json_completes_immediately_when_peer_delays_close() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind control keepalive");
        let address = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            let body = r#"{"ok":true}"#;
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                body.len(),
                body,
            );
            stream.write_all(raw.as_bytes()).expect("write");
            let _ = stream.flush();
            hold_socket_open(stream, Duration::from_secs(6));
        });

        let started = Instant::now();
        let value = send_control_json(test_endpoint(address), json!({ "action": "show" }))
            .expect("普通控制通道也不应因对端延迟关闭而误超时");
        assert_eq!(value["ok"], true);
        assert!(started.elapsed() < Duration::from_millis(800));
        drop(server);
    }

    #[test]
    fn zero_content_length_and_204_complete_immediately_even_when_peer_delays_close() {
        let l1 = TcpListener::bind(("127.0.0.1", 0)).expect("bind cl0");
        let a1 = l1.local_addr().expect("addr");
        let s1 = thread::spawn(move || {
            let (mut stream, _) = l1.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n")
                .expect("write cl0");
            let _ = stream.flush();
            hold_socket_open(stream, Duration::from_secs(4));
        });
        let started = Instant::now();
        let r1 = request_service_connection(
            &test_endpoint(a1),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("Content-Length: 0 应立即完成");
        assert_eq!(r1.status, 200);
        assert!(r1.body.is_empty());
        assert!(started.elapsed() < Duration::from_millis(800));
        drop(s1);

        let l2 = TcpListener::bind(("127.0.0.1", 0)).expect("bind 204");
        let a2 = l2.local_addr().expect("addr");
        let s2 = thread::spawn(move || {
            let (mut stream, _) = l2.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: keep-alive\r\n\r\n")
                .expect("write 204");
            let _ = stream.flush();
            hold_socket_open(stream, Duration::from_secs(4));
        });
        let started = Instant::now();
        let r2 = request_service_connection(
            &test_endpoint(a2),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("204 No Content 应立即完成");
        assert_eq!(r2.status, 204);
        assert!(r2.body.is_empty());
        assert!(started.elapsed() < Duration::from_millis(800));
        drop(s2);
    }

    #[test]
    fn close_delimited_response_reads_until_eof_and_conflicting_length_is_rejected() {
        // 1. 既无 Content-Length 也无 Transfer-Encoding 时，按对端关闭结束读取
        let l1 = TcpListener::bind(("127.0.0.1", 0)).expect("bind close-delimited");
        let a1 = l1.local_addr().expect("addr");
        let s1 = thread::spawn(move || {
            let (mut stream, _) = l1.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"connection\":{\"mode\":\"eof\"}}",
                )
                .expect("write eof response");
        });
        let r1 = request_service_connection(
            &test_endpoint(a1),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        )
        .expect("close-delimited 响应应在 EOF 后成功解析");
        let parsed: Value = serde_json::from_slice(&r1.body).expect("json");
        assert_eq!(parsed["connection"]["mode"], "eof");
        s1.join().expect("join");

        // 2. 冲突 Content-Length 必须立即判为协议错误，不能误等超时
        let l2 = TcpListener::bind(("127.0.0.1", 0)).expect("bind conflicting cl");
        let a2 = l2.local_addr().expect("addr");
        let s2 = thread::spawn(move || {
            let (mut stream, _) = l2.accept().expect("accept");
            let _ = read_full_request(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 99\r\n\r\n{}",
                )
                .expect("write conflicting");
            hold_socket_open(stream, Duration::from_secs(4));
        });
        let started = Instant::now();
        let r2 = request_service_connection(
            &test_endpoint(a2),
            "text-selection.actions",
            "1.0.0",
            Duration::from_secs(3),
            || true,
        );
        assert!(matches!(r2, Err(ProviderControlFailure::InvalidProtocol)));
        assert!(started.elapsed() < Duration::from_millis(800));
        drop(s2);
    }

    mod framing_property_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig {
                failure_persistence: None,
                cases: 128,
                ..ProptestConfig::default()
            })]

            #[test]
            fn content_length_incremental_parsing_completes_at_exact_boundary(
                body in prop::collection::vec(any::<u8>(), 0..256),
                extra in prop::collection::vec(any::<u8>(), 0..32),
                step in 1usize..29,
            ) {
                let mut wire = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                let complete_len = wire.len() + body.len();
                wire.extend_from_slice(&body);
                wire.extend_from_slice(&extra);

                let mut fed = Vec::new();
                let mut completed: Option<ParsedHttpResponse> = None;
                for piece in wire.chunks(step) {
                    fed.extend_from_slice(piece);
                    match try_parse_http_response(&fed) {
                        HttpParseProgress::NeedMore { .. } => {
                            prop_assert!(fed.len() < complete_len);
                        }
                        HttpParseProgress::Complete(parsed) => {
                            prop_assert!(fed.len() >= complete_len);
                            completed = Some(parsed);
                            break;
                        }
                        HttpParseProgress::Invalid(reason) => {
                            return Err(TestCaseError::fail(format!("unexpected invalid: {reason}")));
                        }
                    }
                }
                let parsed = completed.ok_or_else(|| TestCaseError::fail("must complete"))?;
                prop_assert_eq!(parsed.status_code, 200);
                prop_assert_eq!(parsed.body, body);
            }

            #[test]
            fn chunked_incremental_parsing_completes_at_exact_trailer_end(
                chunks in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..48), 0..6),
                has_trailer in any::<bool>(),
                extra in prop::collection::vec(any::<u8>(), 0..24),
                step in 1usize..23,
            ) {
                let mut wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n".to_vec();
                let mut expected = Vec::new();
                for (idx, part) in chunks.iter().enumerate() {
                    if idx % 2 == 0 {
                        wire.extend_from_slice(format!("{:x};ext=ok\r\n", part.len()).as_bytes());
                    } else {
                        wire.extend_from_slice(format!("{:X}\r\n", part.len()).as_bytes());
                    }
                    wire.extend_from_slice(part);
                    wire.extend_from_slice(b"\r\n");
                    expected.extend_from_slice(part);
                }
                wire.extend_from_slice(b"0\r\n");
                if has_trailer {
                    wire.extend_from_slice(b"X-Trailer-A: 1\r\nX-Trailer-B: two\r\n");
                }
                wire.extend_from_slice(b"\r\n");
                let complete_len = wire.len();
                wire.extend_from_slice(&extra);

                let mut fed = Vec::new();
                let mut completed: Option<ParsedHttpResponse> = None;
                for piece in wire.chunks(step) {
                    fed.extend_from_slice(piece);
                    match try_parse_http_response(&fed) {
                        HttpParseProgress::NeedMore { .. } => {
                            prop_assert!(fed.len() < complete_len);
                        }
                        HttpParseProgress::Complete(parsed) => {
                            prop_assert!(fed.len() >= complete_len);
                            completed = Some(parsed);
                            break;
                        }
                        HttpParseProgress::Invalid(reason) => {
                            return Err(TestCaseError::fail(format!("unexpected invalid: {reason}")));
                        }
                    }
                }
                let parsed = completed.ok_or_else(|| TestCaseError::fail("must complete"))?;
                prop_assert_eq!(parsed.status_code, 200);
                prop_assert_eq!(parsed.body, expected);
            }

            #[test]
            fn arbitrary_bytes_http_response_parser_never_panics(
                raw in prop::collection::vec(any::<u8>(), 0..512),
            ) {
                let _ = try_parse_http_response(&raw);
                let _ = finalize_response_on_eof(&raw);
            }
        }
    }
}
