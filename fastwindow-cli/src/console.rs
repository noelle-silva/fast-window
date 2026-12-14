//! 与 Fast Window 本地控制服务通信的 HTTP 客户端。

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::config::Endpoint;

#[derive(Debug)]
pub struct HttpOutcome {
    pub status: u16,
    pub body: Value,
}

#[derive(Debug)]
pub enum CallError {
    Unreachable { url: String, detail: String },
    Timeout { url: String, detail: String },
    Malformed { url: String, detail: String },
}

impl CallError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unreachable { .. } => "UNREACHABLE",
            Self::Timeout { .. } => "TIMEOUT",
            Self::Malformed { .. } => "MALFORMED_RESPONSE",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Unreachable { url, detail } => format!("连不上 Fast Window 控制服务 {url}：{detail}"),
            Self::Timeout { url, detail } => format!("请求 Fast Window 控制服务超时 {url}：{detail}"),
            Self::Malformed { url, detail } => format!("控制服务响应无法解析 {url}：{detail}"),
        }
    }

    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }
}

pub struct Client {
    endpoint: Endpoint,
    token: Option<String>,
    timeout: Duration,
}

impl Client {
    pub fn new(endpoint: Endpoint, token: Option<String>, timeout_ms: u64) -> Self {
        Self {
            endpoint,
            token,
            timeout: Duration::from_millis(timeout_ms.max(1_000)),
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn get_json(&self, path: &str) -> Result<HttpOutcome, CallError> {
        let url = format!("{}{path}", self.endpoint.base_url());
        let mut req = ureq::get(&url).timeout(self.timeout);
        if let Some(token) = self.token.as_deref() {
            req = req.set("X-FW-Control-Token", token);
        }
        handle_response(&url, req.call())
    }

    pub fn post_json<B: Serialize>(&self, path: &str, body: &B) -> Result<HttpOutcome, CallError> {
        let url = format!("{}{path}", self.endpoint.base_url());
        let mut req = ureq::post(&url).timeout(self.timeout);
        if let Some(token) = self.token.as_deref() {
            req = req.set("X-FW-Control-Token", token);
        }
        handle_response(&url, req.send_json(body))
    }
}

fn handle_response(
    url: &str,
    result: Result<ureq::Response, ureq::Error>,
) -> Result<HttpOutcome, CallError> {
    match result {
        Ok(response) => {
            let status = response.status();
            let body = read_json(url, response)?;
            Ok(HttpOutcome { status, body })
        }
        Err(ureq::Error::Status(status, response)) => {
            let body = read_json(url, response)?;
            Ok(HttpOutcome { status, body })
        }
        Err(ureq::Error::Transport(transport)) => {
            let detail = transport.to_string();
            if matches!(
                transport.kind(),
                ureq::ErrorKind::Io if detail.to_ascii_lowercase().contains("timed out")
            ) {
                Err(CallError::Timeout {
                    url: url.to_string(),
                    detail,
                })
            } else {
                Err(CallError::Unreachable {
                    url: url.to_string(),
                    detail,
                })
            }
        }
    }
}

fn read_json(url: &str, response: ureq::Response) -> Result<Value, CallError> {
    response.into_json::<Value>().map_err(|error| CallError::Malformed {
        url: url.to_string(),
        detail: error.to_string(),
    })
}
