//! FastWindow CLI (`fwin`) 命令定义与统一入口。

use std::path::PathBuf;

use crate::config::EndpointOverride;

pub use crate::cli_exec::{execute, render_parse_error};
pub use crate::cli_parse::{help_text, parse};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GlobalOptions {
    pub json: bool,
    pub endpoint: EndpointOverride,
    pub config_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseFailure {
    pub message: String,
    pub code: &'static str,
    pub exit_code: i32,
    pub json: bool,
}

impl std::fmt::Display for ParseFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInput {
    Inline(String),
    File(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help(Option<String>),
    Version,
    Health,
    Guide { topic: Option<String> },
    Apps,
    Action {
        action: String,
        target: String,
        label: String,
    },
    ConfigShow,
    ConfigSetPort { port: u16 },
    ConfigSetHost { host: String },
    ConfigSetToken { input: TextInput },
    ConfigClearToken,
    ConfigReset,
    AppGet { target: String },
    AppRegister { path: String, dry_run: bool },
    AppUnregister {
        target: String,
        stop_first: bool,
        dry_run: bool,
    },
    AppUpdate {
        target: String,
        patch_inline: Option<String>,
        patch_file: Option<String>,
        fields: AppUpdateFields,
        dry_run: bool,
    },
    AppShortcutList {
        target: String,
        live: bool,
        wake: bool,
    },
    AppShortcutSet {
        target: String,
        id: String,
        title: String,
        hotkey: Option<String>,
        icon: Option<String>,
        dry_run: bool,
    },
    AppShortcutRemove {
        target: String,
        shortcut_id: String,
        dry_run: bool,
    },
    StoreList {
        outdated_only: bool,
        catalog_url: Option<String>,
    },
    StoreInstall {
        app_id: String,
        install_dir: Option<String>,
        catalog_url: Option<String>,
        wait: bool,
        dry_run: bool,
    },
    StoreUpdate {
        target: Option<String>,
        all: bool,
        catalog_url: Option<String>,
        wait: bool,
        dry_run: bool,
    },
    StoreTasks,
    StoreCancel { app_id: String },
    StoreDismiss { app_id: String },
    ServiceInfo { target: String },
    ServiceSet {
        target: String,
        port: Option<u16>,
        key: Option<TextInput>,
        dry_run: bool,
    },
    CapList { target: String, wake: bool },
    CapOptions {
        target: String,
        capability_id: String,
        option_source: String,
        config: Option<TextInput>,
        wake: bool,
    },
    CapInvoke {
        target: String,
        capability_id: String,
        input: Option<TextInput>,
        config: Option<TextInput>,
    },
    HostInfo,
    HostEnv,
    HostSettings,
    HostSet {
        wake_shortcut: Option<String>,
        focus_mode: Option<String>,
        auto_start: Option<bool>,
        dry_run: bool,
    },
    HostWindow { action: String },
    HostToast { message: TextInput },
    HostUpdateCheck { catalog_url: Option<String> },
    HostUpdateDownload {
        catalog_url: Option<String>,
        dry_run: bool,
    },
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AppUpdateFields {
    pub name: Option<String>,
    pub path: Option<String>,
    pub icon: Option<String>,
    pub display_mode: Option<String>,
    pub hotkey: Option<Option<String>>,
    pub hotkey_launch_behavior: Option<Option<String>>,
    pub auto_start: Option<bool>,
    pub window_x: Option<i64>,
    pub window_y: Option<i64>,
    pub window_width: Option<u64>,
    pub window_height: Option<u64>,
}

impl AppUpdateFields {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.path.is_none()
            && self.icon.is_none()
            && self.display_mode.is_none()
            && self.hotkey.is_none()
            && self.hotkey_launch_behavior.is_none()
            && self.auto_start.is_none()
            && self.window_x.is_none()
            && self.window_y.is_none()
            && self.window_width.is_none()
            && self.window_height.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    pub global: GlobalOptions,
}
