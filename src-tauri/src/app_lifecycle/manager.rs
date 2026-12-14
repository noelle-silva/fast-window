use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, BufReader};

use super::control_channel::{send_control_json, AppControlEndpoint};
use super::service_declaration;
use super::{ManagedAppChild, ManagedAppCommand, ManagedAppPipe};
use crate::app_installer::InstalledServiceApp;
use crate::service_platform::connect::ManagedRuntimeState;

const STOP_GRACE_TIMEOUT: Duration = Duration::from_millis(2_500);
const STOP_GRACE_POLL: Duration = Duration::from_millis(100);
const SERVICE_EXIT_POLL: Duration = Duration::from_millis(200);

static NEXT_INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_instance_seq() -> u64 {
    NEXT_INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(crate) struct AppLifecycleManager {
    processes: Mutex<HashMap<String, Arc<AppProcessEntry>>>,
}

impl AppLifecycleManager {
    /// 当前仍在运行的已登记应用 id。
    ///
    /// 这是「一键全停」唯一的目标来源：只认宿主自己拉起、且尚未退出的进程，
    /// 不向系统反查同名外部进程。
    pub(crate) fn running_app_ids(&self) -> Vec<String> {
        let Ok(guard) = self.processes.lock() else {
            eprintln!("[app-launcher] failed to lock process state while listing running apps");
            return Vec::new();
        };

        guard
            .iter()
            .filter_map(|(id, entry)| match entry_is_running(entry) {
                Ok(true) => Some(id.clone()),
                Ok(false) => None,
                Err(error) => {
                    eprintln!("[app-launcher] failed to read exit status for {id}: {error}");
                    None
                }
            })
            .collect()
    }

    /// 供平台服务连接协调即时读取当前受管进程与控制通道状态（零等待、零轮询、零唤醒）。
    ///
    /// 必须同时核验受管进程启动时的可执行文件路径与当前注册目标路径一致：
    /// 若同一 appId 下仍在运行的旧进程属于另一份程序，按目标未运行处理，绝不向旧进程索取连接。
    pub(crate) fn inspect_service_runtime(
        &self,
        app_id: &str,
        expected_exe_path: &Path,
    ) -> Result<ManagedRuntimeState, String> {
        let id = normalize_app_id(app_id)?;
        let entry = self
            .processes
            .lock()
            .map_err(|_| "进程状态锁定失败".to_string())?
            .get(&id)
            .cloned();
        let Some(entry) = entry else {
            return Ok(ManagedRuntimeState::NotRunning);
        };
        if !entry_is_running(&entry)? {
            return Ok(ManagedRuntimeState::NotRunning);
        }
        if !same_executable_path(&entry.exe_path, expected_exe_path) {
            return Ok(ManagedRuntimeState::PathMismatch);
        }
        inspect_entry_service_runtime(&entry)
    }

    /// 校验 `instance_seq` 对应的受管实例是否仍为当前存活实例且与注册目标路径一致。
    pub(crate) fn is_instance_current(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
    ) -> Result<bool, String> {
        let id = normalize_app_id(app_id)?;
        let entry = self
            .processes
            .lock()
            .map_err(|_| "进程状态锁定失败".to_string())?
            .get(&id)
            .cloned();
        let Some(entry) = entry else {
            return Ok(false);
        };
        if entry.instance_seq != instance_seq
            || !same_executable_path(&entry.exe_path, expected_exe_path)
        {
            return Ok(false);
        }
        entry_is_running(&entry)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppColdStartPolicy {
    Allow,
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AppLaunchOutcome {
    Activated,
    SkippedColdStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AppRuntimePhase {
    Starting,
    Ready,
    Failed,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RegisteredAppLaunchConfig {
    pub(crate) id: String,
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) display_mode: Option<String>,
    #[serde(default)]
    pub(crate) window_width: Option<u32>,
    #[serde(default)]
    pub(crate) window_height: Option<u32>,
    #[serde(default)]
    pub(crate) window_x: Option<i32>,
    #[serde(default)]
    pub(crate) window_y: Option<i32>,
    #[serde(default)]
    pub(crate) auto_start: bool,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppLaunchOptions {
    #[serde(default)]
    pub(crate) extra_envs: Vec<(String, String)>,
}

impl AppLaunchOptions {
    fn env_vars(&self) -> Vec<(String, String)> {
        self.extra_envs.clone()
    }
}

#[derive(Clone)]
enum AppControlChannelState {
    Starting,
    Ready(AppControlEndpoint),
    NotReady,
}

impl AppControlChannelState {
    fn endpoint(&self) -> Option<AppControlEndpoint> {
        match self {
            Self::Ready(endpoint) => Some(endpoint.clone()),
            Self::Starting | Self::NotReady => None,
        }
    }
}

struct AppProcessEntry {
    instance_seq: u64,
    exe_path: PathBuf,
    pid: u32,
    started_at_ms: u64,
    child: Mutex<Option<ManagedAppChild>>,
    exit_code: Mutex<Option<i32>>,
    control: Mutex<AppControlChannelState>,
    service_phase: Mutex<Option<AppRuntimePhase>>,
}

enum AppRuntimeMessage {
    ControlReady(AppControlEndpoint),
    WindowBounds(crate::app_registry::AppWindowBounds),
    Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppStopMode {
    Graceful,
    Force,
}

type AppStopOutcome = Result<AppStopResult, String>;

impl Drop for AppLifecycleManager {
    fn drop(&mut self) {
        let entries: Vec<Arc<AppProcessEntry>> = self
            .processes
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        for entry in entries {
            if let Ok(mut child) = entry.child.try_lock() {
                if let Some(ch) = child.as_mut() {
                    let _ = ch.start_kill();
                }
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_millis(0))
        .as_millis() as u64
}

fn normalize_app_id(app_id: impl AsRef<str>) -> Result<String, String> {
    let id = app_id.as_ref().trim().to_string();
    if id.is_empty() {
        return Err("appId 不能为空".to_string());
    }
    if id.len() > 128 || id.contains(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        return Err("appId 不合法".to_string());
    }
    Ok(id)
}

fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        return stripped.to_string();
    }
    raw.to_string()
}

fn normalize_executable_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let resolved =
        std::fs::canonicalize(Path::new(trimmed)).unwrap_or_else(|_| PathBuf::from(trimmed));
    let cleaned = strip_windows_verbatim_prefix(&resolved.to_string_lossy());
    #[cfg(target_os = "windows")]
    let normalized_sep = cleaned.replace('/', r"\");
    #[cfg(not(target_os = "windows"))]
    let normalized_sep = cleaned;

    let mut prefix_or_root = Vec::new();
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    for comp in Path::new(&normalized_sep).components() {
        match comp {
            std::path::Component::Prefix(prefix) => {
                prefix_or_root.push(prefix.as_os_str().to_os_string());
            }
            std::path::Component::RootDir => {
                prefix_or_root.push(comp.as_os_str().to_os_string());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let _ = stack.pop();
            }
            std::path::Component::Normal(part) => stack.push(part.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    for part in prefix_or_root {
        out.push(part);
    }
    for part in stack {
        out.push(part);
    }
    let text = out.to_string_lossy().to_string();
    #[cfg(target_os = "windows")]
    {
        text.to_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        text
    }
}

pub(crate) fn canonical_or_normalized_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 比较两份可执行文件路径是否指向同一程序目标（兼容真实路径规范化、Windows 大小写、斜杠及已移动旧文件回退）。
pub(crate) fn same_executable_path(a: &Path, b: &Path) -> bool {
    let key_a = normalize_executable_path_key(a);
    let key_b = normalize_executable_path_key(b);
    !key_a.is_empty() && key_a == key_b
}

fn app_executable_path(exe_path: String) -> Result<PathBuf, String> {
    let raw = exe_path.trim();
    if raw.is_empty() {
        return Err("应用文件路径不能为空".to_string());
    }

    let path = PathBuf::from(raw);
    if !path.is_file() {
        return Err(format!("应用文件不存在: {}", path.display()));
    }
    Ok(path)
}

fn app_executable_dir(exe_path: String) -> Result<PathBuf, String> {
    let path = app_executable_path(exe_path)?;
    let Some(dir) = path.parent() else {
        return Err("应用文件没有所在目录".to_string());
    };
    if !dir.is_dir() {
        return Err(format!("应用目录不存在: {}", dir.display()));
    }
    Ok(dir.to_path_buf())
}

fn launch_action(args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--fw-action" && i + 1 < args.len() {
            let action = args[i + 1].trim();
            if matches!(action, "toggle" | "show" | "hide" | "close") {
                return action.to_string();
            }
        }
        i += 1;
    }
    "show".to_string()
}

fn launch_command(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--fw-command" && i + 1 < args.len() {
            let command = args[i + 1].trim();
            if !command.is_empty() && !command.starts_with("--") {
                return Some(command.to_string());
            }
        }
        i += 1;
    }
    None
}

fn launch_display_mode(args: &[String]) -> String {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--fw-mode" && i + 1 < args.len() {
            let mode = args[i + 1].trim();
            if matches!(mode, "default" | "window" | "top") {
                return mode.to_string();
            }
        }
        i += 1;
    }
    "default".to_string()
}

pub(crate) fn build_registered_app_launch_args(
    app: &RegisteredAppLaunchConfig,
    action: &str,
    command: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--fw-launched".to_string(),
        "--fw-action".to_string(),
        if matches!(action, "toggle" | "show" | "hide" | "close") {
            action.to_string()
        } else {
            "show".to_string()
        },
    ];

    let mode = app
        .display_mode
        .as_deref()
        .filter(|mode| matches!(*mode, "default" | "window" | "top"))
        .unwrap_or("default");
    args.push("--fw-mode".to_string());
    args.push(mode.to_string());

    if let Some(width) = app.window_width {
        args.push("--fw-width".to_string());
        args.push(width.to_string());
    }
    if let Some(height) = app.window_height {
        args.push("--fw-height".to_string());
        args.push(height.to_string());
    }
    if let Some(x) = app.window_x {
        args.push("--fw-x".to_string());
        args.push(x.to_string());
    }
    if let Some(y) = app.window_y {
        args.push("--fw-y".to_string());
        args.push(y.to_string());
    }

    if let Some(command) = command.map(str::trim).filter(|command| !command.is_empty()) {
        args.push("--fw-command".to_string());
        args.push(command.to_string());
    }

    args
}

fn action_for_running_instance(action: &str) -> &'static str {
    match action {
        "hide" => "hide",
        "close" => "close",
        "toggle" => "toggle",
        _ => "show",
    }
}

fn running_instance_action(
    action: &str,
    display_mode: &str,
    is_foreground: Option<bool>,
) -> &'static str {
    let action = action_for_running_instance(action);
    if action == "toggle" && display_mode == "window" {
        match is_foreground {
            Some(true) => return "hide",
            Some(false) => return "show",
            None => return "toggle",
        }
    }
    action
}

#[cfg(target_os = "windows")]
fn process_has_foreground_window(pid: u32) -> Option<bool> {
    if pid == 0 {
        return None;
    }

    unsafe {
        let hwnd = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }

        let mut foreground_pid = 0u32;
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            hwnd,
            Some(&mut foreground_pid),
        );
        if foreground_pid == 0 {
            return None;
        }
        Some(foreground_pid == pid)
    }
}

