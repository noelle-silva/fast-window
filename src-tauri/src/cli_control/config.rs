//! 正式版命令行控制服务的配置模型与裁决逻辑。
//!
//! 遵循「唯一正式本体与可配置调试范式」：
//! - 默认关闭保持纯净；由用户在「设置 → 常规 → 命令行控制服务」显式开启，
//!   或由分支启动配置 `launch.local.json` 的 `devConsolePort` 显式启用并钉死端口。
//! - 端口裁决优先级：启动配置 `devConsolePort` > 宿主配置 `cliControlPort` > 历史键 `devConsolePort` > 默认 `47821`。

use serde::Serialize;
use serde_json::{Map, Value};
use tauri::AppHandle;

pub(crate) const DEFAULT_CONTROL_PORT: u16 = 47821;
pub(crate) const CLI_CONTROL_ENABLED_CONFIG_KEY: &str = "cliControlEnabled";
pub(crate) const CLI_CONTROL_PORT_CONFIG_KEY: &str = "cliControlPort";
pub(crate) const LEGACY_DEV_CONSOLE_PORT_CONFIG_KEY: &str = "devConsolePort";
pub(crate) const CLI_CONTROL_TOKEN_CONFIG_KEY: &str = "cliControlToken";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ControlPortSource {
    LaunchConfig,
    HostConfig,
    Default,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedControlConfig {
    pub(crate) enabled: bool,
    pub(crate) port: u16,
    pub(crate) port_source: ControlPortSource,
    pub(crate) pinned_by_launch_config: bool,
    pub(crate) token: Option<String>,
    pub(crate) warning: Option<String>,
}

pub(crate) fn resolve_config(app: &AppHandle) -> ResolvedControlConfig {
    let host_map = crate::config_store::read_app_config_map(app);
    decide_config(crate::launch_config::current().dev_console_port(), &host_map)
}

/// 纯裁决函数：显式配置驱动，不依赖构建模式猜测。
pub(crate) fn decide_config(
    from_launch_config: Option<u16>,
    host_config: &Map<String, Value>,
) -> ResolvedControlConfig {
    let token = host_config
        .get(CLI_CONTROL_TOKEN_CONFIG_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    if let Some(port) = from_launch_config {
        return ResolvedControlConfig {
            enabled: true,
            port,
            port_source: ControlPortSource::LaunchConfig,
            pinned_by_launch_config: true,
            token,
            warning: None,
        };
    }

    let enabled = host_config
        .get(CLI_CONTROL_ENABLED_CONFIG_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let raw_port = host_config
        .get(CLI_CONTROL_PORT_CONFIG_KEY)
        .or_else(|| host_config.get(LEGACY_DEV_CONSOLE_PORT_CONFIG_KEY));

    match parse_configured_port(raw_port) {
        Ok(Some(port)) => ResolvedControlConfig {
            enabled,
            port,
            port_source: ControlPortSource::HostConfig,
            pinned_by_launch_config: false,
            token,
            warning: None,
        },
        Ok(None) => ResolvedControlConfig {
            enabled,
            port: DEFAULT_CONTROL_PORT,
            port_source: ControlPortSource::Default,
            pinned_by_launch_config: false,
            token,
            warning: None,
        },
        Err(message) => ResolvedControlConfig {
            enabled,
            port: DEFAULT_CONTROL_PORT,
            port_source: ControlPortSource::Default,
            pinned_by_launch_config: false,
            token,
            warning: Some(message),
        },
    }
}

pub(crate) fn parse_configured_port(raw: Option<&Value>) -> Result<Option<u16>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.as_u64().and_then(|value| u16::try_from(value).ok()) {
        Some(port) if port >= crate::launch_config::MIN_USABLE_PORT => Ok(Some(port)),
        _ => Err(format!(
            "配置项 {CLI_CONTROL_PORT_CONFIG_KEY} 不是合法端口（{}-65535），已回落默认端口 {DEFAULT_CONTROL_PORT}",
            crate::launch_config::MIN_USABLE_PORT
        )),
    }
}

pub(crate) fn ensure_host_port_writable(from_launch_config: Option<u16>) -> Result<(), String> {
    match from_launch_config {
        None => Ok(()),
        Some(port) => Err(format!(
            "当前端口 {port} 由启动配置 {} 指定，宿主设置改不动它；要换端口请改那份文件里的 {LEGACY_DEV_CONSOLE_PORT_CONFIG_KEY}",
            crate::launch_config::LAUNCH_CONFIG_FILE
        )),
    }
}

pub(crate) fn save_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    if crate::launch_config::current().dev_console_port().is_some() && !enabled {
        return Err(format!(
            "当前实例由启动配置 {} 显式启用控制端口，无法在设置中关闭",
            crate::launch_config::LAUNCH_CONFIG_FILE
        ));
    }
    crate::config_store::update_app_config_map(app, |map| {
        map.insert(CLI_CONTROL_ENABLED_CONFIG_KEY.to_string(), Value::Bool(enabled));
        Ok(())
    })
}

pub(crate) fn save_port(app: &AppHandle, port: u16) -> Result<(), String> {
    ensure_host_port_writable(crate::launch_config::current().dev_console_port())?;
    let value = Value::from(port);
    parse_configured_port(Some(&value))?;
    crate::config_store::update_app_config_map(app, |map| {
        map.insert(CLI_CONTROL_PORT_CONFIG_KEY.to_string(), value.clone());
        map.insert(LEGACY_DEV_CONSOLE_PORT_CONFIG_KEY.to_string(), value);
        Ok(())
    })
}

pub(crate) fn save_token(app: &AppHandle, token: Option<&str>) -> Result<(), String> {
    crate::config_store::update_app_config_map(app, |map| {
        match token {
            Some(value) => {
                map.insert(
                    CLI_CONTROL_TOKEN_CONFIG_KEY.to_string(),
                    Value::String(value.to_string()),
                );
            }
            None => {
                map.remove(CLI_CONTROL_TOKEN_CONFIG_KEY);
            }
        }
        Ok(())
    })
}
