//! `/v1/store/*` 与 `/v1/host/update/*` 处理器：应用商店目录、安装、更新、任务管理与宿主更新检查/下载。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::app_lifecycle::AppLifecycleManager;
use crate::app_registry::load_registered_app_records;
use crate::app_store_tasks::{
    cancel_store_task_inner, dismiss_store_task_inner, list_store_tasks_inner,
    start_store_task_inner, StoreTaskAction, StoreTaskManager, StoreTaskSnapshot,
    StoreTaskStartRequest, StoreTaskStatus,
};
use crate::cli_control::handlers::{
    err_response, ok_data, parse_body, parse_optional_body, resolve_single_app, ApiResult,
};
use crate::host_updater::{host_update_download_msi, HostUpdateDownloadRequest};
use crate::{app_apps_dir, is_https_url, is_safe_id, parse_sha256_hex_32};

pub(crate) const DEFAULT_STORE_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/eucli-projects/fast-window-plugins-download/main/catalog.json";
const CATALOG_FETCH_TIMEOUT: Duration = Duration::from_secs(25);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(200);
const WAIT_MAX_DURATION: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedAsset {
    pub(crate) download_url: String,
    pub(crate) sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) size_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedHostEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) windows: ParsedAsset,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ParsedStoreApp {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) version: String,
    pub(crate) app_kind: String,
    pub(crate) windows: ParsedAsset,
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedStoreCatalog {
    pub(crate) catalog_version: u64,
    pub(crate) generated_at: Option<String>,
    pub(crate) host: Option<ParsedHostEntry>,
    pub(crate) apps: Vec<ParsedStoreApp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum HostUpdateStatus {
    Available,
    Current,
    Missing,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostUpdateEval {
    pub(crate) status: HostUpdateStatus,
    pub(crate) current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remote_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) download_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sha256: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogRequest {
    #[serde(default)]
    catalog_url: Option<String>,
    #[serde(default)]
    outdated_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreInstallRequest {
    app_id: String,
    #[serde(default)]
    install_dir: Option<String>,
    #[serde(default)]
    catalog_url: Option<String>,
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreUpdateRequest {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    all: bool,
    #[serde(default)]
    catalog_url: Option<String>,
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskAppIdRequest {
    app_id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostUpdateRequest {
    #[serde(default)]
    catalog_url: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub(crate) fn handle_catalog(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: CatalogRequest = match parse_optional_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let catalog = match fetch_and_parse_catalog(req.catalog_url.as_deref()) {
        Ok(catalog) => catalog,
        Err(error) => return err_response(502, "CATALOG_FETCH_FAILED", error),
    };
    let installed_map = installed_version_map(app);

    let mut apps = Vec::with_capacity(catalog.apps.len());
    for entry in &catalog.apps {
        let installed_version = installed_map.get(&entry.id).cloned();
        let update_available = installed_version
            .as_deref()
            .is_some_and(|local| is_remote_newer(local, &entry.version));
        if req.outdated_only && !update_available {
            continue;
        }
        apps.push(json!({
            "id": entry.id,
            "name": entry.name,
            "description": entry.description,
            "version": entry.version,
            "appKind": entry.app_kind,
            "installed": installed_version.is_some(),
            "installedVersion": installed_version,
            "updateAvailable": update_available,
        }));
    }

    let host_eval = evaluate_host_update(env!("CARGO_PKG_VERSION"), catalog.host.as_ref()).ok();
    ok_data(json!({
        "catalogVersion": catalog.catalog_version,
        "generatedAt": catalog.generated_at,
        "host": host_eval,
        "apps": apps,
    }))
}

pub(crate) fn handle_install(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: StoreInstallRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let app_id = req.app_id.trim();
    if app_id.is_empty() || !is_safe_id(app_id) {
        return err_response(400, "INVALID_ARGUMENT", "appId 不合法");
    }
    let catalog = match fetch_and_parse_catalog(req.catalog_url.as_deref()) {
        Ok(catalog) => catalog,
        Err(error) => return err_response(502, "CATALOG_FETCH_FAILED", error),
    };
    let Some(entry) = catalog.apps.iter().find(|item| item.id == app_id) else {
        return err_response(404, "APP_NOT_IN_STORE", format!("商店目录中找不到应用「{app_id}」"));
    };

    let install_dir = req
        .install_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| app_apps_dir(app).to_string_lossy().to_string());

    if req.dry_run {
        return ok_data(json!({
            "dryRun": true,
            "action": "install",
            "appId": entry.id,
            "appName": entry.name,
            "version": entry.version,
            "installDir": install_dir,
            "downloadUrl": entry.windows.download_url,
            "sha256": entry.windows.sha256,
        }));
    }

    let manager = app.state::<Arc<StoreTaskManager>>().inner().clone();
    let start_req = StoreTaskStartRequest {
        action: StoreTaskAction::Install,
        url: entry.windows.download_url.clone(),
        expected_sha256: entry.windows.sha256.clone(),
        expected_id: entry.id.clone(),
        expected_version: entry.version.clone(),
        app_name: entry.name.clone(),
        install_dir: Some(install_dir),
    };

    let snapshot = match start_store_task_inner(app.clone(), manager.clone(), lifecycle.clone(), start_req) {
        Ok(snapshot) => snapshot,
        Err(error) => return err_response(409, "TASK_START_FAILED", error),
    };

    let final_snapshot = if req.wait {
        tauri::async_runtime::block_on(wait_for_task(&manager, &entry.id)).unwrap_or(snapshot)
    } else {
        snapshot
    };
    ok_data(json!({ "task": final_snapshot }))
}

pub(crate) fn handle_update(
    body: &[u8],
    app: &AppHandle,
    lifecycle: &Arc<AppLifecycleManager>,
) -> ApiResult {
    let req: StoreUpdateRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let catalog = match fetch_and_parse_catalog(req.catalog_url.as_deref()) {
        Ok(catalog) => catalog,
        Err(error) => return err_response(502, "CATALOG_FETCH_FAILED", error),
    };
    let installed_map = installed_version_map(app);
    let targets = match resolve_update_targets(app, &req, &catalog, &installed_map) {
        Ok(targets) => targets,
        Err(resp) => return resp,
    };

    if targets.is_empty() {
        return ok_data(json!({ "tasks": [], "message": "所有已注册应用均已是最新版本" }));
    }

    if req.dry_run {
        let planned = targets
            .iter()
            .map(|(entry, local_ver)| {
                json!({
                    "appId": entry.id,
                    "appName": entry.name,
                    "fromVersion": local_ver,
                    "toVersion": entry.version,
                    "downloadUrl": entry.windows.download_url,
                })
            })
            .collect::<Vec<_>>();
        return ok_data(json!({ "dryRun": true, "planned": planned }));
    }

    let manager = app.state::<Arc<StoreTaskManager>>().inner().clone();
    let mut snapshots = Vec::with_capacity(targets.len());
    for (entry, _) in targets {
        let start_req = StoreTaskStartRequest {
            action: StoreTaskAction::Update,
            url: entry.windows.download_url.clone(),
            expected_sha256: entry.windows.sha256.clone(),
            expected_id: entry.id.clone(),
            expected_version: entry.version.clone(),
            app_name: entry.name.clone(),
            install_dir: None,
        };
        let snapshot = match start_store_task_inner(app.clone(), manager.clone(), lifecycle.clone(), start_req) {
            Ok(snapshot) => snapshot,
            Err(error) => return err_response(409, "TASK_START_FAILED", error),
        };
        snapshots.push(snapshot);
    }

    if req.wait {
        for snap in &mut snapshots {
            if let Some(done) = tauri::async_runtime::block_on(wait_for_task(&manager, &snap.app_id)) {
                *snap = done;
            }
        }
    }

    ok_data(json!({ "tasks": snapshots }))
}

pub(crate) fn handle_tasks_list(app: &AppHandle) -> ApiResult {
    let manager = app.state::<Arc<StoreTaskManager>>().inner();
    let tasks = list_store_tasks_inner(manager);
    ok_data(json!({ "tasks": tasks }))
}

pub(crate) fn handle_tasks_cancel(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: TaskAppIdRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let manager = app.state::<Arc<StoreTaskManager>>().inner();
    match cancel_store_task_inner(app, manager, &req.app_id) {
        Ok(snapshot) => ok_data(json!({ "task": snapshot })),
        Err(error) => err_response(409, "TASK_CANCEL_FAILED", error),
    }
}

pub(crate) fn handle_tasks_dismiss(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: TaskAppIdRequest = match parse_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let manager = app.state::<Arc<StoreTaskManager>>().inner();
    match dismiss_store_task_inner(app, manager, &req.app_id) {
        Ok(()) => ok_data(json!({ "appId": req.app_id.trim(), "dismissed": true })),
        Err(error) => err_response(409, "TASK_DISMISS_FAILED", error),
    }
}

pub(crate) fn handle_host_update_check(body: &[u8]) -> ApiResult {
    let req: HostUpdateRequest = match parse_optional_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let catalog = match fetch_and_parse_catalog(req.catalog_url.as_deref()) {
        Ok(catalog) => catalog,
        Err(error) => return err_response(502, "CATALOG_FETCH_FAILED", error),
    };
    match evaluate_host_update(env!("CARGO_PKG_VERSION"), catalog.host.as_ref()) {
        Ok(eval) => ok_data(eval),
        Err(error) => err_response(500, "VERSION_EVAL_FAILED", error),
    }
}

pub(crate) fn handle_host_update_download(body: &[u8], app: &AppHandle) -> ApiResult {
    let req: HostUpdateRequest = match parse_optional_body(body) {
        Ok(req) => req,
        Err(resp) => return resp,
    };
    let catalog = match fetch_and_parse_catalog(req.catalog_url.as_deref()) {
        Ok(catalog) => catalog,
        Err(error) => return err_response(502, "CATALOG_FETCH_FAILED", error),
    };
    let eval = match evaluate_host_update(env!("CARGO_PKG_VERSION"), catalog.host.as_ref()) {
        Ok(eval) => eval,
        Err(error) => return err_response(500, "VERSION_EVAL_FAILED", error),
    };
    if eval.status != HostUpdateStatus::Available {
        return ok_data(json!({
            "downloaded": false,
            "status": eval.status,
            "currentVersion": eval.current_version,
            "remoteVersion": eval.remote_version,
        }));
    }
    let Some(host_entry) = catalog.host else {
        return err_response(404, "HOST_UPDATE_MISSING", "商店目录中无宿主更新条目");
    };
    if req.dry_run {
        return ok_data(json!({
            "dryRun": true,
            "downloaded": false,
            "version": host_entry.version,
            "downloadUrl": host_entry.windows.download_url,
            "sha256": host_entry.windows.sha256,
        }));
    }

    let dl_req = HostUpdateDownloadRequest {
        version: host_entry.version,
        url: host_entry.windows.download_url,
        expected_sha256: host_entry.windows.sha256,
    };
    match tauri::async_runtime::block_on(host_update_download_msi(app.clone(), dl_req)) {
        Ok(result) => ok_data(json!({
            "downloaded": true,
            "result": result,
            "note": "MSI 安装包已下载并通过 SHA-256 校验，请由用户在确认后执行安装",
        })),
        Err(error) => err_response(500, "HOST_DOWNLOAD_FAILED", error),
    }
}

fn resolve_update_targets<'a>(
    app: &AppHandle,
    req: &StoreUpdateRequest,
    catalog: &'a ParsedStoreCatalog,
    installed_map: &HashMap<String, String>,
) -> Result<Vec<(&'a ParsedStoreApp, String)>, ApiResult> {
    if req.all {
        let mut out = Vec::new();
        for entry in &catalog.apps {
            if let Some(local_ver) = installed_map.get(&entry.id) {
                if is_remote_newer(local_ver, &entry.version) {
                    out.push((entry, local_ver.clone()));
                }
            }
        }
        return Ok(out);
    }

    let Some(raw_target) = req.target.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(err_response(
            400,
            "MISSING_TARGET",
            "请指定要更新的应用目标，或传入 all: true",
        ));
    };
    let resolved = resolve_single_app(app, raw_target)?;
    let Some(entry) = catalog.apps.iter().find(|item| item.id == resolved.id) else {
        return Err(err_response(
            404,
            "APP_NOT_IN_STORE",
            format!("应用「{}」不在商店目录中，无法通过商店更新", resolved.name),
        ));
    };
    let local_ver = installed_map
        .get(&resolved.id)
        .cloned()
        .unwrap_or_else(|| "0.0.0".to_string());
    if !is_remote_newer(&local_ver, &entry.version) {
        return Ok(Vec::new());
    }
    Ok(vec![(entry, local_ver)])
}

async fn wait_for_task(manager: &Arc<StoreTaskManager>, app_id: &str) -> Option<StoreTaskSnapshot> {
    let deadline = Instant::now() + WAIT_MAX_DURATION;
    loop {
        let current = list_store_tasks_inner(manager)
            .into_iter()
            .find(|task| task.app_id == app_id)?;
        if current.status != StoreTaskStatus::Running || Instant::now() >= deadline {
            return Some(current);
        }
        tokio::time::sleep(WAIT_POLL_INTERVAL).await;
    }
}

fn installed_version_map(app: &AppHandle) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(records) = load_registered_app_records(app) else {
        return out;
    };
    for record in records {
        let Some(id) = record.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let version = record
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("0.0.0");
        out.insert(id.to_string(), version.to_string());
    }
    out
}

fn fetch_and_parse_catalog(custom_url: Option<&str>) -> Result<ParsedStoreCatalog, String> {
    let url = custom_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_STORE_CATALOG_URL);
    if !is_https_url(url) && !url.starts_with("http://127.0.0.1:") {
        return Err(format!("商店目录地址必须是 https://（本地测试允许 http://127.0.0.1:）：{url}"));
    }
    let raw: Value = tauri::async_runtime::block_on(async move {
        let client = reqwest::Client::builder()
            .user_agent(format!("fast-window/{}", env!("CARGO_PKG_VERSION")))
            .timeout(CATALOG_FETCH_TIMEOUT)
            .build()
            .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;
        let resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("拉取商店目录失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("拉取商店目录失败: HTTP {}", resp.status().as_u16()));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| format!("解析商店目录 JSON 失败: {e}"))
    })?;
    parse_store_catalog(&raw)
}

pub(crate) fn parse_semver_strict(raw: &str) -> Option<[u64; 3]> {
    let mut out = [0u64; 3];
    let mut count = 0usize;
    for part in raw.trim().split('.') {
        if count >= 3 || part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        out[count] = part.parse::<u64>().ok()?;
        count += 1;
    }
    (count == 3).then_some(out)
}

pub(crate) fn compare_semver(a: [u64; 3], b: [u64; 3]) -> Ordering {
    for i in 0..3 {
        match a[i].cmp(&b[i]) {
            Ordering::Equal => continue,
            ord => return ord,
        }
    }
    Ordering::Equal
}

fn is_remote_newer(local_version: &str, remote_version: &str) -> bool {
    let Some(remote) = parse_semver_strict(remote_version) else {
        return false;
    };
    let Some(local) = parse_semver_strict(local_version) else {
        return true;
    };
    compare_semver(remote, local) == Ordering::Greater
}

pub(crate) fn evaluate_host_update(
    current_version: &str,
    host_entry: Option<&ParsedHostEntry>,
) -> Result<HostUpdateEval, String> {
    let current = parse_semver_strict(current_version)
        .ok_or_else(|| format!("当前宿主版本号不是 x.y.z 格式: {current_version}"))?;
    let Some(entry) = host_entry else {
        return Ok(HostUpdateEval {
            status: HostUpdateStatus::Missing,
            current_version: current_version.to_string(),
            remote_version: None,
            download_url: None,
            sha256: None,
        });
    };
    let remote = parse_semver_strict(&entry.version)
        .ok_or_else(|| format!("远端宿主版本号不是 x.y.z 格式: {}", entry.version))?;
    let status = if compare_semver(remote, current) == Ordering::Greater {
        HostUpdateStatus::Available
    } else {
        HostUpdateStatus::Current
    };
    Ok(HostUpdateEval {
        status,
        current_version: current_version.to_string(),
        remote_version: Some(entry.version.clone()),
        download_url: Some(entry.windows.download_url.clone()),
        sha256: Some(entry.windows.sha256.clone()),
    })
}

pub(crate) fn parse_store_catalog(raw: &Value) -> Result<ParsedStoreCatalog, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "商店目录必须是 JSON 对象".to_string())?;
    let catalog_version = obj
        .get("catalogVersion")
        .and_then(Value::as_u64)
        .ok_or_else(|| "缺少 catalogVersion".to_string())?;
    if catalog_version != 2 {
        return Err(format!("不支持的 catalogVersion: {catalog_version}（仅支持 2）"));
    }
    let generated_at = obj
        .get("generatedAt")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let host = match obj.get("host") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_host_entry(value)?),
    };

    let raw_apps = obj
        .get("apps")
        .and_then(Value::as_array)
        .ok_or_else(|| "catalog.apps 必须是数组".to_string())?;

    let mut apps = Vec::with_capacity(raw_apps.len());
    let mut seen_ids = HashSet::new();
    for (index, item) in raw_apps.iter().enumerate() {
        let parsed = parse_app_entry(item, index)?;
        if !seen_ids.insert(parsed.id.clone()) {
            return Err(format!("商店目录中存在重复应用 id: {}", parsed.id));
        }
        apps.push(parsed);
    }

    Ok(ParsedStoreCatalog {
        catalog_version,
        generated_at,
        host,
        apps,
    })
}

