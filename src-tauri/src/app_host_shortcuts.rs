use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::app_lifecycle::{
    manager::{
        ensure_app_control_endpoint, running_app_control_endpoint, AppLaunchOptions,
        AppLifecycleManager,
    },
    send_control_json, AppControlEndpoint, RegisteredAppLaunchConfig,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppHostShortcutListRequest {
    apps: Vec<RegisteredAppLaunchConfig>,
    #[serde(default)]
    launch_policy: AppHostShortcutLaunchPolicy,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AppHostShortcutLaunchPolicy {
    #[default]
    RunningOnly,
    AllowLaunch,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppHostShortcutListResponse {
    apps: Vec<AppHostShortcutListApp>,
    errors: Vec<AppHostShortcutListError>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppHostShortcutListApp {
    app_id: String,
    host_shortcuts: Vec<crate::app_registry::AppRuntimeDeclaration>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppHostShortcutListError {
    app_id: String,
    message: String,
    can_launch: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppControlHostShortcutResponse {
    #[serde(default)]
    host_shortcuts: Vec<crate::app_registry::AppRuntimeDeclaration>,
}

fn validate_app_id(value: &str) -> Result<String, String> {
    let id = value.trim().to_string();
    if id.is_empty() {
        return Err("appId 不能为空".to_string());
    }
    if !crate::is_safe_id(&id) {
        return Err("appId 不合法".to_string());
    }
    Ok(id)
}

struct HostShortcutLookupError {
    message: String,
    can_launch: bool,
}

async fn resolve_endpoint(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app: &RegisteredAppLaunchConfig,
    launch_policy: AppHostShortcutLaunchPolicy,
) -> Result<AppControlEndpoint, HostShortcutLookupError> {
    match launch_policy {
        AppHostShortcutLaunchPolicy::AllowLaunch => {
            ensure_app_control_endpoint(app_handle, state, app, AppLaunchOptions::default())
                .await
                .map_err(|message| HostShortcutLookupError {
                    message,
                    can_launch: false,
                })
        }
        AppHostShortcutLaunchPolicy::RunningOnly => {
            match running_app_control_endpoint(state, &app.id, std::path::Path::new(app.path.trim()))
                .await
            {
                Ok(Some(endpoint)) => Ok(endpoint),
                Ok(None) => Err(HostShortcutLookupError {
                    message: "应用未运行，未自动启动".to_string(),
                    can_launch: true,
                }),
                Err(message) => Err(HostShortcutLookupError {
                    message,
                    can_launch: false,
                }),
            }
        }
    }
}

async fn describe_app_host_shortcuts(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app: &RegisteredAppLaunchConfig,
    launch_policy: AppHostShortcutLaunchPolicy,
) -> Result<Vec<crate::app_registry::AppRuntimeDeclaration>, HostShortcutLookupError> {
    let endpoint = resolve_endpoint(app_handle, state, app, launch_policy).await?;
    let response = tokio::task::spawn_blocking(move || {
        send_control_json(endpoint, serde_json::json!({ "action": "describeHostShortcuts" }))
    })
    .await
    .map_err(|e| HostShortcutLookupError {
        message: format!("应用宿主快捷命令读取任务失败: {e}"),
        can_launch: false,
    })?
    .map_err(|message| HostShortcutLookupError {
        message,
        can_launch: false,
    })?;

    let parsed = serde_json::from_value::<AppControlHostShortcutResponse>(response).map_err(|e| {
        HostShortcutLookupError {
            message: format!("应用宿主快捷命令响应解析失败: {e}"),
            can_launch: false,
        }
    })?;
    Ok(parsed.host_shortcuts)
}

/// 供宿主命令行控制面（`fwin app shortcut list --live`）复用的宿主快捷命令实时查询入口。
/// 完整继承宿主快捷命令模块的路径一致性与冲突拒绝边界，绝不擅自停止路径不一致的旧进程。
pub(crate) async fn describe_app_host_shortcuts_for_cli(
    app_handle: AppHandle,
    state: Arc<AppLifecycleManager>,
    app: &RegisteredAppLaunchConfig,
    launch_policy: AppHostShortcutLaunchPolicy,
) -> Result<Vec<crate::app_registry::AppRuntimeDeclaration>, String> {
    describe_app_host_shortcuts(app_handle, state, app, launch_policy)
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
pub(crate) async fn app_host_shortcut_list(
    app_handle: AppHandle,
    state: tauri::State<'_, Arc<AppLifecycleManager>>,
    request: AppHostShortcutListRequest,
) -> Result<AppHostShortcutListResponse, String> {
    let mut apps = Vec::new();
    let mut errors = Vec::new();

    for app in request.apps {
        let app_id = match validate_app_id(&app.id) {
            Ok(app_id) => app_id,
            Err(error) => {
                errors.push(AppHostShortcutListError {
                    app_id: app.id,
                    message: error,
                    can_launch: false,
                });
                continue;
            }
        };
        match describe_app_host_shortcuts(
            app_handle.clone(),
            state.inner().clone(),
            &app,
            request.launch_policy,
        )
        .await
        {
            Ok(host_shortcuts) => apps.push(AppHostShortcutListApp {
                app_id,
                host_shortcuts,
            }),
            Err(error) => errors.push(AppHostShortcutListError {
                app_id,
                message: error.message,
                can_launch: error.can_launch,
            }),
        }
    }

    Ok(AppHostShortcutListResponse { apps, errors })
}
