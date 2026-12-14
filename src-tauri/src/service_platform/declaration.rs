use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use super::protocol::{error_codes, is_valid_protocol_id, is_valid_semver};
use super::{SERVICE_DECLARATION_FILE, SUPPORTED_SCHEMA_VERSION};

const FW_APP_MANIFEST_FILE: &str = "fw-app.json";
const MAX_DECLARATION_BYTES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeclaredService {
    pub(crate) protocol: String,
    pub(crate) version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeclarationDiagnostic {
    pub(crate) app_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) index: Option<usize>,
    pub(crate) code: String,
    pub(crate) message: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DeclarationLoadResult {
    pub(crate) valid: Vec<DeclaredService>,
    pub(crate) duplicate_targets: HashSet<(String, String)>,
    pub(crate) invalid_version_protocols: HashSet<String>,
    pub(crate) file_error: Option<DeclarationDiagnostic>,
    pub(crate) diagnostics: Vec<DeclarationDiagnostic>,
}

impl DeclarationLoadResult {
    fn from_file_error(app_id: &str, code: &str, message: impl Into<String>) -> Self {
        let diagnostic = DeclarationDiagnostic {
            app_id: app_id.to_string(),
            index: None,
            code: code.to_string(),
            message: message.into(),
        };
        Self {
            file_error: Some(diagnostic.clone()),
            diagnostics: vec![diagnostic],
            ..Self::default()
        }
    }
}

/// 从已注册可执行文件路径向上查找 `fw-app.json` 所在目录，定位同级 `fw-capabilities.json`。
pub(crate) fn resolve_declaration_path_from_exe(exe_path: &Path) -> Option<PathBuf> {
    let mut dir = exe_path.parent()?.to_path_buf();
    loop {
        if dir.join(FW_APP_MANIFEST_FILE).is_file() {
            return Some(dir.join(SERVICE_DECLARATION_FILE));
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// 按需从安装目录读取当前 `fw-capabilities.json`；文件不存在表示未提供服务。
pub(crate) fn load_app_service_declaration(
    app_id: &str,
    exe_path: &Path,
) -> DeclarationLoadResult {
    let Some(declaration_path) = resolve_declaration_path_from_exe(exe_path) else {
        return DeclarationLoadResult::default();
    };
    let metadata = match std::fs::metadata(&declaration_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return DeclarationLoadResult::default();
        }
        Err(error) => {
            return DeclarationLoadResult::from_file_error(
                app_id,
                error_codes::DECLARATION_UNREADABLE,
                format!("读取服务声明文件失败: {error}"),
            );
        }
    };
    if !metadata.is_file() {
        return DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::DECLARATION_UNREADABLE,
            "服务声明路径不是普通文件",
        );
    }
    if metadata.len() > MAX_DECLARATION_BYTES {
        return DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::DECLARATION_UNREADABLE,
            "服务声明文件超过大小限制",
        );
    }
    let bytes = match std::fs::read(&declaration_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return DeclarationLoadResult::default();
        }
        Err(error) => {
            return DeclarationLoadResult::from_file_error(
                app_id,
                error_codes::DECLARATION_UNREADABLE,
                format!("读取服务声明文件失败: {error}"),
            );
        }
    };
    parse_service_declaration_bytes(app_id, &bytes)
}

/// 解析 `fw-capabilities.json` 字节并按顶层 / 单项 / 同三元组重复冲突做隔离。
pub(crate) fn parse_service_declaration_bytes(
    app_id: &str,
    bytes: &[u8],
) -> DeclarationLoadResult {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::DECLARATION_UNREADABLE,
            "服务声明文件不是有效的 UTF-8 文本",
        );
    };
    let root: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return DeclarationLoadResult::from_file_error(
                app_id,
                error_codes::INVALID_DECLARATION,
                format!("服务声明 JSON 格式损坏: {error}"),
            );
        }
    };
    let Some(obj) = root.as_object() else {
        return DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::INVALID_DECLARATION,
            "服务声明顶层必须是 JSON 对象",
        );
    };
    if let Some(error) = validate_schema_version(app_id, obj.get("schemaVersion")) {
        return error;
    }
    let Some(services) = obj.get("services").and_then(Value::as_array) else {
        return DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::INVALID_DECLARATION,
            "服务声明缺少合法的 services 数组",
        );
    };
    parse_service_items(app_id, services)
}

