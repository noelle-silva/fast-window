//! 命令行控制服务的持久化令牌生成、脱敏与鉴权。

pub(crate) const CONTROL_TOKEN_HEADER: &str = "x-fw-control-token";
pub(crate) const AUTHORIZATION_HEADER: &str = "authorization";
const MIN_TOKEN_LEN: usize = 8;
const MAX_TOKEN_LEN: usize = 256;
const TOKEN_RANDOM_BYTES: usize = 24;

pub(crate) fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
    getrandom::getrandom(&mut bytes).map_err(|error| format!("生成控制令牌失败: {error}"))?;
    let mut out = String::with_capacity(5 + TOKEN_RANDOM_BYTES * 2);
    out.push_str("fwin_");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

pub(crate) fn validate_token_input(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("控制令牌不能为空".to_string());
    }
    if trimmed.len() < MIN_TOKEN_LEN {
        return Err(format!("控制令牌长度不能少于 {MIN_TOKEN_LEN} 个字符"));
    }
    if trimmed.len() > MAX_TOKEN_LEN {
        return Err(format!("控制令牌长度不能超过 {MAX_TOKEN_LEN} 个字符"));
    }
    if trimmed.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err("控制令牌不能包含空白或控制字符".to_string());
    }
    Ok(trimmed.to_string())
}

pub(crate) fn mask_token(token: &str) -> String {
    let trimmed = token.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 10 {
        return "•".repeat(chars.len());
    }
    let prefix: String = chars.iter().take(8).collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}…{suffix}")
}

/// 常量时间比对：避免长度一致时的逐字节早退侧信道。
pub(crate) fn tokens_match(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_provided_token<'a>(
    token_header: Option<&'a str>,
    auth_header: Option<&'a str>,
) -> Option<&'a str> {
    if let Some(raw) = token_header.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(raw);
    }
    let auth = auth_header?.trim();
    let (scheme, value) = auth.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = value.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// 鉴权入口：
/// - `GET /health` 始终免鉴权（用于 `eucli-inst` 探活与 `fwin ping` 告知 `authRequired`）；
/// - 未配置令牌时放行本机回环请求；
/// - 已配置令牌时校验 `X-FW-Control-Token` 或 `Authorization: Bearer`。
pub(crate) fn authorize_request(
    method: &str,
    route: &str,
    expected_token: Option<&str>,
    token_header: Option<&str>,
    auth_header: Option<&str>,
) -> Result<(), String> {
    if method == "GET" && route == "/health" {
        return Ok(());
    }
    let Some(expected) = expected_token.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(provided) = extract_provided_token(token_header, auth_header) else {
        return Err("已启用控制令牌鉴权：请通过 X-FW-Control-Token 或 fwin config set-token 提供令牌".to_string());
    };
    if tokens_match(expected, provided) {
        return Ok(());
    }
    Err("控制令牌不匹配，请核对宿主设置与 fwin 配置".to_string())
}
