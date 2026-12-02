//! 与 dev 控制台对话的 HTTP 客户端。
//!
//! 这一层只做两件事：把请求发出去、把响应原样取回来。
//! 它不认识动作语义，也不判断成败——`ok` 字段由渲染层解释，
//! 这样契约的含义只在一处（宿主）定义。

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::config::Endpoint;

/// 一次调用失败的原因。区分「连不上」与「服务端拒绝」，
/// 因为它们对使用者意味着完全不同的下一步动作。
#[derive(Debug)]
pub enum CallError {
    /// 连不上：宿主没启动、端口不对、或不是 dev 构建。
    Unreachable { url: String, detail: String },
    /// 服务端应答了，但内容不是预期形状。
    Malformed { url: String, detail: String },
}

impl CallError {
    pub fn message(&self) -> String {
        match self {
            Self::Unreachable { url, detail } => format!("连不上 dev 控制台 {url}：{detail}"),
            Self::Malformed { url, detail } => format!("dev 控制台响应无法解析 {url}：{detail}"),
        }
    }

    /// 连不上时给出的下一步提示：端口两侧各自配置是本工具的核心取舍。
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }
}

pub struct Client {
    endpoint: Endpoint,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// `GET` 一个 JSON 端点。
    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, CallError> {
        let url = format!("{}{path}", self.endpoint.base_url());
        let response = ureq::get(&url)
            .call()
            .map_err(|error| classify_transport_failure(&url, &error))?;
        read_json(&url, response)
    }

    /// `POST` 一个 JSON 请求体。
    ///
    /// 服务端用 4xx 表达「请求被拒绝」，这类响应同样带 JSON 正文，
    /// 因此不能当成传输失败丢掉：调用方需要据此展示 code 与 message。
    pub fn post_json<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, CallError> {
        let url = format!("{}{path}", self.endpoint.base_url());
        match ureq::post(&url).send_json(body) {
            Ok(response) => read_json(&url, response),
            Err(ureq::Error::Status(_, response)) => read_json(&url, response),
            Err(error) => Err(classify_transport_failure(&url, &error)),
        }
    }
}

fn read_json<T: DeserializeOwned>(
    url: &str,
    response: ureq::Response,
) -> Result<T, CallError> {
    response.into_json::<T>().map_err(|error| CallError::Malformed {
        url: url.to_string(),
        detail: error.to_string(),
    })
}

fn classify_transport_failure(url: &str, error: &ureq::Error) -> CallError {
    CallError::Unreachable {
        url: url.to_string(),
        detail: error.to_string(),
    }
}

/// 把任意 JSON 值降级成对象，供渲染层统一取值。
pub fn as_object(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value.as_object()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DEFAULT_HOST, DEFAULT_PORT};

    fn endpoint() -> Endpoint {
        Endpoint::new(DEFAULT_HOST.parse().unwrap(), DEFAULT_PORT).unwrap()
    }

    #[test]
    fn base_url_has_no_trailing_slash() {
        // 拼接 path 时直接相连，多一个斜杠就会变成双斜杠。
        assert!(!Client::new(endpoint()).endpoint().base_url().ends_with('/'));
    }

    #[test]
    fn unreachable_error_mentions_the_url() {
        let error = CallError::Unreachable {
            url: "http://127.0.0.1:47821/health".to_string(),
            detail: "connection refused".to_string(),
        };
        let message = error.message();
        assert!(message.contains("http://127.0.0.1:47821/health"));
        assert!(message.contains("connection refused"));
        assert!(error.is_unreachable());
    }

    #[test]
    fn malformed_error_is_not_reported_as_unreachable() {
        let error = CallError::Malformed {
            url: "http://127.0.0.1:47821/apps".to_string(),
            detail: "expected value".to_string(),
        };
        assert!(!error.is_unreachable());
    }
}
