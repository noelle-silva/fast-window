//! FastWindow CLI (`fwin`) 语义化退出码表。
//!
//! 严格区分成功、业务执行失败、参数/校验错、本地配置错、传输不可达、鉴权拒绝与资源不存在/冲突，
//! 方便脚本与 AI 代理按退出码直接分支决策。

pub const OK: i32 = 0;
pub const EXECUTION_ERROR: i32 = 1;
pub const USAGE_ERROR: i32 = 2;
pub const CONFIG_ERROR: i32 = 3;
pub const TRANSPORT_ERROR: i32 = 4;
pub const AUTH_ERROR: i32 = 5;
pub const NOT_FOUND_OR_CONFLICT: i32 = 6;

pub fn from_http_error(status: u16, code: &str) -> i32 {
    match status {
        401 | 403 => return AUTH_ERROR,
        404 | 409 => return NOT_FOUND_OR_CONFLICT,
        504 => return TRANSPORT_ERROR,
        _ => {}
    }
    match code {
        "UNAUTHORIZED" | "FORBIDDEN" | "DEV_PROFILE_REQUIRED" => AUTH_ERROR,
        "TARGET_NOT_FOUND"
        | "TARGET_AMBIGUOUS"
        | "NOT_FOUND"
        | "SHORTCUT_NOT_FOUND"
        | "APP_NOT_IN_STORE"
        | "TASK_START_FAILED"
        | "TASK_CANCEL_FAILED"
        | "TASK_DISMISS_FAILED" => NOT_FOUND_OR_CONFLICT,
        "BAD_REQUEST" | "INVALID_ARGUMENT" | "INVALID_PATCH" | "INVALID_SETTINGS"
        | "INVALID_ACTION" | "INVALID_SHORTCUT" | "MISSING_TARGET" | "UNKNOWN_ACTION" => USAGE_ERROR,
        "CAPABILITY_TIMEOUT" => TRANSPORT_ERROR,
        _ => EXECUTION_ERROR,
    }
}
