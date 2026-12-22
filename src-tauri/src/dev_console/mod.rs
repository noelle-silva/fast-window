use std::path::PathBuf;

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::cli_control::config::ControlPortSource;
use crate::cli_control::CliControlStatusView;

pub(crate) const DEV_CONSOLE_WINDOW_LABEL: &str = "dev-console";
const DEV_CONSOLE_URL: &str = "index.html";

/// Dev 控制台独占一份 WebView2 环境。
///
/// WebView2 在同一个 user data folder 上只认一份浏览器参数：主窗口带着远程调试端口，
/// 新窗口若共用目录却参数不同，环境创建会失败。因此这里给它独立的 data directory
/// 与独立的调试端口，两边互不干扰。
#[cfg(any(windows, test))]
const DEV_CONSOLE_BASE_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
#[cfg(any(windows, test))]
const DEFAULT_DEV_CONSOLE_CDP_PORT: u16 = 10066;

#[cfg(any(windows, test))]
fn format_dev_console_browser_args(explicit_port: Option<u16>, is_isolated: bool) -> String {
    if let Some(port) = explicit_port {
        return format!("{DEV_CONSOLE_BASE_BROWSER_ARGS} --remote-debugging-port={port}");
    }
    if is_isolated {
        return DEV_CONSOLE_BASE_BROWSER_ARGS.to_string();
    }
    format!(
        "{DEV_CONSOLE_BASE_BROWSER_ARGS} --remote-debugging-port={DEFAULT_DEV_CONSOLE_CDP_PORT}"
    )
}

#[cfg(windows)]
fn dev_console_browser_args() -> String {
    let launch = crate::launch_config::current();
    format_dev_console_browser_args(launch.dev_console_cdp_port(), launch.instance().is_some())
}

#[tauri::command]
pub(crate) fn dev_console_open(app: AppHandle) -> Result<(), String> {
    crate::dev_profile::ensure_dev_profile()?;
    ensure_window(&app)
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevConsoleServerStatus {
    pub(crate) port: u16,
    pub(crate) listening: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[tauri::command]
pub(crate) fn dev_console_server_status(app: AppHandle) -> Option<DevConsoleServerStatus> {
    let view = crate::cli_control::current_status_view(&app);
    Some(DevConsoleServerStatus {
        port: view.active_port.unwrap_or(view.port),
        listening: view.listening,
        error: view.error,
    })
}

/// 端口配置视图：`port` 是当前生效的值，`activePort` 是本次实际监听的值。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DevConsolePortView {
    port: u16,
    active_port: Option<u16>,
    default_port: u16,
    source: ControlPortSource,
    /// 由启动配置指定时，面板展示的文件名（不含目录，避免泄漏本机路径）。
    launch_config_file: Option<String>,
}

impl DevConsolePortView {
    fn from_status(view: CliControlStatusView) -> Self {
        DevConsolePortView {
            port: view.port,
            active_port: view.active_port,
            default_port: view.default_port,
            source: view.port_source,
            launch_config_file: view.launch_config_file,
        }
    }
}

#[tauri::command]
pub(crate) fn dev_console_port_get(app: AppHandle) -> Result<DevConsolePortView, String> {
    crate::dev_profile::ensure_dev_profile()?;
    Ok(DevConsolePortView::from_status(
        crate::cli_control::current_status_view(&app),
    ))
}

#[tauri::command]
pub(crate) fn dev_console_port_set(app: AppHandle, port: u16) -> Result<DevConsolePortView, String> {
    crate::dev_profile::ensure_dev_profile()?;
    let view = crate::cli_control::cli_control_set_port(app, port)?;
    Ok(DevConsolePortView::from_status(view))
}

/// 启动阶段先把窗口建好并藏起来。
///
/// Windows 上 WebView2 的窗口创建要占用主线程消息泵；在命令调用栈里同步建窗会互相等待，
/// 命令永远不返回。放到 setup 阶段建（和主窗口同一时机），打开动作就只剩显示与聚焦。
pub(crate) fn prewarm_window(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(DEV_CONSOLE_WINDOW_LABEL).is_some() {
        return Ok(());
    }
    build_window(app).map(|_| ())
}

fn ensure_window(app: &AppHandle) -> Result<(), String> {
    let window = match app.get_webview_window(DEV_CONSOLE_WINDOW_LABEL) {
        Some(window) => window,
        None => build_window(app)?,
    };

    let _ = window.unminimize();
    window
        .show()
        .map_err(|error| format!("显示 Dev 控制台失败: {error}"))?;
    window
        .set_focus()
        .map_err(|error| format!("聚焦 Dev 控制台失败: {error}"))?;
    Ok(())
}

fn build_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    let builder = WebviewWindowBuilder::new(app, DEV_CONSOLE_WINDOW_LABEL, dev_console_url(app))
        .title("Fast Window-dev · 控制台")
        .inner_size(820.0, 620.0)
        .min_inner_size(560.0, 400.0)
        .resizable(true)
        .center()
        .visible(false)
        .focused(false);

    #[cfg(windows)]
    let builder = if crate::dev_profile::is_dev_profile() {
        builder
            .additional_browser_args(&dev_console_browser_args())
            .data_directory(dev_console_data_directory(app))
    } else {
        builder
    };

    let window = builder
        .build()
        .map_err(|error| format!("创建 Dev 控制台失败: {error}"))?;
    window
        .hide()
        .map_err(|error| format!("隐藏 Dev 控制台失败: {error}"))?;

    Ok(window)
}

/// 开发模式直接用配置里的 devUrl 拼页面地址。
///
/// `WebviewUrl::App` 在这种「同产物多窗口」场景下会把相对路径拼成不可导航的地址，
/// webview 停在 about:blank。显式取 devUrl 只替换路径，地址是确定的，
/// 生产构建没有 devUrl，才回落到产物内的相对页面。
fn dev_console_url(app: &AppHandle) -> WebviewUrl {
    match app.config().build.dev_url.clone() {
        Some(mut url) => {
            url.set_path("/index.html");
            WebviewUrl::External(url)
        }
        None => WebviewUrl::App(PathBuf::from(DEV_CONSOLE_URL)),
    }
}

#[cfg(windows)]
fn dev_console_data_directory(app: &AppHandle) -> PathBuf {
    let portable = crate::app_local_base_dir(app).join("webview2-dev-console");
    if std::fs::create_dir_all(&portable).is_ok() {
        return portable;
    }
    app.path()
        .app_data_dir()
        .map(|dir| dir.join("webview-dev-console"))
        .unwrap_or_else(|_| std::env::temp_dir().join("fast-window-dev-console-webview"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_instance_does_not_bind_hardcoded_cdp_port_10066() {
        let isolated = format_dev_console_browser_args(None, true);
        assert!(!isolated.contains("10066"));
        assert!(!isolated.contains("--remote-debugging-port"));

        let overridden = format_dev_console_browser_args(Some(20999), true);
        assert!(overridden.contains("--remote-debugging-port=20999"));

        let default_dev = format_dev_console_browser_args(None, false);
        assert!(default_dev.contains("--remote-debugging-port=10066"));
    }
}
