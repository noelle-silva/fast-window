//! 启动配置：程序本体旁边可选的 `launch.local.json`。
//!
//! 有这个文件就按里面的实例名与数据目录启动；没有就按默认方式启动。
//! 读取只看程序本体所在目录，与从哪个工作目录启动无关。

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

pub(crate) const LAUNCH_CONFIG_FILE: &str = "launch.local.json";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LaunchConfigFile {
    instance: Option<String>,
    data_dir: Option<String>,
    /// 只在开发期给前端开发服务器用；程序本体只校验它。
    dev_server_port: Option<u16>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchConfig {
    instance: Option<String>,
    data_dir: Option<PathBuf>,
}

static CURRENT: OnceLock<LaunchConfig> = OnceLock::new();

/// 读取本体旁边的启动配置，整个进程只读一次。
pub(crate) fn init() -> Result<&'static LaunchConfig, String> {
    let exe_dir = current_exe_dir()?;
    let config = load_from_dir(&exe_dir)?;
    Ok(CURRENT.get_or_init(|| config))
}

/// 返回启动时读到的配置；单元测试或未初始化场景安全返回空默认值。
pub(crate) fn current() -> &'static LaunchConfig {
    static EMPTY: LaunchConfig = LaunchConfig {
        instance: None,
        data_dir: None,
    };
    CURRENT.get().unwrap_or(&EMPTY)
}

impl LaunchConfig {
    pub(crate) fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    pub(crate) fn data_dir_override(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// 推算不依赖 Tauri AppHandle 的便携根目录：
    /// `launch.local.json` 的 `dataDir` > `FAST_WINDOW_DATA_DIR` 环境变量 > 可写的程序本体目录。
    /// 当 MSI 装在只读目录（如 Program Files）且未指定覆盖路径时返回 None，由调用方退回系统目录。
    pub(crate) fn portable_base_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = self.data_dir_override() {
            return Some(dir.to_path_buf());
        }
        if let Some(dir) = crate::portable_base_dir_from_env() {
            return Some(dir);
        }
        if let Ok(exe_dir) = current_exe_dir() {
            if crate::is_dir_writable(&exe_dir) {
                return Some(exe_dir);
            }
        }
        None
    }

    /// 便携模式或显式指定数据根目录时，把 WebView2 内核数据放在实例根目录下，不落到系统盘。
    /// 若程序装在只读目录（MSI 安装版）且未指定覆盖目录，则保持系统默认 WebView2 目录。
    pub(crate) fn configure_webview_dir(&self) -> Result<(), String> {
        let Some(base_dir) = self.portable_base_dir() else {
            return Ok(());
        };
        let webview_dir = base_dir.join("webview2");
        fs::create_dir_all(&webview_dir).map_err(|e| {
            format!(
                "创建浏览器内核数据目录 {} 失败: {e}",
                webview_dir.display()
            )
        })?;
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", webview_dir);
        Ok(())
    }
}

fn current_exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("读取当前程序路径失败: {e}"))?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "当前程序路径没有父目录".to_string())
}

fn load_from_dir(dir: &Path) -> Result<LaunchConfig, String> {
    let path = dir.join(LAUNCH_CONFIG_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(LaunchConfig::default()),
        Err(error) => return Err(format!("读取启动配置 {} 失败: {error}", path.display())),
    };
    parse(&text).map_err(|error| format!("启动配置 {} 不合法: {error}", path.display()))
}

fn parse(text: &str) -> Result<LaunchConfig, String> {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let file: LaunchConfigFile = serde_json::from_str(clean).map_err(|error| error.to_string())?;
    if file.dev_server_port == Some(0) {
        return Err("devServerPort 不能为 0".to_string());
    }
    let instance = match file.instance {
        None => None,
        Some(raw) => {
            let value = raw.trim();
            if !is_valid_instance(value) {
                return Err(format!(
                    "instance {raw:?} 不合法：只能以字母或数字开头，且只含字母、数字、点、下划线、连字符"
                ));
            }
            Some(value.to_string())
        }
    };
    let data_dir = match file.data_dir {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            let path = PathBuf::from(trimmed);
            if trimmed.is_empty() || !path.is_absolute() {
                return Err(format!("dataDir {raw:?} 必须是绝对路径"));
            }
            Some(path)
        }
    };
    Ok(LaunchConfig { instance, data_dir })
}

fn is_valid_instance(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_means_default_launch() {
        let dir = std::env::temp_dir().join("fast-window-launch-config-missing");
        let config = load_from_dir(&dir).unwrap();
        assert_eq!(config, LaunchConfig::default());
        assert_eq!(config.instance(), None);
        assert_eq!(config.data_dir_override(), None);
    }

    #[test]
    fn parses_valid_instance_and_port() {
        let config = parse(r#"{ "instance": "192-multi", "devServerPort": 20001 }"#).unwrap();
        assert_eq!(config.instance(), Some("192-multi"));
        assert_eq!(config.data_dir_override(), None);
    }

    #[test]
    fn absolute_data_dir_is_used() {
        let dir = if cfg!(windows) {
            r"C:\dev-data\192-multi"
        } else {
            "/dev-data/192-multi"
        };
        let text = serde_json::json!({ "dataDir": dir }).to_string();
        let config = parse(&text).unwrap();
        assert_eq!(config.data_dir_override(), Some(Path::new(dir)));
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(parse(r#"{ "instance": "" }"#).is_err());
        assert!(parse(r#"{ "instance": "../prod" }"#).is_err());
        assert!(parse(r#"{ "instance": "bad suffix" }"#).is_err());
        assert!(parse(r#"{ "dataDir": "relative/path" }"#).is_err());
        assert!(parse(r#"{ "dataDir": "   " }"#).is_err());
        assert!(parse(r#"{ "devServerPort": 0 }"#).is_err());
        assert!(parse(r#"{ "unknown": 1 }"#).is_err());
        assert!(parse("not json").is_err());
    }
}
