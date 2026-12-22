//! 启动配置：支持命令行参数、环境变量与程序本体旁可选的 `launch.local.json`。
//!
//! 优先级严格为：`CLI > Env > launch.local.json > 默认值`。
//! 任何显式传入的非法值一律当场报错拒绝启动，不静默回落默认值。

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

pub(crate) const LAUNCH_CONFIG_FILE: &str = "launch.local.json";
pub(crate) const WEBVIEW2_USER_DATA_FOLDER_ENV: &str = "WEBVIEW2_USER_DATA_FOLDER";
pub(crate) const ENV_INSTANCE: &str = "FAST_WINDOW_INSTANCE";
pub(crate) const ENV_DATA_DIR: &str = "FAST_WINDOW_DATA_DIR";
pub(crate) const ENV_DEV_CONSOLE_PORT: &str = "FAST_WINDOW_DEV_CONSOLE_PORT";
pub(crate) const ENV_CONTROL_PORT: &str = "FAST_WINDOW_CONTROL_PORT";
pub(crate) const ENV_CDP_PORT: &str = "FAST_WINDOW_CDP_PORT";
pub(crate) const ENV_DEV_CONSOLE_CDP_PORT: &str = "FAST_WINDOW_DEV_CONSOLE_CDP_PORT";

/// 可用端口下限：与 Dev 控制台对宿主配置的口径一致，特权端口不参与分配。
pub(crate) const MIN_USABLE_PORT: u16 = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LaunchConfigFile {
    instance: Option<String>,
    data_dir: Option<String>,
    /// 只在开发期给前端开发服务器用；程序本体只校验它。
    dev_server_port: Option<u16>,
    /// 命令行控制服务（Dev 控制台）的端口。
    dev_console_port: Option<u16>,
    /// 可选：主窗口 WebView2 远程调试端口（通过 Host API 直接注入，兼容提权环境）。
    cdp_port: Option<u16>,
    /// 可选：Dev 控制台独立 WebView2 调试端口。
    dev_console_cdp_port: Option<u16>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchConfig {
    instance: Option<String>,
    data_dir: Option<PathBuf>,
    dev_console_port: Option<u16>,
    cdp_port: Option<u16>,
    dev_console_cdp_port: Option<u16>,
}

#[derive(Debug, Default)]
struct CliOverrides {
    instance: Option<String>,
    data_dir: Option<PathBuf>,
    dev_console_port: Option<u16>,
    cdp_port: Option<u16>,
    dev_console_cdp_port: Option<u16>,
}

static CURRENT: OnceLock<LaunchConfig> = OnceLock::new();
static WEBVIEW_DATA_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

#[cfg(test)]
pub(crate) fn webview_env_test_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// 清除可能从父进程继承的 `WEBVIEW2_USER_DATA_FOLDER` 环境变量。
///
/// WebView2 中该环境变量优先级高于 `WebviewWindowBuilder::data_directory`，
/// 一旦存在会全局覆盖本进程所有窗口的目录配置（含 Dev 控制台），并继续遗传给子应用。
pub(crate) fn sanitize_webview_env() {
    std::env::remove_var(WEBVIEW2_USER_DATA_FOLDER_ENV);
}

/// 返回启动阶段已准备好的便携 WebView2 目录；MSI 只读安装且未覆盖时为 None。
pub(crate) fn prepared_webview_data_dir() -> Option<&'static Path> {
    WEBVIEW_DATA_DIR.get().and_then(|dir| dir.as_deref())
}

/// 解析启动配置（CLI > Env > launch.local.json > 默认值），整个进程只读一次。
pub(crate) fn init() -> Result<&'static LaunchConfig, String> {
    let exe_dir = current_exe_dir()?;
    let file_cfg = load_from_dir(&exe_dir)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = resolve_from(file_cfg, |key| std::env::var(key).ok(), &args)?;
    Ok(CURRENT.get_or_init(|| config))
}