#[cfg(not(target_os = "windows"))]
fn process_has_foreground_window(_pid: u32) -> Option<bool> {
    None
}

#[cfg(target_os = "windows")]
fn allow_foreground_for_process(pid: u32) {
    if pid == 0 {
        return;
    }

    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
    }
}

#[cfg(not(target_os = "windows"))]
fn allow_foreground_for_process(_pid: u32) {}

fn should_allow_foreground(action: &str) -> bool {
    matches!(action, "show" | "toggle")
}

fn entry_exit_code(entry: &AppProcessEntry) -> Result<Option<i32>, String> {
    entry
        .exit_code
        .lock()
        .map(|code| *code)
        .map_err(|_| "应用退出状态锁定失败".to_string())
}

fn entry_service_phase(entry: &AppProcessEntry) -> Result<Option<AppRuntimePhase>, String> {
    entry
        .service_phase
        .lock()
        .map(|phase| *phase)
        .map_err(|_| "应用运行阶段锁定失败".to_string())
}

fn set_service_phase(entry: &AppProcessEntry, phase: AppRuntimePhase) {
    if let Ok(mut guard) = entry.service_phase.lock() {
        *guard = Some(phase);
    }
}

fn refresh_entry_exit_status(entry: &AppProcessEntry) -> Result<Option<i32>, String> {
    if let Some(code) = entry_exit_code(entry)? {
        return Ok(Some(code));
    }
    let observed = {
        let mut guard = entry
            .child
            .lock()
            .map_err(|_| "应用进程句柄锁定失败".to_string())?;
        if let Some(child) = guard.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let code = status.code().unwrap_or(-1);
                    let _ = guard.take();
                    Some(code)
                }
                Ok(None) => None,
                Err(_) => {
                    let _ = guard.take();
                    Some(-1)
                }
            }
        } else {
            None
        }
    };
    if let Some(code) = observed {
        if let Ok(mut exit_guard) = entry.exit_code.lock() {
            *exit_guard = Some(code);
        }
        return Ok(Some(code));
    }
    entry_exit_code(entry)
}

fn entry_is_running(entry: &AppProcessEntry) -> Result<bool, String> {
    if entry_service_phase(entry)? == Some(AppRuntimePhase::Failed) {
        return Ok(false);
    }
    refresh_entry_exit_status(entry).map(|code| code.is_none())
}

fn inspect_entry_service_runtime(entry: &AppProcessEntry) -> Result<ManagedRuntimeState, String> {
    if !entry_is_running(entry)? {
        return Ok(ManagedRuntimeState::NotRunning);
    }
    if let Some(phase) = entry_service_phase(entry)? {
        return Ok(match phase {
            AppRuntimePhase::Starting => ManagedRuntimeState::Starting,
            AppRuntimePhase::Ready => {
                let control = entry
                    .control
                    .lock()
                    .map_err(|_| "应用控制状态锁定失败".to_string())?
                    .clone();
                match control {
                    AppControlChannelState::Ready(endpoint) => ManagedRuntimeState::ControlReady {
                        instance_seq: entry.instance_seq,
                        endpoint,
                    },
                    AppControlChannelState::Starting | AppControlChannelState::NotReady => {
                        ManagedRuntimeState::ControlNotReady
                    }
                }
            }
            AppRuntimePhase::Failed => ManagedRuntimeState::NotRunning,
        });
    }

    let control = entry
        .control
        .lock()
        .map_err(|_| "应用控制状态锁定失败".to_string())?
        .clone();
    Ok(match control {
        AppControlChannelState::Starting => ManagedRuntimeState::Starting,
        AppControlChannelState::NotReady => ManagedRuntimeState::ControlNotReady,
        AppControlChannelState::Ready(endpoint) => ManagedRuntimeState::ControlReady {
            instance_seq: entry.instance_seq,
            endpoint,
        },
    })
}

/// 统一组装受管子应用环境变量：所有受管启动路径均无差别注入当前宿主的平台服务连接信息。
fn merge_managed_app_envs(
    mut base_envs: Vec<(String, String)>,
    extra_envs: Vec<(String, String)>,
    host_service_envs: Vec<(String, String)>,
) -> Vec<(String, String)> {
    base_envs.extend(extra_envs);
    base_envs.extend(host_service_envs);
    base_envs
}

fn registered_app_is_service(app_handle: &AppHandle, app_id: &str) -> bool {
    match crate::app_registry::load_registered_app_record(app_handle, app_id) {
        Ok(Some(record)) => {
            record
                .get("appKind")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                == Some("service-app")
        }
        // 注册记录读取失败时保持窗口应用既有启动行为
        Ok(None) | Err(_) => false,
    }
}

fn service_app_for_launch(
    app_handle: &AppHandle,
    app_id: &str,
    exe_path: &str,
) -> Result<Option<InstalledServiceApp>, String> {
    if !registered_app_is_service(app_handle, app_id) {
        return Ok(None);
    }
    let path = app_executable_path(exe_path.to_string())?;
    let app = crate::app_installer::resolve_installed_service_app(&path)?
        .ok_or_else(|| "服务类应用缺少服务声明（fw-app.json 的 service 段）".to_string())?;
    Ok(Some(app))
}

