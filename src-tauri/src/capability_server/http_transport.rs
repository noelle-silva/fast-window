use std::net::TcpStream;

use super::{CapabilityHttpResponse, CapabilityRequestContext, CapabilityRequestHandler};
use crate::app_capabilities::CapabilityTimeoutBudget;
use crate::local_http;

const CONTROL_TOKEN_HEADER: &str = "x-fw-control-token";
const TIMEOUT_HEADER: &str = "x-fw-timeout-ms";

pub(super) fn handle_connection<H: CapabilityRequestHandler + ?Sized>(
    mut stream: TcpStream,
    expected_token: &str,
    handler: &H,
) {
    let request = match local_http::read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            write_response(&mut stream, CapabilityHttpResponse::error(400, error));
            return;
        }
    };

    if request.header(CONTROL_TOKEN_HEADER).unwrap_or_default() != expected_token {
        write_response(
            &mut stream,
            CapabilityHttpResponse::error(401, "控制令牌无效"),
        );
        return;
    }

    let timeout_budget = match parse_timeout_budget(&request) {
        Ok(budget) => budget,
        Err(error) => {
            write_response(&mut stream, CapabilityHttpResponse::error(400, error));
            return;
        }
    };

    let cancel_watcher = if is_execution_request(&request.method, &request.path) {
        match stream.try_clone() {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                write_response(
                    &mut stream,
                    CapabilityHttpResponse::error(
                        500,
                        format!("创建上游断连探测套接字失败: {error}"),
                    ),
                );
                return;
            }
        }
    } else {
        None
    };

    let response = handler.handle_request(
        &request.method,
        &request.path,
        &request.body,
        CapabilityRequestContext {
            timeout_budget,
            cancel_watcher,
        },
    );

    // 断连探测会把克隆套接字置为非阻塞；写回响应前必须恢复阻塞模式。
    let _ = stream.set_nonblocking(false);
    if let Some(response) = response {
        write_response(&mut stream, response);
    }
}

fn is_execution_request(method: &str, path: &str) -> bool {
    let route = path.split('?').next().unwrap_or_default();
    matches!(
        (method, route),
        ("POST", "/capability/invoke") | ("POST", "/capability/query-options")
    )
}

fn parse_timeout_budget(
    request: &local_http::LocalHttpRequest,
) -> Result<Option<CapabilityTimeoutBudget>, String> {
    request
        .header(TIMEOUT_HEADER)
        .map(parse_timeout_ms)
        .transpose()
        .map(|timeout_ms| timeout_ms.map(CapabilityTimeoutBudget::start))
}

fn parse_timeout_ms(raw: &str) -> Result<u64, String> {
    let value = raw.trim();
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid_timeout(raw));
    }
    let timeout_ms = value.parse::<u64>().map_err(|_| invalid_timeout(raw))?;
    if timeout_ms == 0 {
        return Err(invalid_timeout(raw));
    }
    Ok(timeout_ms)
}

fn invalid_timeout(raw: &str) -> String {
    format!("X-FW-Timeout-Ms 必须是正整数毫秒，收到: {raw}")
}

fn write_response(stream: &mut TcpStream, response: CapabilityHttpResponse) {
    local_http::write_json(stream, response.status, &response.body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_positive_timeout_values() {
        assert_eq!(parse_timeout_ms("250").unwrap(), 250);
        assert_eq!(parse_timeout_ms(" 2000 ").unwrap(), 2000);
    }

    #[test]
    fn rejects_non_positive_or_non_numeric_timeout_values() {
        for raw in ["0", "-5", "abc", "", "1.5", "+5"] {
            assert!(
                parse_timeout_ms(raw).is_err(),
                "{raw:?} 不应被接受为合法预算",
            );
        }
    }
}
