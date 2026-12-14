use serde::Serialize;

const MAX_PROTOCOL_ID_LEN: usize = 128;
const MAX_SEMVER_LEN: usize = 128;
const MAX_APP_ERROR_CODE_LEN: usize = 64;

pub(crate) mod error_codes {
    pub(crate) const INVALID_REQUEST: &str = "FW_HOST_INVALID_REQUEST";
    pub(crate) const INVALID_SESSION: &str = "FW_HOST_INVALID_SESSION";
    pub(crate) const APP_NOT_REGISTERED: &str = "FW_HOST_APP_NOT_REGISTERED";
    pub(crate) const SERVICE_NOT_DECLARED: &str = "FW_HOST_SERVICE_NOT_DECLARED";
    pub(crate) const VERSION_NOT_DECLARED: &str = "FW_HOST_VERSION_NOT_DECLARED";
    pub(crate) const DECLARATION_UNREADABLE: &str = "FW_HOST_DECLARATION_UNREADABLE";
    pub(crate) const INVALID_DECLARATION: &str = "FW_HOST_INVALID_DECLARATION";
    pub(crate) const UNSUPPORTED_SCHEMA: &str = "FW_HOST_UNSUPPORTED_SCHEMA";
    pub(crate) const DUPLICATE_SERVICE: &str = "FW_HOST_DUPLICATE_SERVICE";
    pub(crate) const APP_NOT_RUNNING: &str = "FW_HOST_APP_NOT_RUNNING";
    pub(crate) const APP_STARTING: &str = "FW_HOST_APP_STARTING";
    pub(crate) const SERVICE_NOT_READY: &str = "FW_HOST_SERVICE_NOT_READY";
    pub(crate) const CONNECTION_TIMEOUT: &str = "FW_HOST_CONNECTION_TIMEOUT";
    pub(crate) const INVALID_RESPONSE: &str = "FW_HOST_INVALID_RESPONSE";
    pub(crate) const INTERNAL_ERROR: &str = "FW_HOST_INTERNAL_ERROR";

    pub(crate) const APP_PREFIX: &str = "FW_APP_";
    pub(crate) const APP_SERVICE_NOT_READY: &str = "FW_APP_SERVICE_NOT_READY";
    pub(crate) const APP_SERVICE_UNAVAILABLE: &str = "FW_APP_SERVICE_UNAVAILABLE";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlatformError {
    pub(crate) code: String,
    pub(crate) message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlatformHttpError {
    pub(crate) status: u16,
    pub(crate) error: PlatformError,
}

impl PlatformHttpError {
    pub(crate) fn new(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            error: PlatformError {
                code: code.into(),
                message: message.into(),
            },
        }
    }

    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "error": self.error })
    }
}

/// 协议 ID 语法：`业务领域.服务职能`，两段均由小写英文单词以单个短横线拼接。
pub(crate) fn is_valid_protocol_id(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_PROTOCOL_ID_LEN {
        return false;
    }
    let Some((domain, function)) = raw.split_once('.') else {
        return false;
    };
    if function.contains('.') {
        return false;
    }
    is_valid_kebab_words(domain) && is_valid_kebab_words(function)
}

fn is_valid_kebab_words(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .split('-')
            .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
}

/// 严格 SemVer 2.0.0 语法校验（不允许前导/尾随空白、前缀 `v` 或数值前导零）。
pub(crate) fn is_valid_semver(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_SEMVER_LEN {
        return false;
    }
    let (without_build, build) = match raw.split_once('+') {
        Some((left, right)) => (left, Some(right)),
        None => (raw, None),
    };
    let (core, prerelease) = match without_build.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (without_build, None),
    };
    if !is_valid_semver_core(core) {
        return false;
    }
    if let Some(pre) = prerelease {
        if !is_valid_prerelease(pre) {
            return false;
        }
    }
    if let Some(meta) = build {
        if !is_valid_build_metadata(meta) {
            return false;
        }
    }
    true
}

fn is_valid_semver_core(core: &str) -> bool {
    let mut parts = core.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    is_valid_numeric_identifier(major)
        && is_valid_numeric_identifier(minor)
        && is_valid_numeric_identifier(patch)
}

fn is_valid_numeric_identifier(ident: &str) -> bool {
    if ident.is_empty() || !ident.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    ident.len() == 1 || !ident.starts_with('0')
}

fn is_valid_prerelease(pre: &str) -> bool {
    !pre.is_empty()
        && pre.split('.').all(|ident| {
            if ident.is_empty()
                || !ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return false;
            }
            if ident.bytes().all(|b| b.is_ascii_digit()) {
                return is_valid_numeric_identifier(ident);
            }
            true
        })
}

fn is_valid_build_metadata(meta: &str) -> bool {
    !meta.is_empty()
        && meta.split('.').all(|ident| {
            !ident.is_empty()
                && ident
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// 提供方显式错误码必须以 `FW_APP_` 开头且仅含大写字母、数字与下划线。
pub(crate) fn is_valid_app_error_code(raw: &str) -> bool {
    if raw.len() > MAX_APP_ERROR_CODE_LEN {
        return false;
    }
    let Some(suffix) = raw.strip_prefix(error_codes::APP_PREFIX) else {
        return false;
    };
    !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// 提供方显式报告的 `FW_APP_` 错误映射到 HTTP 状态码。
pub(crate) fn http_status_for_app_error(code: &str) -> u16 {
    match code {
        error_codes::APP_SERVICE_NOT_READY | error_codes::APP_SERVICE_UNAVAILABLE => 503,
        _ => 502,
    }
}