async fn wait_control_endpoint(entry: &Arc<AppProcessEntry>) -> Result<AppControlEndpoint, String> {
    for _ in 0..60 {
        if let Some(endpoint) = entry
            .control
            .lock()
            .map_err(|_| "应用控制状态锁定失败".to_string())?
            .endpoint()
        {
            return Ok(endpoint);
        }

        if refresh_entry_exit_status(entry)?.is_some() {
            return Err("应用已退出".to_string());
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    Err("应用控制通道尚未就绪".to_string())
}

fn send_control_action(
    endpoint: AppControlEndpoint,
    action: String,
    command: Option<String>,
) -> Result<serde_json::Value, String> {
    let mut body_value = serde_json::json!({ "action": action });
    if let Some(command) = command {
        body_value["command"] = serde_json::Value::String(command);
    }
    send_control_json(endpoint, body_value)
}

async fn send_control_action_async(
    entry: Arc<AppProcessEntry>,
    action: String,
    command: Option<String>,
) -> Result<(), String> {
    let endpoint = wait_control_endpoint(&entry).await?;

    tokio::task::spawn_blocking(move || send_control_action(endpoint, action, command))
        .await
        .map_err(|e| format!("应用控制任务失败: {e}"))??;
    Ok(())
}

async fn wait_for_process_exit(
    entry: &Arc<AppProcessEntry>,
    timeout: Duration,
) -> Result<bool, String> {
    let start = tokio::time::Instant::now();
    while start.elapsed() < timeout {
        if refresh_entry_exit_status(entry)?.is_some() {
            return Ok(true);
        }
        let has_no_child = entry
            .child
            .lock()
            .map_err(|_| "应用进程句柄锁定失败".to_string())?
            .is_none();
        if has_no_child {
            return Ok(true);
        }
        tokio::time::sleep(STOP_GRACE_POLL).await;
    }
    Ok(false)
}

async fn kill_process_entry(entry: &Arc<AppProcessEntry>) -> Result<bool, String> {
    let mut g = entry
        .child
        .lock()
        .map_err(|_| "应用进程句柄锁定失败".to_string())?;
    if let Some(ch) = g.as_mut() {
        ch.start_kill()?;
        let _ = g.take();
        return Ok(true);
    }
    Ok(false)
}

fn spawn_process_reaper(entry: Arc<AppProcessEntry>) {
    tauri::async_runtime::spawn(async move {
        loop {
            let done = {
                let Ok(mut g) = entry.child.lock() else {
                    return;
                };
                if let Some(ch) = g.as_mut() {
                    match ch.try_wait() {
                        Ok(Some(st)) => {
                            let code = st.code().unwrap_or(-1);
                            let _ = g.take();
                            if let Ok(mut exit) = entry.exit_code.lock() {
                                *exit = Some(code);
                            }
                            true
                        }
                        Ok(None) => false,
                        Err(_) => {
                            let _ = g.take();
                            if let Ok(mut exit) = entry.exit_code.lock() {
                                *exit = Some(-1);
                            }
                            true
                        }
                    }
                } else {
                    true
                }
            };
            if done {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    });
}

fn runtime_message_from_stdout_line(line: &str) -> AppRuntimeMessage {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return AppRuntimeMessage::Ignore;
    };
    match value.get("type").and_then(|v| v.as_str()) {
        Some("fw-app-control-ready") => control_from_stdout_value(&value)
            .map(AppRuntimeMessage::ControlReady)
            .unwrap_or(AppRuntimeMessage::Ignore),
        Some("fw-app-window-bounds") => value
            .get("windowBounds")
            .and_then(crate::app_registry::AppWindowBounds::from_value)
            .map(AppRuntimeMessage::WindowBounds)
            .unwrap_or(AppRuntimeMessage::Ignore),
        Some("fw-app-commands") => AppRuntimeMessage::Ignore,
        _ => AppRuntimeMessage::Ignore,
    }
}

fn control_from_stdout_value(value: &serde_json::Value) -> Option<AppControlEndpoint> {
    if value.get("type").and_then(|v| v.as_str()) != Some("fw-app-control-ready") {
        return None;
    }
    let control = value.get("control")?;
    let url = control
        .get("url")
        .and_then(|v| v.as_str())?
        .trim()
        .to_string();
    let token = control
        .get("token")
        .and_then(|v| v.as_str())?
        .trim()
        .to_string();
    if url.is_empty() || token.is_empty() {
        return None;
    }
    Some(AppControlEndpoint { url, token })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppStatusResult {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<AppRuntimePhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AppStopMethod {
    AlreadyStopped,
    Graceful,
    Killed,
    Terminated,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppStopResult {
    pub(crate) stopped: bool,
    pub(crate) method: AppStopMethod,
}

impl AppStopResult {
    fn already_stopped() -> Self {
        Self {
            stopped: false,
            method: AppStopMethod::AlreadyStopped,
        }
    }

    fn graceful() -> Self {
        Self {
            stopped: true,
            method: AppStopMethod::Graceful,
        }
    }

    fn killed() -> Self {
        Self {
            stopped: true,
            method: AppStopMethod::Killed,
        }
    }

    fn terminated() -> Self {
        Self {
            stopped: true,
            method: AppStopMethod::Terminated,
        }
    }
}

impl AppStatusResult {
    fn stopped() -> Self {
        Self {
            running: false,
            phase: None,
            pid: None,
            started_at: None,
            exit_code: None,
        }
    }
}

fn running_entry(
    state: &Arc<AppLifecycleManager>,
    app_id: &str,
) -> Result<Option<Arc<AppProcessEntry>>, String> {
    let entry = state
        .processes
        .lock()
        .map_err(|_| "进程状态锁定失败".to_string())?
        .get(app_id)
        .cloned();
    match entry {
        Some(entry) if entry_is_running(&entry)? => Ok(Some(entry)),
        _ => Ok(None),
    }
}

fn running_path_mismatch_error(
    app_id: &str,
    running_exe_path: &Path,
    target_exe_path: &Path,
) -> String {
    let running_display = strip_windows_verbatim_prefix(&running_exe_path.to_string_lossy());
    let target_display = strip_windows_verbatim_prefix(&target_exe_path.to_string_lossy());
    format!(
        "应用 {app_id} 当前正在运行旧程序（{running_display}），与已注册目标路径（{target_display}）不一致；请先手动停止或重启该应用",
    )
}

enum RunningEntryTargetMatch {
    NotRunning,
    SameExecutable(Arc<AppProcessEntry>),
}

/// 核验同 appId 下当前受管运行实例与目标可执行文件路径是否一致。
///
/// 路径不一致时只返回明确冲突错误，绝不擅自关闭或终止正在运行的旧进程，
/// 交由用户显式决定停止、强制停止或重启。
fn resolve_running_entry_for_target(
    state: &Arc<AppLifecycleManager>,
    app_id: &str,
    target_exe_path: &Path,
) -> Result<RunningEntryTargetMatch, String> {
    let Some(entry) = running_entry(state, app_id)? else {
        return Ok(RunningEntryTargetMatch::NotRunning);
    };
    if same_executable_path(&entry.exe_path, target_exe_path) {
        return Ok(RunningEntryTargetMatch::SameExecutable(entry));
    }
    Err(running_path_mismatch_error(
        app_id,
        &entry.exe_path,
        target_exe_path,
    ))
}

async fn launch_service_app(
    state: &Arc<AppLifecycleManager>,
    app_id: String,
    service_app: InstalledServiceApp,
    cold_start_policy: AppColdStartPolicy,
    launch_options: AppLaunchOptions,
) -> Result<AppLaunchOutcome, String> {
    let path = service_app.executable_path;
    match resolve_running_entry_for_target(state, &app_id, &path)? {
        RunningEntryTargetMatch::SameExecutable(_) => {
            return if cold_start_policy == AppColdStartPolicy::Skip {
                Ok(AppLaunchOutcome::Activated)
            } else {
                Err("应用已在运行".to_string())
            };
        }
        RunningEntryTargetMatch::NotRunning => {
            if cold_start_policy == AppColdStartPolicy::Skip {
                return Ok(AppLaunchOutcome::SkippedColdStart);
            }
        }
    }

    let declaration = service_app.declaration;
    let envs = merge_managed_app_envs(
        declaration.environment.clone(),
        launch_options.env_vars(),
        crate::service_platform::host_service_env_vars(),
    );

    let command = ManagedAppCommand::new(&path)
        .args(declaration.args.clone())
        .stdout(ManagedAppPipe::Piped)
        .stderr(ManagedAppPipe::Piped)
        .envs(envs);
    let mut child = ManagedAppChild::spawn(command)?;
    let pid = child.id();
    let (Some(stdout), Some(stderr)) = (child.stdout(), child.stderr()) else {
        let _ = child.start_kill();
        return Err("服务应用输出管道不可用".to_string());
    };
    let started_at_ms = now_ms();

    let entry = Arc::new(AppProcessEntry {
        instance_seq: next_instance_seq(),
        exe_path: canonical_or_normalized_path(&path),
        pid,
        started_at_ms,
        child: Mutex::new(Some(child)),
        exit_code: Mutex::new(None),
        control: Mutex::new(AppControlChannelState::NotReady),
        service_phase: Mutex::new(Some(AppRuntimePhase::Starting)),
    });

    spawn_service_readiness_watcher(
        entry.clone(),
        app_id.clone(),
        stdout,
        stderr,
        declaration.ready_match,
        declaration.ready_timeout,
    );
    spawn_process_reaper(entry.clone());

    if let Ok(mut g) = state.processes.lock() {
        g.insert(app_id, entry);
    }

    Ok(AppLaunchOutcome::Activated)
}

fn spawn_service_readiness_watcher(
    entry: Arc<AppProcessEntry>,
    app_id: String,
    stdout: tokio::process::ChildStdout,
    stderr: tokio::process::ChildStdout,
    ready_match: String,
    ready_timeout: Duration,
) {
    spawn_service_log_drain(entry.clone(), stdout, ready_match.clone());
    spawn_service_log_drain(entry.clone(), stderr, ready_match);
    spawn_service_readiness_watchdog(entry, app_id, ready_timeout);
}

/// 持续排空服务日志流（stdout/stderr）：命中 ready.match 即标记就绪；
/// 排空本身也是防止服务在管道写满后阻塞的必要动作。
fn spawn_service_log_drain(
    entry: Arc<AppProcessEntry>,
    stream: tokio::process::ChildStdout,
    ready_match: String,
) {
    tauri::async_runtime::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if matches!(
                entry_service_phase(&entry),
                Ok(Some(AppRuntimePhase::Starting))
            ) && service_declaration::is_ready_line(&line, &ready_match)
            {
                set_service_phase(&entry, AppRuntimePhase::Ready);
            }
        }
    });
}

/// 就绪看门狗：进程在就绪前退出或超过 ready.timeoutSeconds 仍未就绪 → 标记失败；
/// 超时同时结束进程。
fn spawn_service_readiness_watchdog(
    entry: Arc<AppProcessEntry>,
    app_id: String,
    ready_timeout: Duration,
) {
    tauri::async_runtime::spawn(async move {
        let deadline = tokio::time::Instant::now() + ready_timeout;
        loop {
            if !matches!(
                entry_service_phase(&entry),
                Ok(Some(AppRuntimePhase::Starting))
            ) {
                return;
            }
            if matches!(entry_exit_code(&entry), Ok(Some(_))) {
                set_service_phase(&entry, AppRuntimePhase::Failed);
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                set_service_phase(&entry, AppRuntimePhase::Failed);
                if let Err(error) = kill_process_entry(&entry).await {
                    eprintln!("[app-launcher] failed to stop service {app_id} after ready timeout: {error}");
                }
                return;
            }
            tokio::time::sleep(SERVICE_EXIT_POLL).await;
        }
    });
}

pub(crate) async fn ensure_app_control_endpoint(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app: &RegisteredAppLaunchConfig,
    launch_options: AppLaunchOptions,
) -> Result<AppControlEndpoint, String> {
    let id = normalize_app_id(&app.id)?;
    let expected_exe_path = Path::new(app.path.trim());
    match resolve_running_entry_for_target(&state, &id, expected_exe_path)? {
        RunningEntryTargetMatch::SameExecutable(entry) => {
            return wait_control_endpoint(&entry).await;
        }
        RunningEntryTargetMatch::NotRunning => {}
    }

    let args = build_registered_app_launch_args(app, "hide", None);
    app_launch_inner_with_cold_start_policy_and_options(
        app_handle,
        state.clone(),
        id.clone(),
        app.path.clone(),
        args,
        AppColdStartPolicy::Allow,
        launch_options,
    )
    .await?;

    let entry = running_entry(&state, &id)?
        .filter(|entry| same_executable_path(&entry.exe_path, expected_exe_path))
        .ok_or_else(|| "应用唤醒后未进入运行状态".to_string())?;
    wait_control_endpoint(&entry).await
}

pub(crate) async fn running_app_control_endpoint(
    state: Arc<AppLifecycleManager>,
    app_id: &str,
    expected_exe_path: &Path,
) -> Result<Option<AppControlEndpoint>, String> {
    let id = normalize_app_id(app_id)?;
    match resolve_running_entry_for_target(&state, &id, expected_exe_path)? {
        RunningEntryTargetMatch::SameExecutable(entry) => {
            wait_control_endpoint(&entry).await.map(Some)
        }
        RunningEntryTargetMatch::NotRunning => Ok(None),
    }
}

#[tauri::command]
pub(crate) async fn app_launch(
    app_handle: AppHandle,
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_id: String,
    exe_path: String,
    args: Vec<String>,
    options: Option<AppLaunchOptions>,
) -> Result<(), String> {
    app_launch_inner_with_options(
        app_handle,
        state.inner().clone(),
        app_id,
        exe_path,
        args,
        options.unwrap_or_default(),
    )
    .await
}

#[tauri::command]
pub(crate) async fn app_restart(
    app_handle: AppHandle,
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_id: String,
    exe_path: String,
    args: Vec<String>,
    options: Option<AppLaunchOptions>,
) -> Result<AppStopResult, String> {
    let id = normalize_app_id(app_id)?;
    let path = app_executable_path(exe_path)?;
    let stop_result = app_stop_with_mode(state.inner(), id.clone(), AppStopMode::Graceful).await?;

    app_launch_inner_with_options(
        app_handle,
        state.inner().clone(),
        id,
        path.to_string_lossy().to_string(),
        args,
        options.unwrap_or_default(),
    )
    .await?;

    Ok(stop_result)
}

#[tauri::command]
pub(crate) fn app_open_folder(exe_path: String) -> Result<(), String> {
    let dir = app_executable_dir(exe_path)?;
    crate::workspace::open_absolute_existing_dir(&dir)
}

pub(crate) async fn app_launch_inner_with_options(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app_id: String,
    exe_path: String,
    args: Vec<String>,
    launch_options: AppLaunchOptions,
) -> Result<(), String> {
    app_launch_inner_with_cold_start_policy_and_options(
        app_handle,
        state,
        app_id,
        exe_path,
        args,
        AppColdStartPolicy::Allow,
        launch_options,
    )
    .await
    .map(|_| ())
}

pub(crate) async fn app_launch_inner_with_cold_start_policy(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app_id: String,
    exe_path: String,
    args: Vec<String>,
    cold_start_policy: AppColdStartPolicy,
) -> Result<AppLaunchOutcome, String> {
    app_launch_inner_with_cold_start_policy_and_options(
        app_handle,
        state,
        app_id,
        exe_path,
        args,
        cold_start_policy,
        AppLaunchOptions::default(),
    )
    .await
}

pub(crate) async fn app_launch_inner_with_cold_start_policy_and_options(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app_id: String,
    exe_path: String,
    args: Vec<String>,
    cold_start_policy: AppColdStartPolicy,
    launch_options: AppLaunchOptions,
) -> Result<AppLaunchOutcome, String> {
    let id = normalize_app_id(app_id)?;
    let requested_path = Path::new(exe_path.trim());

    // 先统一核验当前受管进程与目标路径是否冲突（覆盖桌面应用、服务类应用及跨类型切换）：
    // 普通启动、快捷键启动（含 runningOnly）与快捷命令绝不擅自关闭或强杀仍在运行的旧程序。
    let _ = resolve_running_entry_for_target(&state, &id, requested_path)?;

    if let Some(service_app) = service_app_for_launch(&app_handle, &id, &exe_path)? {
        return launch_service_app(
            &state,
            id,
            service_app,
            cold_start_policy,
            launch_options,
        )
        .await;
    }

    // 以下为窗口应用既有启动路径
    match resolve_running_entry_for_target(&state, &id, requested_path)? {
        RunningEntryTargetMatch::SameExecutable(entry) => {
            let requested_action = launch_action(&args);
            let display_mode = launch_display_mode(&args);
            let action = running_instance_action(
                &requested_action,
                &display_mode,
                process_has_foreground_window(entry.pid),
            )
            .to_string();
            let command = launch_command(&args);
            if should_allow_foreground(&action) {
                allow_foreground_for_process(entry.pid);
            }
            send_control_action_async(entry, action, command).await?;
            return Ok(AppLaunchOutcome::Activated);
        }
        RunningEntryTargetMatch::NotRunning => {
            if cold_start_policy == AppColdStartPolicy::Skip {
                return Ok(AppLaunchOutcome::SkippedColdStart);
            }
        }
    }

    let path = app_executable_path(exe_path)?;

    let action = launch_action(&args);
    let envs = merge_managed_app_envs(
        Vec::new(),
        launch_options.env_vars(),
        crate::service_platform::host_service_env_vars(),
    );
    let command = ManagedAppCommand::new(&path)
        .args(args)
        .stdout(ManagedAppPipe::Piped)
        .envs(envs);
    let mut child = ManagedAppChild::spawn(command)?;
    let pid = child.id();
    if should_allow_foreground(&action) {
        allow_foreground_for_process(pid);
    }
    let started_at_ms = now_ms();
    let stdout = child.stdout();
    let initial_control = if stdout.is_some() {
        AppControlChannelState::Starting
    } else {
        AppControlChannelState::NotReady
    };

    let entry = Arc::new(AppProcessEntry {
        instance_seq: next_instance_seq(),
        exe_path: canonical_or_normalized_path(&path),
        pid,
        started_at_ms,
        child: Mutex::new(Some(child)),
        exit_code: Mutex::new(None),
        control: Mutex::new(initial_control),
        service_phase: Mutex::new(None),
    });

    if let Some(stdout) = stdout {
        let entry_stdout = entry.clone();
        let app_stdout = app_handle.clone();
        let id_stdout = id.clone();
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match runtime_message_from_stdout_line(&line) {
                    AppRuntimeMessage::ControlReady(endpoint) => {
                        if let Ok(mut g) = entry_stdout.control.lock() {
                            *g = AppControlChannelState::Ready(endpoint);
                        }
                    }
                    AppRuntimeMessage::WindowBounds(bounds) => {
                        if let Ok(mut g) = entry_stdout.control.lock() {
                            if matches!(*g, AppControlChannelState::Starting) {
                                *g = AppControlChannelState::NotReady;
                            }
                        }
                        if let Err(error) = crate::app_registry::persist_app_window_bounds(
                            &app_stdout,
                            &id_stdout,
                            bounds,
                        ) {
                            eprintln!("[app-launcher] failed to persist window bounds for {id_stdout}: {error}");
                        }
                    }
                    AppRuntimeMessage::Ignore => {}
                }
            }
            if let Ok(mut g) = entry_stdout.control.lock() {
                if matches!(*g, AppControlChannelState::Starting) {
                    *g = AppControlChannelState::NotReady;
                }
            }
        });
    }

    // spawn reaper
    spawn_process_reaper(entry.clone());

    if let Ok(mut g) = state.processes.lock() {
        g.insert(id, entry);
    }

    Ok(AppLaunchOutcome::Activated)
}