/// 返回启动时读到的配置；单元测试或未初始化场景安全返回空默认值。
pub(crate) fn current() -> &'static LaunchConfig {
    static EMPTY: LaunchConfig = LaunchConfig {
        instance: None,
        data_dir: None,
        dev_console_port: None,
        cdp_port: None,
        dev_console_cdp_port: None,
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

    /// 显式指定的控制服务端口（CLI > Env > launch.local.json）；没写就是 None，由宿主配置与默认值接手。
    pub(crate) fn dev_console_port(&self) -> Option<u16> {
        self.dev_console_port
    }

    /// 显式指定的主窗口 WebView2 CDP 端口。
    pub(crate) fn cdp_port(&self) -> Option<u16> {
        self.cdp_port
    }

    /// 显式指定的 Dev 控制台 WebView2 CDP 端口。
    pub(crate) fn dev_console_cdp_port(&self) -> Option<u16> {
        self.dev_console_cdp_port
    }

    /// 推算不依赖 Tauri AppHandle 的便携根目录：
    /// `data_dir_override`（CLI > Env > `launch.local.json`）> 可写的程序本体目录。
    /// 当 MSI 装在只读目录（如 Program Files）且未指定覆盖路径时返回 None，由调用方退回系统目录。
    pub(crate) fn portable_base_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = self.data_dir_override() {
            return Some(dir.to_path_buf());
        }
        if let Ok(exe_dir) = current_exe_dir() {
            if crate::is_dir_writable(&exe_dir) {
                return Some(exe_dir);
            }
        }
        None
    }

    /// 便携模式或显式指定数据根目录时，准备实例根目录下的 WebView2 内核目录并缓存，
    /// 供后续创建窗口时按窗口传入 `WebviewWindowBuilder::data_directory`。
    /// 绝不设置 `WEBVIEW2_USER_DATA_FOLDER` 环境变量，避免覆盖多窗口独立目录或被子进程继承。
    /// 若程序装在只读目录（MSI 安装版）且未指定覆盖目录，则返回 None 保持系统默认目录。
    pub(crate) fn prepare_webview_data_dir(&self) -> Result<Option<PathBuf>, String> {
        let Some(base_dir) = self.portable_base_dir() else {
            let _ = WEBVIEW_DATA_DIR.set(None);
            return Ok(None);
        };
        let webview_dir = base_dir.join("webview2");
        fs::create_dir_all(&webview_dir).map_err(|e| {
            format!(
                "创建浏览器内核数据目录 {} 失败: {e}",
                webview_dir.display()
            )
        })?;
        let _ = WEBVIEW_DATA_DIR.set(Some(webview_dir.clone()));
        Ok(Some(webview_dir))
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

fn resolve_from<F>(
    file_cfg: LaunchConfig,
    env_lookup: F,
    cli_args: &[String],
) -> Result<LaunchConfig, String>
where
    F: Fn(&str) -> Option<String>,
{
    let env_instance = match env_lookup(ENV_INSTANCE) {
        Some(raw) if !raw.trim().is_empty() => Some(validate_instance(&raw, ENV_INSTANCE)?),
        _ => None,
    };
    let env_data_dir = match env_lookup(ENV_DATA_DIR) {
        Some(raw) if !raw.trim().is_empty() => Some(validate_data_dir(&raw, ENV_DATA_DIR)?),
        _ => None,
    };
    let env_dev_console_port = match env_lookup(ENV_DEV_CONSOLE_PORT) {
        Some(raw) if !raw.trim().is_empty() => {
            Some(parse_usable_port_str(&raw, ENV_DEV_CONSOLE_PORT)?)
        }
        _ => match env_lookup(ENV_CONTROL_PORT) {
            Some(raw) if !raw.trim().is_empty() => {
                Some(parse_usable_port_str(&raw, ENV_CONTROL_PORT)?)
            }
            _ => None,
        },
    };
    let env_cdp_port = match env_lookup(ENV_CDP_PORT) {
        Some(raw) if !raw.trim().is_empty() => Some(parse_usable_port_str(&raw, ENV_CDP_PORT)?),
        _ => None,
    };
    let env_dev_console_cdp_port = match env_lookup(ENV_DEV_CONSOLE_CDP_PORT) {
        Some(raw) if !raw.trim().is_empty() => {
            Some(parse_usable_port_str(&raw, ENV_DEV_CONSOLE_CDP_PORT)?)
        }
        _ => None,
    };

    let cli = parse_cli_overrides(cli_args)?;

    Ok(LaunchConfig {
        instance: cli.instance.or(env_instance).or(file_cfg.instance),
        data_dir: cli.data_dir.or(env_data_dir).or(file_cfg.data_dir),
        dev_console_port: cli
            .dev_console_port
            .or(env_dev_console_port)
            .or(file_cfg.dev_console_port),
        cdp_port: cli.cdp_port.or(env_cdp_port).or(file_cfg.cdp_port),
        dev_console_cdp_port: cli
            .dev_console_cdp_port
            .or(env_dev_console_cdp_port)
            .or(file_cfg.dev_console_cdp_port),
    })
}

fn parse_cli_overrides(args: &[String]) -> Result<CliOverrides, String> {
    let mut out = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        let token = args[i].as_str();
        if let Some(raw) = token.strip_prefix("--instance=") {
            out.instance = Some(validate_instance(raw, "--instance")?);
        } else if token == "--instance" {
            let raw = next_cli_value(args, &mut i, "--instance")?;
            out.instance = Some(validate_instance(raw, "--instance")?);
        } else if let Some(raw) = token.strip_prefix("--data-dir=") {
            out.data_dir = Some(validate_data_dir(raw, "--data-dir")?);
        } else if token == "--data-dir" {
            let raw = next_cli_value(args, &mut i, "--data-dir")?;
            out.data_dir = Some(validate_data_dir(raw, "--data-dir")?);
        } else if let Some(raw) = token.strip_prefix("--dev-console-port=") {
            out.dev_console_port = Some(parse_usable_port_str(raw, "--dev-console-port")?);
        } else if token == "--dev-console-port" {
            let raw = next_cli_value(args, &mut i, "--dev-console-port")?;
            out.dev_console_port = Some(parse_usable_port_str(raw, "--dev-console-port")?);
        } else if let Some(raw) = token.strip_prefix("--control-port=") {
            out.dev_console_port = Some(parse_usable_port_str(raw, "--control-port")?);
        } else if token == "--control-port" {
            let raw = next_cli_value(args, &mut i, "--control-port")?;
            out.dev_console_port = Some(parse_usable_port_str(raw, "--control-port")?);
        } else if let Some(raw) = token.strip_prefix("--cdp-port=") {
            out.cdp_port = Some(parse_usable_port_str(raw, "--cdp-port")?);
        } else if token == "--cdp-port" {
            let raw = next_cli_value(args, &mut i, "--cdp-port")?;
            out.cdp_port = Some(parse_usable_port_str(raw, "--cdp-port")?);
        } else if let Some(raw) = token.strip_prefix("--dev-console-cdp-port=") {
            out.dev_console_cdp_port = Some(parse_usable_port_str(raw, "--dev-console-cdp-port")?);
        } else if token == "--dev-console-cdp-port" {
            let raw = next_cli_value(args, &mut i, "--dev-console-cdp-port")?;
            out.dev_console_cdp_port = Some(parse_usable_port_str(raw, "--dev-console-cdp-port")?);
        }
        i += 1;
    }
    Ok(out)
}