fn parse_asset(value: &Value, label: &str) -> Result<ParsedAsset, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{label} 必须是对象"))?;
    let download_url = required_text(obj, "downloadUrl", label)?;
    if !is_https_url(&download_url) {
        return Err(format!("{label}.downloadUrl 必须以 https:// 开头"));
    }
    let sha = required_text(obj, "sha256", label)?.to_ascii_lowercase();
    let _ = parse_sha256_hex_32(&sha).map_err(|e| format!("{label}.sha256 不合法: {e}"))?;
    let size_bytes = obj.get("sizeBytes").and_then(Value::as_u64);
    Ok(ParsedAsset {
        download_url,
        sha256: sha,
        size_bytes,
    })
}

fn parse_host_entry(value: &Value) -> Result<ParsedHostEntry, String> {
    let obj = value.as_object().ok_or_else(|| "host 必须是对象".to_string())?;
    let id = required_text(obj, "id", "host")?;
    if id != "fast-window" {
        return Err(format!("host.id 必须为 fast-window，收到: {id}"));
    }
    let name = required_text(obj, "name", "host")?;
    let version = required_text(obj, "version", "host")?;
    if parse_semver_strict(&version).is_none() {
        return Err(format!("host.version 不是合法 SemVer: {version}"));
    }
    let win = obj
        .get("platforms")
        .and_then(|p| p.get("windows"))
        .ok_or_else(|| "host 缺少 platforms.windows".to_string())?;
    let installer_type = win
        .get("installerType")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if installer_type != "msi" {
        return Err("host.platforms.windows.installerType 必须为 msi".to_string());
    }
    let windows = parse_asset(win, "host.platforms.windows")?;
    Ok(ParsedHostEntry {
        id,
        name,
        version,
        windows,
    })
}

