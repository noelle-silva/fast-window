use std::path::PathBuf;

use serde::Serialize;

use super::declaration::{load_app_service_declaration, DeclarationDiagnostic};
use super::protocol::{error_codes, is_valid_protocol_id, PlatformHttpError};

#[derive(Clone, Debug)]
pub(crate) struct RegisteredAppMeta {
    pub(crate) app_id: String,
    pub(crate) name: Option<String>,
    pub(crate) exe_path: PathBuf,
    pub(crate) persisted_icon: Option<String>,
}

impl RegisteredAppMeta {
    pub(crate) fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.app_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoverQuery {
    pub(crate) protocol: String,
    pub(crate) include_icon: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceProviderView {
    pub(crate) app_id: String,
    pub(crate) name: String,
    pub(crate) versions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServiceDiscoveryResponse {
    pub(crate) protocol: String,
    pub(crate) providers: Vec<ServiceProviderView>,
    pub(crate) errors: Vec<DeclarationDiagnostic>,
}

/// 严格解析 `GET /services?protocol=<id>[&includeIcon=true|false]`。
/// 拒绝未知查询参数（含旧版 `appId` / `launchPolicy`）、重复参数或非法格式。
pub(crate) fn parse_discover_query(path: &str) -> Result<DiscoverQuery, PlatformHttpError> {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or_default();
    let mut protocol: Option<String> = None;
    let mut include_icon: Option<bool> = None;

    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "protocol" => {
                if protocol.is_some() {
                    return Err(invalid_request("protocol 查询参数不允许重复"));
                }
                if !is_valid_protocol_id(&value) {
                    return Err(invalid_request("protocol 查询参数不合法"));
                }
                protocol = Some(value.into_owned());
            }
            "includeIcon" => {
                if include_icon.is_some() {
                    return Err(invalid_request("includeIcon 查询参数不允许重复"));
                }
                include_icon = Some(parse_bool_param(&value)?);
            }
            other => {
                return Err(invalid_request(format!("不支持的查询参数: {other}")));
            }
        }
    }

    let protocol = protocol.ok_or_else(|| invalid_request("缺少必填查询参数 protocol"))?;
    Ok(DiscoverQuery {
        protocol,
        include_icon: include_icon.unwrap_or(false),
    })
}

fn parse_bool_param(raw: &str) -> Result<bool, PlatformHttpError> {
    match raw {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(invalid_request("includeIcon 仅支持 true 或 false")),
    }
}

fn invalid_request(message: impl Into<String>) -> PlatformHttpError {
    PlatformHttpError::new(400, error_codes::INVALID_REQUEST, message)
}

/// 纯静态服务发现：逐应用按需读盘，合并同应用多版本，隔离错误；默认不读图标。
/// 名称回落与图标解析仅对实际匹配目标协议的提供方懒执行，绝不触碰无关应用元信息。
pub(crate) fn discover_services_with_resolvers<FN, FI>(
    apps: &[RegisteredAppMeta],
    query: &DiscoverQuery,
    resolve_name: FN,
    resolve_icon: FI,
) -> ServiceDiscoveryResponse
where
    FN: Fn(&RegisteredAppMeta) -> Option<String>,
    FI: Fn(&RegisteredAppMeta) -> Option<String>,
{
    let mut providers = Vec::new();
    let mut errors = Vec::new();

    for app in apps {
        let loaded = load_app_service_declaration(&app.app_id, &app.exe_path);
        errors.extend(loaded.diagnostics);

        let versions: Vec<String> = loaded
            .valid
            .into_iter()
            .filter(|service| service.protocol == query.protocol)
            .map(|service| service.version)
            .collect();
        if versions.is_empty() {
            continue;
        }

        let name = app
            .name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| resolve_name(app))
            .unwrap_or_else(|| app.app_id.clone());

        let icon = if query.include_icon {
            resolve_icon(app).filter(|url| url.starts_with("data:image/"))
        } else {
            None
        };

        providers.push(ServiceProviderView {
            app_id: app.app_id.clone(),
            name,
            versions,
            icon,
        });
    }

    ServiceDiscoveryResponse {
        protocol: query.protocol.clone(),
        providers,
        errors,
    }
}

#[cfg(test)]
pub(crate) fn discover_services<F>(
    apps: &[RegisteredAppMeta],
    query: &DiscoverQuery,
    resolve_icon: F,
) -> ServiceDiscoveryResponse
where
    F: Fn(&RegisteredAppMeta) -> Option<String>,
{
    discover_services_with_resolvers(apps, query, |_| None, resolve_icon)
}
