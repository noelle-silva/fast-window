//! FastWindow CLI (`fwin`) 正式版控制服务管理器与 Tauri 设置命令入口。

use std::sync::{Arc, Mutex, RwLock};

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::app_lifecycle::AppLifecycleManager;
use crate::cli_control::auth::{generate_token, mask_token, validate_token_input};
use crate::cli_control::config::{
    resolve_config, save_enabled, save_port, save_token, ControlPortSource, DEFAULT_CONTROL_PORT,
};
use crate::cli_control::server::RunningServer;

pub(crate) mod auth;
pub(crate) mod config;
pub(crate) mod handlers;
pub(crate) mod server;

#[cfg(test)]
mod tests;

#[derive(Default)]
struct ServerSlot {
    running: Option<RunningServer>,
    last_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct ControlServerManager {
    slot: Mutex<ServerSlot>,
    token: Arc<RwLock<Option<String>>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliControlStatusView {
    pub(crate) enabled: bool,
    pub(crate) listening: bool,
    pub(crate) port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) active_port: Option<u16>,
    pub(crate) default_port: u16,
    pub(crate) port_source: ControlPortSource,
    pub(crate) pinned_by_launch_config: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) launch_config_file: Option<String>,
    pub(crate) auth_required: bool,
    pub(crate) token_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliControlTokenGenerated {
    pub(crate) token: String,
    pub(crate) status: CliControlStatusView,
}

impl ControlServerManager {
    fn sync_token(&self, token: Option<String>) {
        if let Ok(mut guard) = self.token.write() {
            *guard = token;
        }
    }

    pub(crate) fn apply_current_config(
        &self,
        app: &AppHandle,
        lifecycle: &Arc<AppLifecycleManager>,
    ) -> Result<(), String> {
        let resolved = resolve_config(app);
        self.sync_token(resolved.token.clone());

        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if !resolved.enabled {
            if let Some(running) = guard.running.take() {
                running.stop();
            }
            guard.last_error = resolved.warning;
            return Ok(());
        }

        if let Some(existing) = guard.running.as_ref() {
            if existing.port() == resolved.port {
                guard.last_error = resolved.warning;
                return Ok(());
            }
        }

        if let Some(old) = guard.running.take() {
            old.stop();
        }

        match RunningServer::start(
            resolved.port,
            app.clone(),
            lifecycle.clone(),
            self.token.clone(),
        ) {
            Ok(running) => {
                guard.running = Some(running);
                guard.last_error = resolved.warning;
                Ok(())
            }
            Err(error) => {
                eprintln!("[cli-control] {error}");
                guard.last_error = Some(error.clone());
                if resolved.pinned_by_launch_config {
                    return Err(format!("FAST_WINDOW_CONTROL_PORT_IN_USE: {error}"));
                }
                Ok(())
            }
        }
    }

    pub(crate) fn status_view(&self, app: &AppHandle) -> CliControlStatusView {
        let resolved = resolve_config(app);
        let guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        let active_port = guard.running.as_ref().map(RunningServer::port);
        let listening = active_port.is_some();
        let error = guard.last_error.clone().or(resolved.warning);
        let auth_required = resolved.token.is_some();
        let token_preview = resolved
            .token
            .as_deref()
            .map(mask_token)
            .unwrap_or_default();

        CliControlStatusView {
            enabled: resolved.enabled,
            listening,
            port: resolved.port,
            active_port,
            default_port: DEFAULT_CONTROL_PORT,
            port_source: resolved.port_source,
            pinned_by_launch_config: resolved.pinned_by_launch_config,
            launch_config_file: resolved
                .pinned_by_launch_config
                .then(|| crate::launch_config::LAUNCH_CONFIG_FILE.to_string()),
            auth_required,
            token_preview,
            error,
        }
    }
}

pub(crate) fn initialize_on_startup(
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> Result<(), String> {
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    manager.apply_current_config(app, lifecycle)
}

pub(crate) fn current_status_view(app: &AppHandle) -> CliControlStatusView {
    let manager = app.state::<Arc<ControlServerManager>>().inner();
    manager.status_view(app)
}

#[tauri::command]
pub(crate) fn cli_control_status(app: AppHandle) -> CliControlStatusView {
    current_status_view(&app)
}

#[tauri::command]
pub(crate) fn cli_control_set_enabled(
    app: AppHandle,
    enabled: bool,
) -> Result<CliControlStatusView, String> {
    save_enabled(&app, enabled)?;
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    let lifecycle = app.state::<Arc<AppLifecycleManager>>().inner().clone();
    let _ = manager.apply_current_config(&app, &lifecycle);
    Ok(manager.status_view(&app))
}

#[tauri::command]
pub(crate) fn cli_control_set_port(
    app: AppHandle,
    port: u16,
) -> Result<CliControlStatusView, String> {
    save_port(&app, port)?;
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    let lifecycle = app.state::<Arc<AppLifecycleManager>>().inner().clone();
    let _ = manager.apply_current_config(&app, &lifecycle);
    Ok(manager.status_view(&app))
}

#[tauri::command]
pub(crate) fn cli_control_set_token(
    app: AppHandle,
    token: String,
) -> Result<CliControlStatusView, String> {
    let validated = validate_token_input(&token)?;
    save_token(&app, Some(&validated))?;
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    manager.sync_token(Some(validated));
    Ok(manager.status_view(&app))
}

#[tauri::command]
pub(crate) fn cli_control_generate_token(
    app: AppHandle,
) -> Result<CliControlTokenGenerated, String> {
    let token = generate_token()?;
    save_token(&app, Some(&token))?;
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    manager.sync_token(Some(token.clone()));
    Ok(CliControlTokenGenerated {
        token,
        status: manager.status_view(&app),
    })
}

#[tauri::command]
pub(crate) fn cli_control_clear_token(app: AppHandle) -> Result<CliControlStatusView, String> {
    save_token(&app, None)?;
    let manager = app.state::<Arc<ControlServerManager>>().inner().clone();
    manager.sync_token(None);
    Ok(manager.status_view(&app))
}
