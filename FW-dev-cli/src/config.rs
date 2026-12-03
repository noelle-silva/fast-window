//! 端口与地址配置。
//!
//! 端口事实源有两个，各自独立：
//! - CLI 自己的配置文件 `config.toml`（放在可执行文件旁边）；
//! - `--port` / `--host` 命令行参数，优先级最高。
//!
//! CLI 不去读宿主的任何文件。宿主侧的端口由开分支时分配、写进工作树根目录的
//! `launch/launch.local.json`（字段 `devConsolePort`），CLI 一侧由用户自己配；
//! 两处设成同一个值才能连通。让 CLI 去翻宿主或工作树的文件，会把「路径无关」这个性质丢掉。
//! [`DEFAULT_PORT`] 只是按下式书写代码时的缺省值，开发分支通常不用它。

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 与宿主 `dev_console::server::DEFAULT_DEV_CONSOLE_PORT` 对齐的默认端口。
///
/// 只在两侧都没显式配置时才有意义；开发分支的宿主端口由开分支时分配到
/// `launch/launch.local.json`，通常不是这个值。
pub const DEFAULT_PORT: u16 = 47821;
/// 默认只连回环地址：dev 控制台对外只绑 127.0.0.1。
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// 端口下限：与宿主侧配置校验保持同一口径。
pub const MIN_PORT: u16 = 1024;

/// 配置文件在可执行文件旁边的文件名。
pub const CONFIG_FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: IpAddr,
    port: u16,
}

impl Endpoint {
    pub fn new(host: IpAddr, port: u16) -> Result<Self, String> {
        if port < MIN_PORT {
            return Err(format!(
                "端口 {port} 不可用：dev 控制台端口必须不小于 {MIN_PORT}"
            ));
        }
        Ok(Self { host, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 请求基地址。IPv6 字面量必须加方括号才能拼成合法 URL。
    pub fn base_url(&self) -> String {
        match self.host {
            IpAddr::V4(address) => format!("http://{address}:{}", self.port),
            IpAddr::V6(address) => format!("http://[{address}]:{}", self.port),
        }
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST.parse().expect("默认宿主地址必须是合法 IP"),
            port: DEFAULT_PORT,
        }
    }
}

/// 配置文件内容。字段全部可选：只写需要覆盖的那一项。
#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

impl ConfigFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|error| format!("配置文件解析失败: {error}"))
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|error| format!("配置文件序列化失败: {error}"))
    }

    /// 把配置合并成一个可用地址；未配置项一律取默认值。
    pub fn to_endpoint(&self) -> Result<Endpoint, String> {
        let host = match self.host.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
            Some(raw) => raw
                .parse()
                .map_err(|error| format!("配置项 host 不是合法 IP 地址「{raw}」: {error}"))?,
            None => DEFAULT_HOST.parse().expect("默认宿主地址必须是合法 IP"),
        };
        let port = self.port.unwrap_or(DEFAULT_PORT);
        Endpoint::new(host, port)
    }
}

/// 覆盖式参数：命令行给出的项优先于配置文件。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EndpointOverride {
    pub host: Option<String>,
    pub port: Option<u16>,
}

impl EndpointOverride {
    /// 合并优先级：命令行 > 配置文件 > 默认值。
    pub fn resolve(&self, file: &ConfigFile) -> Result<Endpoint, String> {
        let merged = ConfigFile {
            host: self.host.clone().or_else(|| file.host.clone()),
            port: self.port.or(file.port),
        };
        merged.to_endpoint()
    }
}

/// 配置文件位置：与可执行文件同目录，保持便携、不依赖任何环境变量。
///
/// 取不到可执行文件目录时返回 `None`，由调用方退化为「只用默认值 + 命令行参数」。
pub fn config_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .map(|dir| dir.join(CONFIG_FILE_NAME))
}

/// 读取配置文件；文件不存在视为「没有配置」，不是错误。
pub fn load(path: &Path) -> Result<ConfigFile, String> {
    if !path.is_file() {
        return Ok(ConfigFile::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("读取配置文件失败 {}: {error}", path.display()))?;
    ConfigFile::parse(&text)
}

/// 写入配置文件。只改写 CLI 自己那一份，从不触碰宿主配置。
pub fn save(path: &Path, config: &ConfigFile) -> Result<(), String> {
    let text = config.to_toml()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建配置目录失败 {}: {error}", parent.display()))?;
    }
    std::fs::write(path, text)
        .map_err(|error| format!("写入配置文件失败 {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_endpoint_matches_host_default() {
        let endpoint = Endpoint::default();
        assert_eq!(endpoint, Endpoint::new(DEFAULT_HOST.parse().unwrap(), DEFAULT_PORT).unwrap());
        assert_eq!(endpoint.base_url(), "http://127.0.0.1:47821");
    }

    #[test]
    fn port_below_minimum_is_rejected() {
        let host = DEFAULT_HOST.parse().unwrap();
        assert!(Endpoint::new(host, 80).is_err());
        assert!(Endpoint::new(host, MIN_PORT).is_ok());
    }

    #[test]
    fn ipv6_literal_is_bracketed_in_url() {
        let endpoint = Endpoint::new("::1".parse().unwrap(), 47821).unwrap();
        assert_eq!(endpoint.base_url(), "http://[::1]:47821");
    }

    #[test]
    fn config_without_keys_uses_defaults() {
        let config = ConfigFile::parse("").expect("empty config parses");
        assert_eq!(config, ConfigFile::default());
        assert_eq!(config.to_endpoint().unwrap(), Endpoint::default());
    }

    #[test]
    fn config_port_overrides_default() {
        let config = ConfigFile::parse("port = 50001").expect("config parses");
        assert_eq!(config.to_endpoint().unwrap().port(), 50001);
    }

    #[test]
    fn invalid_config_host_is_reported() {
        let config = ConfigFile::parse("host = \"not-an-ip\"").expect("config parses");
        assert!(config.to_endpoint().is_err());
    }

    #[test]
    fn command_line_wins_over_config_file() {
        let file = ConfigFile {
            host: None,
            port: Some(50001),
        };
        let over = EndpointOverride {
            host: None,
            port: Some(51000),
        };
        assert_eq!(over.resolve(&file).unwrap().port(), 51000);
    }

    #[test]
    fn config_file_round_trips_through_toml() {
        let original = ConfigFile {
            host: Some("127.0.0.1".to_string()),
            port: Some(50001),
        };
        let text = original.to_toml().expect("serialize");
        assert_eq!(ConfigFile::parse(&text).unwrap(), original);
    }

    #[test]
    fn saving_creates_missing_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join(CONFIG_FILE_NAME);
        save(&path, &ConfigFile { host: None, port: Some(50001) }).expect("save");
        assert_eq!(load(&path).unwrap().port, Some(50001));
    }

    #[test]
    fn missing_file_is_treated_as_no_configuration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let loaded = load(&dir.path().join("absent.toml")).expect("load");
        assert_eq!(loaded, ConfigFile::default());
    }
}