#[tauri::command]
pub(crate) async fn app_stop(
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_id: String,
) -> Result<AppStopResult, String> {
    app_stop_with_mode(state.inner(), app_id, AppStopMode::Graceful).await
}

#[tauri::command]
pub(crate) async fn app_force_stop(
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_id: String,
) -> Result<AppStopResult, String> {
    app_stop_with_mode(state.inner(), app_id, AppStopMode::Force).await
}

pub(crate) async fn app_stop_with_mode(
    state: &Arc<AppLifecycleManager>,
    app_id: String,
    mode: AppStopMode,
) -> Result<AppStopResult, String> {
    let id = normalize_app_id(&app_id)?;

    let entry = state
        .processes
        .lock()
        .map_err(|_| "进程状态锁定失败".to_string())?
        .get(&id)
        .cloned();

    let Some(entry) = entry else {
        return Ok(AppStopResult::already_stopped());
    };

    let result = if entry_service_phase(&entry)?.is_some() {
        // 服务类应用没有控制通道，停止即结束进程
        if kill_process_entry(&entry).await? {
            AppStopResult::terminated()
        } else {
            AppStopResult::already_stopped()
        }
    } else {
        match mode {
            AppStopMode::Graceful => {
                let _ = send_control_action_async(entry.clone(), "close".to_string(), None).await;
                if wait_for_process_exit(&entry, STOP_GRACE_TIMEOUT).await? {
                    AppStopResult::graceful()
                } else if kill_process_entry(&entry).await? {
                    AppStopResult::killed()
                } else {
                    AppStopResult::already_stopped()
                }
            }
            AppStopMode::Force => {
                if kill_process_entry(&entry).await? {
                    AppStopResult::killed()
                } else {
                    AppStopResult::already_stopped()
                }
            }
        }
    };

    if let Ok(mut g) = state.processes.lock() {
        if g.get(&id).is_some_and(|current| Arc::ptr_eq(current, &entry)) {
            g.remove(&id);
        }
    }

    Ok(result)
}