fn next_cli_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    let next = *index + 1;
    if next >= args.len() {
        return Err(format!("参数 {flag} 缺少取值"));
    }
    *index = next;
    Ok(args[next].as_str())
}

fn parse(text: &str) -> Result<LaunchConfig, String> {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let file: LaunchConfigFile = serde_json::from_str(clean).map_err(|error| error.to_string())?;
    if file.dev_server_port == Some(0) {
        return Err("devServerPort 不能为 0".to_string());
    }
    let instance = match file.instance {
        None => None,
        Some(raw) => Some(validate_instance(&raw, "instance")?),
    };
    let data_dir = match file.data_dir {
        None => None,
        Some(raw) => Some(validate_data_dir(&raw, "dataDir")?),
    };
    if let Some(port) = file.dev_console_port {
        validate_usable_port(port, "devConsolePort")?;
    }
    if let Some(port) = file.cdp_port {
        validate_usable_port(port, "cdpPort")?;
    }
    if let Some(port) = file.dev_console_cdp_port {
        validate_usable_port(port, "devConsoleCdpPort")?;
    }
    Ok(LaunchConfig {
        instance,
        data_dir,
        dev_console_port: file.dev_console_port,
        cdp_port: file.cdp_port,
        dev_console_cdp_port: file.dev_console_cdp_port,
    })
}

