//! 便携配置与连接端点解析。
//!
//! 遵循「程序数据落点与零污染规范」与「唯一正式本体与可配置调试范式」：
//! - 默认配置位于可执行文件同目录 `config.toml`，绝不污染当前工作目录（CWD）；
//! - 支持 `--config <路径>` 与环境变量 `FWIN_CONFIG` 显式覆盖；
//! - 显式配置损坏时直接以退出码 3 失败，绝不静默回退默认值。

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 47821;
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const MIN_PORT: u16 = 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const CONFIG_FILE_NAME: &str = "config.toml";
pub const CONFIG_ENV_VAR: &str = "FWIN_CONFIG";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: IpAddr,
    port: u16,
}

impl Endpoint {
    pub fn new(host: IpAddr, port: u16) -> Result<Self, String> {
        if port < MIN_PORT {
            return Err(format!(
                "端口 {port} 不可用：控制服务端口必须不小于 {MIN_PORT}"
            ));
        }
        Ok(Self { host, port })
    }

    pub fn host(&self) -> IpAddr {
        self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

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

#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl ConfigFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|error| format!("配置文件解析失败: {error}"))
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|error| format!("配置文件序列化失败: {error}"))
    }

    pub fn to_endpoint(&self) -> Result<Endpoint, String> {
        let host = match self
            .host
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => raw
                .parse()
                .map_err(|error| format!("配置项 host 不是合法 IP 地址「{raw}」: {error}"))?,
            None => DEFAULT_HOST.parse().expect("默认宿主地址必须是合法 IP"),
        };
        let port = self.port.unwrap_or(DEFAULT_PORT);
        Endpoint::new(host, port)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EndpointOverride {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub token: Option<String>,
    pub timeout_ms: Option<u64>,
}

impl EndpointOverride {
    pub fn resolve(&self, file: &ConfigFile) -> Result<Endpoint, String> {
        let merged = ConfigFile {
            host: self.host.clone().or_else(|| file.host.clone()),
            port: self.port.or(file.port),
            token: None,
        };
        merged.to_endpoint()
    }

    pub fn resolve_token(&self, file: &ConfigFile) -> Option<String> {
        self.token
            .as_deref()
            .or(file.token.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    pub fn resolve_timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)
    }
}

#[derive(Debug, Clone)]
pub enum ConfigSource {
    DefaultPortable(Option<PathBuf>),
    Explicit(PathBuf),
    InMemory(ConfigFile),
}

impl ConfigSource {
    pub fn resolve_from_runtime(cli_config: Option<PathBuf>) -> Self {
        if let Some(path) = cli_config {
            return Self::Explicit(path);
        }
        if let Ok(raw) = std::env::var(CONFIG_ENV_VAR) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Self::Explicit(PathBuf::from(trimmed));
            }
        }
        Self::DefaultPortable(default_config_path())
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::DefaultPortable(path) => path.as_deref(),
            Self::Explicit(path) => Some(path.as_path()),
            Self::InMemory(_) => None,
        }
    }

    pub fn load(&self) -> Result<ConfigFile, String> {
        match self {
            Self::InMemory(cfg) => Ok(cfg.clone()),
            Self::DefaultPortable(None) => Ok(ConfigFile::default()),
            Self::DefaultPortable(Some(path)) | Self::Explicit(path) => load(path),
        }
    }
}

pub fn default_config_path() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .map(|dir| dir.join(CONFIG_FILE_NAME))
}

pub fn load(path: &Path) -> Result<ConfigFile, String> {
    if !path.exists() {
        return Ok(ConfigFile::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("读取配置文件失败 {}: {error}", path.display()))?;
    ConfigFile::parse(&text)
}

pub fn save(path: &Path, config: &ConfigFile) -> Result<(), String> {
    let text = config.to_toml()?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建配置目录失败 {}: {error}", parent.display()))?;
        }
    }
    std::fs::write(path, text)
        .map_err(|error| format!("写入配置文件失败 {}: {error}", path.display()))
}

pub fn mask_token(token: &str) -> String {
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