pub(crate) async fn stop_registered_app_for_update(
    state: &Arc<AppLifecycleManager>,
    app_id: &str,
) -> Result<AppStopResult, String> {
    app_stop_with_mode(state, app_id.to_string(), AppStopMode::Graceful).await
}

pub(crate) async fn stop_all_running_apps(
    state: &Arc<AppLifecycleManager>,
) -> Vec<(String, AppStopOutcome)> {
    let app_ids: Vec<String> = state
        .processes
        .lock()
        .map(|g| {
            g.iter()
                .filter_map(|(id, entry)| match entry_is_running(entry) {
                    Ok(true) => Some(id.clone()),
                    Ok(false) => None,
                    Err(error) => {
                        eprintln!("[app-launcher] failed to read exit status for {id}: {error}");
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_else(|_| {
            eprintln!("[app-launcher] failed to lock process state before stopping apps");
            Vec::new()
        });

    let mut results = Vec::with_capacity(app_ids.len());
    for app_id in app_ids {
        let result = app_stop_with_mode(state, app_id.clone(), AppStopMode::Graceful).await;
        results.push((app_id, result));
    }
    results
}

#[tauri::command]
pub(crate) fn app_status(
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_id: String,
) -> Result<AppStatusResult, String> {
    let id = normalize_app_id(&app_id)?;
    app_status_inner(state.inner(), &id)
}

#[tauri::command]
pub(crate) fn app_status_many(
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    app_ids: Vec<String>,
) -> Result<HashMap<String, AppStatusResult>, String> {
    let mut out = HashMap::new();
    for id in app_ids {
        let id = normalize_app_id(&id)?;
        let status = app_status_inner(state.inner(), &id)?;
        out.insert(id, status);
    }
    Ok(out)
}

#[tauri::command]
pub(crate) fn app_icon_data_url(exe_path: String) -> Result<String, String> {
    let path = app_executable_path(exe_path)?;
    if let Some(svg) = app_svg_icon_data_url(&path)? {
        return Ok(svg);
    }
    app_icon_data_url_inner(&path)
}

fn app_svg_icon_data_url(exe_path: &Path) -> Result<Option<String>, String> {
    let Some(app_dir) = exe_path.parent() else {
        return Ok(None);
    };
    let icon_path = app_dir.join("assets").join("icon.svg");
    if !icon_path.is_file() {
        return Ok(None);
    }

    let svg =
        std::fs::read_to_string(&icon_path).map_err(|e| format!("读取应用 SVG 图标失败: {e}"))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(svg.as_bytes());
    Ok(Some(format!("data:image/svg+xml;base64,{b64}")))
}

#[cfg(target_os = "windows")]
fn app_icon_data_url_inner(path: &Path) -> Result<String, String> {
    crate::thumbnails::file_thumbnail_png_data_url(path, 64, 64)
}

#[cfg(not(target_os = "windows"))]
fn app_icon_data_url_inner(_path: &Path) -> Result<String, String> {
    Err("当前系统不支持读取应用图标".to_string())
}

pub(crate) fn app_status_inner(
    state: &Arc<AppLifecycleManager>,
    id: &str,
) -> Result<AppStatusResult, String> {
    let entry = state
        .processes
        .lock()
        .map_err(|_| "进程状态锁定失败".to_string())?
        .get(id)
        .cloned();

    let Some(entry) = entry else {
        return Ok(AppStatusResult::stopped());
    };

    let exit_code = entry_exit_code(&entry)?;
    let phase = entry_service_phase(&entry)?;

    let failed = phase == Some(AppRuntimePhase::Failed)
        || (phase == Some(AppRuntimePhase::Starting) && exit_code.is_some());
    if failed {
        return Ok(AppStatusResult {
            running: false,
            phase: Some(AppRuntimePhase::Failed),
            pid: Some(entry.pid),
            started_at: Some(entry.started_at_ms),
            exit_code,
        });
    }

    if exit_code.is_some() {
        return Ok(AppStatusResult::stopped());
    }

    Ok(AppStatusResult {
        running: true,
        phase,
        pid: Some(entry.pid),
        started_at: Some(entry.started_at_ms),
        exit_code: None,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use super::{
        app_status_inner, entry_is_running, launch_display_mode, merge_managed_app_envs,
        running_instance_action, same_executable_path, AppControlChannelState, AppControlEndpoint,
        AppLifecycleManager, AppProcessEntry, AppRuntimePhase, AppStatusResult,
        ManagedRuntimeState,
    };

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    #[test]
    fn parses_registered_app_window_mode() {
        let parts = args(&["app", "--fw-mode", "window"]);

        assert_eq!(launch_display_mode(&parts), "window");
    }

    #[test]
    fn defaults_unknown_registered_app_mode_to_default() {
        let parts = args(&["app", "--fw-mode", "weird"]);

        assert_eq!(launch_display_mode(&parts), "default");
    }

    #[test]
    fn window_mode_toggle_hides_when_app_is_foreground() {
        assert_eq!(
            running_instance_action("toggle", "window", Some(true)),
            "hide"
        );
    }

    #[test]
    fn window_mode_toggle_shows_when_app_is_not_foreground() {
        assert_eq!(
            running_instance_action("toggle", "window", Some(false)),
            "show"
        );
    }

    #[test]
    fn window_mode_toggle_keeps_existing_action_when_foreground_is_unknown() {
        assert_eq!(running_instance_action("toggle", "window", None), "toggle");
    }

    #[test]
    fn default_mode_toggle_keeps_existing_toggle_action() {
        assert_eq!(
            running_instance_action("toggle", "default", Some(false)),
            "toggle"
        );
        assert_eq!(
            running_instance_action("toggle", "default", Some(true)),
            "toggle"
        );
    }

    #[test]
    fn explicit_show_and_hide_keep_their_action() {
        assert_eq!(
            running_instance_action("show", "window", Some(true)),
            "show"
        );
        assert_eq!(
            running_instance_action("hide", "window", Some(false)),
            "hide"
        );
    }

    fn service_entry(phase: AppRuntimePhase, exit_code: Option<i32>) -> AppProcessEntry {
        AppProcessEntry {
            instance_seq: 1,
            exe_path: PathBuf::from(r"C:\apps\svc\svc.exe"),
            pid: 4242,
            started_at_ms: 1000,
            child: Mutex::new(None),
            exit_code: Mutex::new(exit_code),
            control: Mutex::new(AppControlChannelState::NotReady),
            service_phase: Mutex::new(Some(phase)),
        }
    }

    fn window_entry(exit_code: Option<i32>) -> AppProcessEntry {
        AppProcessEntry {
            instance_seq: 2,
            exe_path: PathBuf::from(r"C:\apps\win\win.exe"),
            pid: 4242,
            started_at_ms: 1000,
            child: Mutex::new(None),
            exit_code: Mutex::new(exit_code),
            control: Mutex::new(AppControlChannelState::Starting),
            service_phase: Mutex::new(None),
        }
    }

    fn status_for(app_id: &str, entry: AppProcessEntry) -> AppStatusResult {
        let state = Arc::new(AppLifecycleManager::default());
        state
            .processes
            .lock()
            .expect("进程状态锁定失败")
            .insert(app_id.to_string(), Arc::new(entry));
        app_status_inner(&state, app_id).expect("读取应用状态失败")
    }

    #[test]
    fn starting_service_reports_starting_phase() {
        let status = status_for("svc", service_entry(AppRuntimePhase::Starting, None));

        assert!(status.running);
        assert_eq!(status.phase, Some(AppRuntimePhase::Starting));
        assert_eq!(status.exit_code, None);
    }

    #[test]
    fn ready_service_reports_ready_phase() {
        let status = status_for("svc", service_entry(AppRuntimePhase::Ready, None));

        assert!(status.running);
        assert_eq!(status.phase, Some(AppRuntimePhase::Ready));
    }

    #[test]
    fn failed_service_reports_failed_phase() {
        let status = status_for("svc", service_entry(AppRuntimePhase::Failed, Some(1)));

        assert!(!status.running);
        assert_eq!(status.phase, Some(AppRuntimePhase::Failed));
        assert_eq!(status.exit_code, Some(1));
    }

    #[test]
    fn service_exiting_before_ready_reports_failed_phase() {
        let status = status_for("svc", service_entry(AppRuntimePhase::Starting, Some(1)));

        assert!(!status.running);
        assert_eq!(status.phase, Some(AppRuntimePhase::Failed));
    }

    #[test]
    fn ready_service_that_exited_is_reported_stopped() {
        let status = status_for("svc", service_entry(AppRuntimePhase::Ready, Some(0)));

        assert!(!status.running);
        assert_eq!(status.phase, None);
        assert_eq!(status.pid, None);
        assert_eq!(status.exit_code, None);
    }

    #[test]
    fn failed_service_entry_is_not_running() {
        let entry = service_entry(AppRuntimePhase::Failed, None);

        assert!(!entry_is_running(&entry).expect("读取运行状态失败"));
    }

    #[test]
    fn window_app_status_keeps_legacy_shape() {
        let running = status_for("win", window_entry(None));

        assert!(running.running);
        assert_eq!(running.phase, None);
        assert_eq!(running.pid, Some(4242));

        let stopped = status_for("win", window_entry(Some(0)));

        assert!(!stopped.running);
        assert_eq!(stopped.phase, None);
        assert_eq!(stopped.pid, None);
    }

    #[test]
    fn merge_managed_app_envs_appends_host_service_vars_uniformly_with_highest_precedence() {
        let merged = merge_managed_app_envs(
            vec![
                ("APP_MODE".to_string(), "1".to_string()),
                ("FW_HOST_SERVICE_URL".to_string(), "http://stale".to_string()),
            ],
            vec![("EXTRA".to_string(), "2".to_string())],
            vec![
                (
                    "FW_HOST_SERVICE_URL".to_string(),
                    "http://127.0.0.1:41234".to_string(),
                ),
                (
                    "FW_HOST_SERVICE_TOKEN".to_string(),
                    "fw-host-service-abc".to_string(),
                ),
            ],
        );
        assert_eq!(
            merged.last().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("FW_HOST_SERVICE_TOKEN", "fw-host-service-abc"))
        );
        let final_url = merged
            .iter()
            .rev()
            .find(|(k, _)| k == "FW_HOST_SERVICE_URL")
            .map(|(_, v)| v.as_str());
        assert_eq!(final_url, Some("http://127.0.0.1:41234"));
    }

    #[test]
    fn inspect_service_runtime_distinguishes_all_four_states_and_tracks_instance_seq() {
        let state = Arc::new(AppLifecycleManager::default());
        let win_exe = Path::new(r"C:\apps\win\win.exe");
        let svc_exe = Path::new(r"C:\apps\svc\svc.exe");
        assert!(matches!(
            state.inspect_service_runtime("missing", win_exe).unwrap(),
            ManagedRuntimeState::NotRunning
        ));

        let mut starting = window_entry(None);
        starting.instance_seq = 101;
        state
            .processes
            .lock()
            .unwrap()
            .insert("win-start".to_string(), Arc::new(starting));
        assert!(matches!(
            state.inspect_service_runtime("win-start", win_exe).unwrap(),
            ManagedRuntimeState::Starting
        ));

        let mut not_ready = window_entry(None);
        not_ready.instance_seq = 102;
        *not_ready.control.lock().unwrap() = AppControlChannelState::NotReady;
        state
            .processes
            .lock()
            .unwrap()
            .insert("win-noctrl".to_string(), Arc::new(not_ready));
        assert!(matches!(
            state.inspect_service_runtime("win-noctrl", win_exe).unwrap(),
            ManagedRuntimeState::ControlNotReady
        ));

        let mut ready = window_entry(None);
        ready.instance_seq = 103;
        *ready.control.lock().unwrap() = AppControlChannelState::Ready(AppControlEndpoint {
            url: "http://127.0.0.1:50001".to_string(),
            token: "ctrl-tok".to_string(),
        });
        state
            .processes
            .lock()
            .unwrap()
            .insert("win-ready".to_string(), Arc::new(ready));
        assert!(matches!(
            state.inspect_service_runtime("win-ready", win_exe).unwrap(),
            ManagedRuntimeState::ControlReady { instance_seq: 103, .. }
        ));
        assert!(state.is_instance_current("win-ready", 103, win_exe).unwrap());
        assert!(!state.is_instance_current("win-ready", 999, win_exe).unwrap());

        let svc_starting = service_entry(AppRuntimePhase::Starting, None);
        state
            .processes
            .lock()
            .unwrap()
            .insert("svc-start".to_string(), Arc::new(svc_starting));
        assert!(matches!(
            state.inspect_service_runtime("svc-start", svc_exe).unwrap(),
            ManagedRuntimeState::Starting
        ));

        let svc_ready = service_entry(AppRuntimePhase::Ready, None);
        state
            .processes
            .lock()
            .unwrap()
            .insert("svc-ready".to_string(), Arc::new(svc_ready));
        assert!(matches!(
            state.inspect_service_runtime("svc-ready", svc_exe).unwrap(),
            ManagedRuntimeState::ControlNotReady
        ));
    }

    #[test]
    fn same_executable_path_handles_normalization_and_rejects_different_targets() {
        assert!(!same_executable_path(Path::new(""), Path::new("")));
        assert!(!same_executable_path(
            Path::new(r"C:\apps\v1\app.exe"),
            Path::new(r"C:\apps\v2\app.exe")
        ));
        #[cfg(target_os = "windows")]
        {
            assert!(same_executable_path(
                Path::new(r"C:\Apps\Demo\.\sub\..\app.exe"),
                Path::new(r"\\?\c:/apps/demo/app.exe")
            ));
        }
    }

    #[test]
    fn inspect_service_runtime_and_instance_check_reject_mismatched_executable_path() {
        let state = Arc::new(AppLifecycleManager::default());
        let old_exe = PathBuf::from(r"C:\apps\folders-v1\folders.exe");
        let new_exe = PathBuf::from(r"C:\apps\folders-v2\folders.exe");

        let mut running_old = window_entry(None);
        running_old.instance_seq = 201;
        running_old.exe_path = old_exe.clone();
        *running_old.control.lock().unwrap() = AppControlChannelState::Ready(AppControlEndpoint {
            url: "http://127.0.0.1:50002".to_string(),
            token: "old-ctrl".to_string(),
        });
        state
            .processes
            .lock()
            .unwrap()
            .insert("folders".to_string(), Arc::new(running_old));

        // 对旧路径：运行且控制通道就绪
        assert!(matches!(
            state.inspect_service_runtime("folders", &old_exe).unwrap(),
            ManagedRuntimeState::ControlReady { instance_seq: 201, .. }
        ));
        assert!(state.is_instance_current("folders", 201, &old_exe).unwrap());

        // 注册路径已切换至新程序后：旧进程绝不能冒充新目标，并明确区分路径冲突与未运行
        assert!(matches!(
            state.inspect_service_runtime("folders", &new_exe).unwrap(),
            ManagedRuntimeState::PathMismatch
        ));
        assert!(!state.is_instance_current("folders", 201, &new_exe).unwrap());

        // 若旧进程已退出，则应报告 NotRunning，不再误报冲突
        let mut exited_old = window_entry(Some(0));
        exited_old.instance_seq = 202;
        exited_old.exe_path = old_exe;
        state
            .processes
            .lock()
            .unwrap()
            .insert("folders".to_string(), Arc::new(exited_old));
        assert!(matches!(
            state.inspect_service_runtime("folders", &new_exe).unwrap(),
            ManagedRuntimeState::NotRunning
        ));
    }

    #[test]
    fn desktop_and_service_path_mismatch_share_consistent_conflict_and_allow_after_exit() {
        use super::{resolve_running_entry_for_target, RunningEntryTargetMatch};

        let old_exe = PathBuf::from(r"C:\apps\shared-v1\app.exe");
        let new_exe = PathBuf::from(r"C:\apps\shared-v2\app.exe");

        // 1. 桌面应用运行中 + 路径不一致 -> 明确冲突，且旧进程保留在表内
        let desktop_state = Arc::new(AppLifecycleManager::default());
        let mut desktop_old = window_entry(None);
        desktop_old.exe_path = old_exe.clone();
        let desktop_arc = Arc::new(desktop_old);
        desktop_state
            .processes
            .lock()
            .unwrap()
            .insert("shared".to_string(), Arc::clone(&desktop_arc));
        let desktop_err = match resolve_running_entry_for_target(&desktop_state, "shared", &new_exe)
        {
            Err(err) => err,
            Ok(_) => panic!("桌面应用路径不一致必须返回冲突错误"),
        };

        // 2. 服务应用运行中 + 路径不一致 -> 返回与桌面应用完全一致的冲突语义，且旧进程保留在表内
        let service_state = Arc::new(AppLifecycleManager::default());
        let mut service_old = service_entry(AppRuntimePhase::Ready, None);
        service_old.exe_path = old_exe.clone();
        let service_arc = Arc::new(service_old);
        service_state
            .processes
            .lock()
            .unwrap()
            .insert("shared".to_string(), Arc::clone(&service_arc));
        let service_err = match resolve_running_entry_for_target(&service_state, "shared", &new_exe)
        {
            Err(err) => err,
            Ok(_) => panic!("服务应用路径不一致必须返回冲突错误"),
        };

        assert_eq!(
            desktop_err, service_err,
            "桌面应用与服务类应用在路径不一致时的冲突反馈必须完全一致"
        );
        assert!(desktop_err.contains("不一致") && desktop_err.contains("停止或重启"));
        assert!(Arc::ptr_eq(
            desktop_state.processes.lock().unwrap().get("shared").unwrap(),
            &desktop_arc
        ));
        assert!(Arc::ptr_eq(
            service_state.processes.lock().unwrap().get("shared").unwrap(),
            &service_arc
        ));

        // 3. 相同路径时正常命中同一受管实例
        assert!(matches!(
            resolve_running_entry_for_target(&desktop_state, "shared", &old_exe).unwrap(),
            RunningEntryTargetMatch::SameExecutable(_)
        ));
        assert!(matches!(
            resolve_running_entry_for_target(&service_state, "shared", &old_exe).unwrap(),
            RunningEntryTargetMatch::SameExecutable(_)
        ));

        // 4. 旧进程退出后，新目标不再报冲突，可正常启动
        *desktop_arc.exit_code.lock().unwrap() = Some(0);
        *service_arc.exit_code.lock().unwrap() = Some(0);
        assert!(matches!(
            resolve_running_entry_for_target(&desktop_state, "shared", &new_exe).unwrap(),
            RunningEntryTargetMatch::NotRunning
        ));
        assert!(matches!(
            resolve_running_entry_for_target(&service_state, "shared", &new_exe).unwrap(),
            RunningEntryTargetMatch::NotRunning
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn real_live_child_process_is_not_killed_on_path_conflict_and_can_still_be_explicitly_stopped()
    {
        use super::{
            app_stop_with_mode, launch_service_app, running_app_control_endpoint,
            AppColdStartPolicy, AppLaunchOptions, AppStopMethod, AppStopMode, ManagedAppChild,
            ManagedAppCommand, ManagedAppPipe,
        };
        use crate::app_installer::InstalledServiceApp;
        use crate::app_lifecycle::ServiceDeclaration;
        use std::time::{Duration, Instant};

        tauri::async_runtime::block_on(async {
            // 拉起一个真实存活子进程模拟正在运行的旧程序
            let command = ManagedAppCommand::new(r"C:\Windows\System32\cmd.exe")
                .args(vec![
                    "/C".to_string(),
                    "ping -n 30 127.0.0.1 >nul".to_string(),
                ])
                .stdout(ManagedAppPipe::Null)
                .stderr(ManagedAppPipe::Null);
            let child = ManagedAppChild::spawn(command).expect("拉起模拟存活进程失败");
            let pid = child.id();
            let old_exe = PathBuf::from(r"C:\apps\live-v1\app.exe");
            let new_exe = PathBuf::from(r"C:\apps\live-v2\app.exe");

            let entry = Arc::new(AppProcessEntry {
                instance_seq: 401,
                exe_path: old_exe,
                pid,
                started_at_ms: 1000,
                child: Mutex::new(Some(child)),
                exit_code: Mutex::new(None),
                control: Mutex::new(AppControlChannelState::NotReady),
                service_phase: Mutex::new(Some(AppRuntimePhase::Ready)),
            });
            let state = Arc::new(AppLifecycleManager::default());
            state
                .processes
                .lock()
                .unwrap()
                .insert("live-app".to_string(), Arc::clone(&entry));

            let target_service = InstalledServiceApp {
                manifest_dir: PathBuf::from(r"C:\apps\live-v2"),
                executable_relative: PathBuf::from("app.exe"),
                executable_path: new_exe.clone(),
                declaration: ServiceDeclaration {
                    args: Vec::new(),
                    environment: Vec::new(),
                    ready_match: "ready".to_string(),
                    ready_timeout: Duration::from_secs(5),
                    stop_type: "terminate".to_string(),
                },
            };

            let started = Instant::now();
            let launch_err = launch_service_app(
                &state,
                "live-app".to_string(),
                target_service,
                AppColdStartPolicy::Allow,
                AppLaunchOptions::default(),
            )
            .await
            .expect_err("路径不一致时普通启动必须明确拒绝");
            assert!(launch_err.contains("不一致"));
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "冲突拒绝必须即时返回，不得等待关闭超时"
            );

            let ctrl_err = running_app_control_endpoint(Arc::clone(&state), "live-app", &new_exe)
                .await
                .expect_err("快捷命令控制通道读取遇到路径冲突也必须拒绝");
            assert!(ctrl_err.contains("不一致"));

            // 真实 OS 子进程必须仍然存活且仍在受管表中
            assert!(entry_is_running(&entry).unwrap(), "真实旧进程绝不能被擅自结束");
            assert!(state.processes.lock().unwrap().contains_key("live-app"));

            // 显式停止仍能正常终止该旧进程
            let stop_result = app_stop_with_mode(&state, "live-app".to_string(), AppStopMode::Force)
                .await
                .expect("显式停止旧进程应成功");
            assert!(stop_result.stopped);
            assert!(matches!(
                stop_result.method,
                AppStopMethod::Terminated | AppStopMethod::Killed
            ));
            assert!(!state.processes.lock().unwrap().contains_key("live-app"));
        });
    }

    #[test]
    fn launch_service_app_rejects_path_mismatch_in_both_policies_without_stopping_old_process() {
        use super::{
            app_stop_with_mode, launch_service_app, AppColdStartPolicy, AppLaunchOptions,
            AppStopMode,
        };
        use crate::app_installer::InstalledServiceApp;
        use crate::app_lifecycle::ServiceDeclaration;
        use std::time::Duration;

        let state = Arc::new(AppLifecycleManager::default());
        let old_exe = PathBuf::from(r"C:\apps\svc-v1\svc.exe");
        let new_exe = PathBuf::from(r"C:\apps\svc-v2\svc.exe");

        let mut old_entry = service_entry(AppRuntimePhase::Ready, None);
        old_entry.instance_seq = 301;
        old_entry.exe_path = old_exe.clone();
        let old_arc = Arc::new(old_entry);
        state
            .processes
            .lock()
            .unwrap()
            .insert("svc".to_string(), Arc::clone(&old_arc));

        let make_target = || InstalledServiceApp {
            manifest_dir: PathBuf::from(r"C:\apps\svc-v2"),
            executable_relative: PathBuf::from("svc.exe"),
            executable_path: new_exe.clone(),
            declaration: ServiceDeclaration {
                args: Vec::new(),
                environment: Vec::new(),
                ready_match: "ready".to_string(),
                ready_timeout: Duration::from_secs(5),
                stop_type: "terminate".to_string(),
            },
        };

        tauri::async_runtime::block_on(async {
            for policy in [AppColdStartPolicy::Allow, AppColdStartPolicy::Skip] {
                let err = launch_service_app(
                    &state,
                    "svc".to_string(),
                    make_target(),
                    policy,
                    AppLaunchOptions::default(),
                )
                .await
                .expect_err("路径不一致时服务应用启动（含 Skip）必须明确报错冲突，不得静默放过或关闭旧进程");
                assert!(
                    err.contains("不一致") && err.contains("停止或重启"),
                    "冲突错误应明确说明路径不一致并交由用户停止或重启，实际: {err}"
                );
                let current = state
                    .processes
                    .lock()
                    .unwrap()
                    .get("svc")
                    .cloned()
                    .expect("旧服务进程不得被移出受管表");
                assert!(Arc::ptr_eq(&current, &old_arc));
                assert_eq!(current.instance_seq, 301);
                assert!(entry_is_running(&current).unwrap());
            }

            // 显式停止仍保留原有语义，能够清理受管旧服务进程
            let stopped = app_stop_with_mode(&state, "svc".to_string(), AppStopMode::Graceful)
                .await
                .expect("显式停止应成功");
            assert!(!stopped.stopped); // mock 无 child 句柄但应从表移除
            assert!(state.processes.lock().unwrap().get("svc").is_none());
        });
    }

    #[test]
    fn running_app_control_endpoint_reports_conflict_when_registered_path_mismatches() {
        use super::running_app_control_endpoint;

        let state = Arc::new(AppLifecycleManager::default());
        let old_exe = PathBuf::from(r"C:\apps\win-v1\win.exe");
        let new_exe = PathBuf::from(r"C:\apps\win-v2\win.exe");

        let mut old_entry = window_entry(None);
        old_entry.instance_seq = 302;
        old_entry.exe_path = old_exe;
        *old_entry.control.lock().unwrap() = AppControlChannelState::Ready(AppControlEndpoint {
            url: "http://127.0.0.1:50123".to_string(),
            token: "old-ctrl".to_string(),
        });
        let old_arc = Arc::new(old_entry);
        state
            .processes
            .lock()
            .unwrap()
            .insert("win".to_string(), Arc::clone(&old_arc));

        tauri::async_runtime::block_on(async {
            let err = running_app_control_endpoint(Arc::clone(&state), "win", &new_exe)
                .await
                .expect_err("快捷命令仅运行读取遇到路径不一致时应明确报冲突，不得静默伪装未运行或连向旧进程");
            assert!(
                err.contains("不一致") && err.contains("停止或重启"),
                "实际错误: {err}"
            );
            let current = state.processes.lock().unwrap().get("win").cloned().unwrap();
            assert!(Arc::ptr_eq(&current, &old_arc));
        });
    }
}