fn parse_app_entry(value: &Value, index: usize) -> Result<ParsedStoreApp, String> {
    let label = format!("apps[{index}]");
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{label} 必须是对象"))?;
    let id = required_text(obj, "id", &label)?;
    if !is_safe_id(&id) {
        return Err(format!("{label}.id 不合法: {id}"));
    }
    let name = required_text(obj, "name", &label)?;
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let version = required_text(obj, "version", &label)?;
    if parse_semver_strict(&version).is_none() {
        return Err(format!("{label}.version 不是合法 SemVer: {version}"));
    }
    let app_kind = match obj.get("type").and_then(Value::as_str).map(str::trim) {
        None | Some("") | Some("desktop-app") => "desktop-app".to_string(),
        Some("service-app") => "service-app".to_string(),
        Some(other) => return Err(format!("{label}.type 不合法: {other}")),
    };
    let win = obj
        .get("platforms")
        .and_then(|p| p.get("windows"))
        .ok_or_else(|| format!("{label} 缺少 platforms.windows"))?;
    let windows = parse_asset(win, &format!("{label}.platforms.windows"))?;
    Ok(ParsedStoreApp {
        id,
        name,
        description,
        version,
        app_kind,
        windows,
    })
}

fn required_text(obj: &serde_json::Map<String, Value>, key: &str, label: &str) -> Result<String, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("{label}.{key} 不能为空"))
}