fn validate_schema_version(
    app_id: &str,
    raw: Option<&Value>,
) -> Option<DeclarationLoadResult> {
    let Some(version) = raw.and_then(Value::as_str) else {
        return Some(DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::INVALID_DECLARATION,
            "服务声明缺少字符串类型的 schemaVersion",
        ));
    };
    if !is_valid_semver(version) {
        return Some(DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::INVALID_DECLARATION,
            format!("服务声明 schemaVersion 不是合法 SemVer: {version}"),
        ));
    }
    if version != SUPPORTED_SCHEMA_VERSION {
        return Some(DeclarationLoadResult::from_file_error(
            app_id,
            error_codes::UNSUPPORTED_SCHEMA,
            format!(
                "平台不支持声明格式版本 {version}（当前仅支持 {SUPPORTED_SCHEMA_VERSION}）"
            ),
        ));
    }
    None
}

enum ParsedItem {
    Candidate {
        index: usize,
        protocol: String,
        version: String,
    },
    Invalid {
        diagnostic: DeclarationDiagnostic,
        valid_protocol: Option<String>,
    },
}

fn parse_service_items(app_id: &str, items: &[Value]) -> DeclarationLoadResult {
    let mut candidates = Vec::new();
    let mut diagnostics = Vec::new();
    let mut invalid_version_protocols = HashSet::new();
    let mut counts: HashMap<(String, String), usize> = HashMap::new();

    for (index, item) in items.iter().enumerate() {
        match parse_single_item(app_id, index, item) {
            ParsedItem::Candidate {
                index,
                protocol,
                version,
            } => {
                *counts
                    .entry((protocol.clone(), version.clone()))
                    .or_insert(0) += 1;
                candidates.push((index, protocol, version));
            }
            ParsedItem::Invalid {
                diagnostic,
                valid_protocol,
            } => {
                if let Some(proto) = valid_protocol {
                    invalid_version_protocols.insert(proto);
                }
                diagnostics.push(diagnostic);
            }
        }
    }

    let mut valid = Vec::new();
    let mut duplicate_targets = HashSet::new();
    for (index, protocol, version) in candidates {
        let key = (protocol.clone(), version.clone());
        if counts.get(&key).copied().unwrap_or(0) > 1 {
            duplicate_targets.insert(key);
            diagnostics.push(DeclarationDiagnostic {
                app_id: app_id.to_string(),
                index: Some(index),
                code: error_codes::DUPLICATE_SERVICE.to_string(),
                message: format!("同一应用重复声明了同一协议版本：{protocol}@{version}"),
            });
        } else {
            valid.push(DeclaredService { protocol, version });
        }
    }

    diagnostics.sort_by_key(|item| item.index);
    DeclarationLoadResult {
        valid,
        duplicate_targets,
        invalid_version_protocols,
        file_error: None,
        diagnostics,
    }
}

fn parse_single_item(app_id: &str, index: usize, item: &Value) -> ParsedItem {
    let Some(obj) = item.as_object() else {
        return invalid_item(app_id, index, "服务声明条目必须是 JSON 对象", None);
    };
    let Some(protocol) = obj.get("protocol").and_then(Value::as_str) else {
        return invalid_item(app_id, index, "服务声明条目缺少字符串类型 protocol", None);
    };
    if !is_valid_protocol_id(protocol) {
        return invalid_item(
            app_id,
            index,
            format!("服务声明条目 protocol 不合法: {protocol}"),
            None,
        );
    }
    let Some(version) = obj.get("version").and_then(Value::as_str) else {
        return invalid_item(
            app_id,
            index,
            "服务声明条目缺少字符串类型 version",
            Some(protocol.to_string()),
        );
    };
    if !is_valid_semver(version) {
        return invalid_item(
            app_id,
            index,
            format!("服务声明条目 version 不是合法 SemVer: {version}"),
            Some(protocol.to_string()),
        );
    }
    ParsedItem::Candidate {
        index,
        protocol: protocol.to_string(),
        version: version.to_string(),
    }
}

fn invalid_item(
    app_id: &str,
    index: usize,
    message: impl Into<String>,
    valid_protocol: Option<String>,
) -> ParsedItem {
    ParsedItem::Invalid {
        diagnostic: DeclarationDiagnostic {
            app_id: app_id.to_string(),
            index: Some(index),
            code: error_codes::INVALID_DECLARATION.to_string(),
            message: message.into(),
        },
        valid_protocol,
    }
}