fn validate_instance(raw: &str, label: &str) -> Result<String, String> {
    let value = raw.trim();
    if !is_valid_instance(value) {
        return Err(format!(
            "{label} {raw:?} 不合法：只能以字母或数字开头，且只含字母、数字、点、下划线、连字符"
        ));
    }
    Ok(value.to_string())
}

fn validate_data_dir(raw: &str, label: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let path = PathBuf::from(trimmed);
    if trimmed.is_empty() || !path.is_absolute() {
        return Err(format!("{label} {raw:?} 必须是绝对路径"));
    }
    Ok(path)
}

fn validate_usable_port(port: u16, label: &str) -> Result<u16, String> {
    if port < MIN_USABLE_PORT {
        return Err(format!(
            "{label} {port} 不合法：必须在 {MIN_USABLE_PORT}-65535 之间"
        ));
    }
    Ok(port)
}

fn parse_usable_port_str(raw: &str, label: &str) -> Result<u16, String> {
    let port = raw
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("{label} {raw:?} 不合法：必须在 {MIN_USABLE_PORT}-65535 之间"))?;
    validate_usable_port(port, label)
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

    fn sample_abs_path(leaf: &str) -> String {
        if cfg!(windows) {
            format!(r"C:\dev-data\{leaf}")
        } else {
            format!("/dev-data/{leaf}")
        }
    }

    #[test]
    fn missing_file_means_default_launch() {
        let dir = std::env::temp_dir().join("fast-window-launch-config-missing");
        let config = load_from_dir(&dir).unwrap();
        assert_eq!(config, LaunchConfig::default());
        assert_eq!(config.instance(), None);
        assert_eq!(config.data_dir_override(), None);
        assert_eq!(config.dev_console_port(), None);
        assert_eq!(config.cdp_port(), None);
        assert_eq!(config.dev_console_cdp_port(), None);
    }

    #[test]
    fn parses_valid_instance_and_port() {
        let config = parse(r#"{ "instance": "192-multi", "devServerPort": 20001 }"#).unwrap();
        assert_eq!(config.instance(), Some("192-multi"));
        assert_eq!(config.data_dir_override(), None);
        assert_eq!(config.dev_console_port(), None);
    }

    #[test]
    fn parses_dev_console_port() {
        let config = parse(
            r#"{ "instance": "192-multi", "devServerPort": 20001, "devConsolePort": 20002 }"#,
        )
        .unwrap();
        assert_eq!(config.dev_console_port(), Some(20002));
    }

    #[test]
    fn dev_console_port_accepts_boundary_values() {
        let lowest = parse(r#"{ "devConsolePort": 1024 }"#).unwrap();
        assert_eq!(lowest.dev_console_port(), Some(1024));

        let highest = parse(r#"{ "devConsolePort": 65535 }"#).unwrap();
        assert_eq!(highest.dev_console_port(), Some(65535));
    }

    #[test]
    fn rejects_unusable_dev_console_port_rather_than_falling_back() {
        for text in [
            r#"{ "devConsolePort": 0 }"#,
            r#"{ "devConsolePort": 80 }"#,
            r#"{ "devConsolePort": -1 }"#,
            r#"{ "devConsolePort": 65536 }"#,
            r#"{ "devConsolePort": "abc" }"#,
            r#"{ "devConsolePort": 20002.5 }"#,
        ] {
            assert!(parse(text).is_err(), "{text} 应当被拒绝");
        }
    }

    #[test]
    fn absolute_data_dir_is_used() {
        let dir = sample_abs_path("192-multi");
        let text = serde_json::json!({ "dataDir": dir }).to_string();
        let config = parse(&text).unwrap();
        assert_eq!(config.data_dir_override(), Some(Path::new(&dir)));
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(parse(r#"{ "instance": "" }"#).is_err());
        assert!(parse(r#"{ "instance": "../prod" }"#).is_err());
        assert!(parse(r#"{ "instance": "bad suffix" }"#).is_err());
        assert!(parse(r#"{ "dataDir": "relative/path" }"#).is_err());
        assert!(parse(r#"{ "dataDir": "   " }"#).is_err());
        assert!(parse(r#"{ "devServerPort": 0 }"#).is_err());
        assert!(parse(r#"{ "devConsoleCdpPort": 80 }"#).is_err());
        assert!(parse(r#"{ "unknown": 1 }"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn precedence_is_cli_over_env_over_launch_file() {
        let file_dir = sample_abs_path("file-host");
        let env_dir = sample_abs_path("env-host");
        let cli_dir = sample_abs_path("cli-host");

        let file_cfg = parse(
            &serde_json::json!({
                "instance": "from-file",
                "dataDir": file_dir,
                "devConsolePort": 21001,
                "cdpPort": 21051,
                "devConsoleCdpPort": 21101,
            })
            .to_string(),
        )
        .unwrap();

        let env_map = |key: &str| match key {
            ENV_INSTANCE => Some("from-env".to_string()),
            ENV_DATA_DIR => Some(env_dir.clone()),
            ENV_DEV_CONSOLE_PORT => Some("21002".to_string()),
            ENV_CDP_PORT => Some("21052".to_string()),
            ENV_DEV_CONSOLE_CDP_PORT => Some("21102".to_string()),
            _ => None,
        };

        let env_wins = resolve_from(
            LaunchConfig {
                instance: file_cfg.instance.clone(),
                data_dir: file_cfg.data_dir.clone(),
                dev_console_port: file_cfg.dev_console_port,
                cdp_port: file_cfg.cdp_port,
                dev_console_cdp_port: file_cfg.dev_console_cdp_port,
            },
            env_map,
            &[],
        )
        .unwrap();
        assert_eq!(env_wins.instance(), Some("from-env"));
        assert_eq!(env_wins.data_dir_override(), Some(Path::new(&env_dir)));
        assert_eq!(env_wins.dev_console_port(), Some(21002));
        assert_eq!(env_wins.cdp_port(), Some(21052));
        assert_eq!(env_wins.dev_console_cdp_port(), Some(21102));

        let cli_wins = resolve_from(
            file_cfg,
            env_map,
            &[
                "--instance".to_string(),
                "from-cli".to_string(),
                format!("--data-dir={cli_dir}"),
                "--control-port".to_string(),
                "21003".to_string(),
                "--cdp-port".to_string(),
                "21053".to_string(),
                "--dev-console-cdp-port=21103".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(cli_wins.instance(), Some("from-cli"));
        assert_eq!(cli_wins.data_dir_override(), Some(Path::new(&cli_dir)));
        assert_eq!(cli_wins.dev_console_port(), Some(21003));
        assert_eq!(cli_wins.cdp_port(), Some(21053));
        assert_eq!(cli_wins.dev_console_cdp_port(), Some(21103));
    }

    #[test]
    fn rejects_invalid_cli_and_env_overrides() {
        assert!(resolve_from(
            LaunchConfig::default(),
            |_| None,
            &["--dev-console-port".to_string(), "80".to_string()],
        )
        .is_err());
        assert!(resolve_from(
            LaunchConfig::default(),
            |_| None,
            &["--data-dir".to_string()],
        )
        .is_err());
        assert!(resolve_from(
            LaunchConfig::default(),
            |k| (k == ENV_CONTROL_PORT).then(|| "0".to_string()),
            &[],
        )
        .is_err());
    }

    #[test]
    fn prepare_webview_data_dir_does_not_set_global_env_and_sanitize_clears_inherited_env() {
        let _guard = webview_env_test_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os(WEBVIEW2_USER_DATA_FOLDER_ENV);
        let root = std::env::temp_dir().join(format!(
            "fast-window-webview-dir-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        std::env::set_var(WEBVIEW2_USER_DATA_FOLDER_ENV, root.join("poison"));
        sanitize_webview_env();
        assert_eq!(std::env::var_os(WEBVIEW2_USER_DATA_FOLDER_ENV), None);

        let config = LaunchConfig {
            instance: None,
            data_dir: Some(root.clone()),
            dev_console_port: None,
            cdp_port: None,
            dev_console_cdp_port: None,
        };
        let prepared = config.prepare_webview_data_dir().unwrap();
        assert_eq!(prepared, Some(root.join("webview2")));
        assert!(root.join("webview2").is_dir());
        assert_eq!(std::env::var_os(WEBVIEW2_USER_DATA_FOLDER_ENV), None);

        let _ = fs::remove_dir_all(&root);
        if let Some(value) = prev {
            std::env::set_var(WEBVIEW2_USER_DATA_FOLDER_ENV, value);
        } else {
            std::env::remove_var(WEBVIEW2_USER_DATA_FOLDER_ENV);
        }
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn production_rust_sources_never_set_webview2_user_data_folder_env() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        let mut violations = Vec::new();
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            let production_part = text.split("#[cfg(test)]").next().unwrap_or(&text);
            for (index, line) in production_part.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if code.contains("set_var")
                    && (code.contains("WEBVIEW2_USER_DATA_FOLDER")
                        || code.contains("WEBVIEW2_USER_DATA_FOLDER_ENV"))
                {
                    violations.push(format!("{}:{}", file.display(), index + 1));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "禁止在生产代码中设置 WEBVIEW2_USER_DATA_FOLDER 环境变量，发现违规: {violations:?}"
        );
    }
}

#[cfg(test)]
mod property_tests {
    use super::{parse, MIN_USABLE_PORT};
    use proptest::prelude::*;

    const VALID_INSTANCE: &str = "[A-Za-z0-9][A-Za-z0-9._-]{0,63}";

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn valid_instance_and_port_are_accepted(
            instance in VALID_INSTANCE,
            port in MIN_USABLE_PORT..=u16::MAX,
        ) {
            let text = serde_json::json!({
                "instance": instance,
                "devConsolePort": port,
            })
            .to_string();
            let config = parse(&text).map_err(TestCaseError::fail)?;
            prop_assert_eq!(config.instance(), Some(instance.as_str()));
            prop_assert_eq!(config.dev_console_port(), Some(port));
        }

        #[test]
        fn privileged_dev_console_ports_are_rejected(port in 0u16..MIN_USABLE_PORT) {
            let text = serde_json::json!({ "devConsolePort": port }).to_string();
            prop_assert!(parse(&text).is_err());
        }

        #[test]
        fn out_of_range_dev_console_ports_are_rejected(
            port in any::<i64>().prop_filter("outside u16 range", |value| *value < 0 || *value > u16::MAX as i64),
        ) {
            let text = serde_json::json!({ "devConsolePort": port }).to_string();
            prop_assert!(parse(&text).is_err());
        }

        #[test]
        fn instance_acceptance_matches_the_documented_character_rules(instance in ".{0,80}") {
            let trimmed = instance.trim();
            let mut chars = trimmed.chars();
            let valid = chars.next().is_some_and(|first| first.is_ascii_alphanumeric())
                && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
            let text = serde_json::json!({ "instance": instance }).to_string();
            prop_assert_eq!(parse(&text).is_ok(), valid);
        }

        #[test]
        fn data_dir_must_be_a_non_empty_absolute_path(raw in ".*") {
            let trimmed = raw.trim();
            let expected = !trimmed.is_empty() && std::path::Path::new(trimmed).is_absolute();
            let text = serde_json::json!({ "dataDir": raw }).to_string();
            prop_assert_eq!(parse(&text).is_ok(), expected);
        }

        #[test]
        fn unknown_fields_are_rejected(field in "[A-Za-z][A-Za-z0-9]{0,16}") {
            prop_assume!(
                ![
                    "instance",
                    "dataDir",
                    "devServerPort",
                    "devConsolePort",
                    "cdpPort",
                    "devConsoleCdpPort"
                ]
                .contains(&field.as_str())
            );
            let mut object = serde_json::Map::new();
            object.insert(field, serde_json::json!(1));
            let text = serde_json::Value::Object(object).to_string();
            prop_assert!(parse(&text).is_err());
        }

        #[test]
        fn arbitrary_text_never_panics(text in ".*") {
            let _ = parse(&text);
        }
    }

    #[test]
    fn zero_dev_server_port_is_rejected() {
        assert!(parse(r#"{ "devServerPort": 0 }"#).is_err());
        assert!(parse(r#"{ "devServerPort": 1024 }"#).is_ok());
    }
}
