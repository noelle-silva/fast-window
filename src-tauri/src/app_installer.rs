use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use tauri_plugin_global_shortcut::Shortcut;
use tokio::io::AsyncWriteExt;

use crate::app_lifecycle::ServiceDeclaration;
use crate::install_fs::begin_overlay_dir_from_tmp;
use crate::{
    app_apps_dir, ensure_writable_dir, is_https_url, normalize_zip_name, now_ms,
    open_dir_in_file_manager, parse_sha256_hex_32, rand_u32, safe_relative_path, to_hex_lower,
};

mod legacy;

const FW_APP_MANIFEST: &str = "fw-app.json";
const APP_PACKAGE_MAX_ZIP_BYTES: usize = 200 * 1024 * 1024;
const APP_PACKAGE_MAX_EXTRACT_BYTES: usize = 500 * 1024 * 1024;
const APP_PACKAGE_MAX_FILES: usize = 4096;
const APP_MANIFEST_MAX_BYTES: u64 = 256 * 1024;
const APP_ICON_DATA_URL_MAX_LEN: usize = 700 * 1024;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppPackageManifest {
    #[serde(rename = "type")]
    app_type: AppType,
    id: String,
    name: String,
    version: String,
    package: AppPackageSection,
    #[serde(default)]
    service: Option<ServiceDeclaration>,
    #[serde(default)]
    commands: Vec<AppPackageCommand>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppType {
    DesktopApp,
    ServiceApp,
}

impl AppType {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "desktop-app" => Ok(Self::DesktopApp),
            "service-app" => Ok(Self::ServiceApp),
            _ => Err("fw-app.type 必须为 desktop-app 或 service-app".to_string()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::DesktopApp => "desktop-app",
            Self::ServiceApp => "service-app",
        }
    }

    fn is_service(self) -> bool {
        matches!(self, Self::ServiceApp)
    }
}

impl<'de> Deserialize<'de> for AppType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(D::Error::custom)
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppPackageSection {
    windows_executable: String,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppPackageCommand {
    id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hotkey: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppStoreInstallRequest {
    pub(crate) url: String,
    pub(crate) expected_sha256: String,
    pub(crate) expected_id: String,
    pub(crate) expected_version: String,
    pub(crate) install_dir: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppStoreUpdateRequest {
    pub(crate) url: String,
    pub(crate) expected_sha256: String,
    pub(crate) expected_id: String,
    pub(crate) expected_version: String,
}

/// 应用包传输观察器：把「进度上报」与「取消信号」作为同一传输过程的伴生事实，
/// 统一提供给下载与解压原语，避免各步骤各自定义回调与取消检查。
#[derive(Clone)]
pub(crate) struct PackageTaskObserver {
    cancel: Arc<AtomicBool>,
    on_progress: Arc<dyn Fn(u64, Option<u64>) + Send + Sync>,
}

impl PackageTaskObserver {
    pub(crate) fn new(
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(u64, Option<u64>) + Send + Sync>,
    ) -> Self {
        Self { cancel, on_progress }
    }

    pub(crate) fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn progress(&self, done: u64, total: Option<u64>) {
        (self.on_progress)(done, total);
    }
}

pub(crate) const TASK_CANCELED_MESSAGE: &str = "已取消";

/// 安装目标准备结果：请求已归一化，安装容器已通过占用校验。
/// 若命中的是失效记录，`existing_record`/`registry_id` 携带该记录，安装成功后据此覆盖修复。
pub(crate) struct PreparedInstall {
    pub(crate) req: AppStoreInstallRequest,
    pub(crate) app_container: PathBuf,
    pub(crate) existing_record: Option<Value>,
    pub(crate) registry_id: Option<String>,
}

/// 更新目标准备结果：来自已注册应用的登记事实。
pub(crate) struct PreparedUpdate {
    pub(crate) install_req: AppStoreInstallRequest,
    pub(crate) app_container: PathBuf,
    pub(crate) registry_id: String,
    pub(crate) existing_record: Value,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppStoreInstallResult {
    app_id: String,
    version: String,
    path: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledAppInfo {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) path: String,
    pub(crate) icon: String,
    pub(crate) app_kind: String,
    pub(crate) commands: Vec<AppPackageCommand>,
}

pub(crate) struct ExtractedAppPackage {
    tmp_dir: PathBuf,
    manifest: AppPackageManifest,
}

/// 已安装清单的读取结果。旧形态来源走兼容校验（一次性迁移通道，见 legacy 模块）。
struct InstalledManifest {
    manifest: AppPackageManifest,
    legacy: bool,
}

struct ResolvedInstalledApp {
    app_container: PathBuf,
    manifest_dir: PathBuf,
    executable_relative: PathBuf,
    exe_path: PathBuf,
    manifest: AppPackageManifest,
    /// 旧形态来源（一次性迁移通道）：校验与图标解析走兼容降级。
    legacy: bool,
}

struct RegisteredInstalledApp {
    registry_id: String,
    record: Value,
    installed: ResolvedInstalledApp,
}

/// 商店应用三态判定结论：全系统唯一的「商店应用状态」来源。
enum StoreAppState {
    /// 无对应注册记录。
    NotInstalled,
    /// 有注册记录，但记录指向的应用当前不可用（如可执行文件已丢失）。
    Broken(Value),
    /// 已注册且可用。用 Box 避免三态枚举被大结构体整体撑大（其余分支无需承担该体积）。
    Installed(Box<RegisteredInstalledApp>),
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StoreAppStateKind {
    NotInstalled,
    Installed,
    Broken,
}

/// 判定结果的前端视图：只暴露三态结论与已安装版本。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoreAppStateView {
    id: String,
    state: StoreAppStateKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

pub(crate) struct InstalledServiceApp {
    pub(crate) manifest_dir: PathBuf,
    pub(crate) executable_relative: PathBuf,
    pub(crate) executable_path: PathBuf,
    pub(crate) declaration: ServiceDeclaration,
}

impl Drop for ExtractedAppPackage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp_dir);
    }
}

#[tauri::command]
pub(crate) fn get_apps_dir(app: AppHandle) -> Result<String, String> {
    let dir = app_apps_dir(&app);
    ensure_writable_dir(&dir)?;
    Ok(dir.to_string_lossy().to_string())
}

#[tauri::command]
pub(crate) fn open_apps_dir(app: AppHandle) -> Result<(), String> {
    let dir = app_apps_dir(&app);
    ensure_writable_dir(&dir)?;
    open_dir_in_file_manager(&dir)
}

#[tauri::command]
pub(crate) fn pick_app_install_dir(app: AppHandle) -> Result<Option<String>, String> {
    let default_dir = app_apps_dir(&app);
    ensure_writable_dir(&default_dir)?;
    let Some(dir) =
        crate::host_dialog::pick_folder_with_default(&app, "选择 v5 应用安装目录", &default_dir)
    else {
        return Ok(None);
    };
    ensure_writable_dir(&dir)?;
    Ok(Some(dir.to_string_lossy().to_string()))
}

#[tauri::command]
pub(crate) fn inspect_installed_app(exe_path: String) -> Result<InstalledAppInfo, String> {
    let exe_path = PathBuf::from(exe_path.trim());
    resolve_installed_app_info(&exe_path)?
        .ok_or_else(|| "无法定位已安装应用的 fw-app.json，拒绝注册".to_string())
}

/// 按可执行文件定位已安装应用的 fw-app.json，返回清单视图。
/// 应用不在磁盘或清单不可用时返回 None。
pub(crate) fn resolve_installed_app_info(
    exe_path: &Path,
) -> Result<Option<InstalledAppInfo>, String> {
    let Some(installed) = resolve_installed_app_from_exe(exe_path)? else {
        return Ok(None);
    };
    installed_app_info(&installed).map(Some)
}

/// 商店应用状态判定入口：对给定商店条目 id 逐一给出三态结论。
#[tauri::command]
pub(crate) fn inspect_store_app_states(
    app: AppHandle,
    store_ids: Vec<String>,
) -> Result<Vec<StoreAppStateView>, String> {
    let records = crate::app_registry::load_registered_app_records(&app)?;
    store_ids
        .iter()
        .map(|raw_id| {
            let id = raw_id.trim();
            let view = match classify_store_app_state(&records, id)? {
                StoreAppState::Installed(installed) => {
                    let (_, version) = manifest_identity(&installed.installed.manifest)?;
                    StoreAppStateView {
                        id: id.to_string(),
                        state: StoreAppStateKind::Installed,
                        version: Some(version),
                    }
                }
                StoreAppState::Broken(_) => StoreAppStateView {
                    id: id.to_string(),
                    state: StoreAppStateKind::Broken,
                    version: None,
                },
                StoreAppState::NotInstalled => StoreAppStateView {
                    id: id.to_string(),
                    state: StoreAppStateKind::NotInstalled,
                    version: None,
                },
            };
            Ok(view)
        })
        .collect()
}

/// 安装前置准备：归一化请求、确认安装容器可用。
/// 已注册且可用时要求改用更新；失效记录按未安装放行，并携带该记录用于安装后覆盖修复。
pub(crate) fn prepare_install_target(
    app: &AppHandle,
    req: AppStoreInstallRequest,
) -> Result<PreparedInstall, String> {
    let req = normalize_install_request(req)?;
    let (existing_record, registry_id) = match resolve_store_app_state(app, &req.expected_id)? {
        StoreAppState::Installed(_) => {
            return Err("应用已注册，请使用更新操作".to_string());
        }
        StoreAppState::NotInstalled => (None, None),
        StoreAppState::Broken(record) => {
            let registry_id = registered_app_id(&record)?;
            (Some(record), Some(registry_id))
        }
    };

    let install_root = PathBuf::from(req.install_dir.trim());
    ensure_writable_dir(&install_root)?;

    let app_container = crate::app_layout::app_container_dir(&install_root, &req.expected_id);
    // 失效记录的残留目录允许被本次安装覆盖，形成自愈。
    let replaceable = existing_record.as_ref().and_then(record_container_dir);
    validate_install_target_available(&app_container, replaceable.as_deref())?;

    Ok(PreparedInstall {
        req,
        app_container,
        existing_record,
        registry_id,
    })
}

/// 更新前置准备：归一化请求、定位已注册应用的安装容器与登记记录。
pub(crate) fn prepare_update_target(
    app: &AppHandle,
    req: AppStoreUpdateRequest,
) -> Result<PreparedUpdate, String> {
    let req = normalize_update_request(req)?;
    let existing = match resolve_store_app_state(app, &req.expected_id)? {
        StoreAppState::Installed(existing) => *existing,
        StoreAppState::NotInstalled => {
            return Err(format!("注册应用不存在: {}", req.expected_id));
        }
        StoreAppState::Broken(_) => {
            return Err(format!("已注册应用不可用，无法更新: {}", req.expected_id));
        }
    };
    let app_container = existing.installed.app_container.clone();
    if !app_container.is_dir() {
        return Err("已注册应用安装目录不存在，拒绝更新".to_string());
    }

    let install_req = AppStoreInstallRequest {
        url: req.url,
        expected_sha256: req.expected_sha256,
        expected_id: req.expected_id,
        expected_version: req.expected_version,
        install_dir: app_container
            .parent()
            .ok_or_else(|| "已注册应用安装目录没有父目录".to_string())?
            .to_string_lossy()
            .to_string(),
    };
    Ok(PreparedUpdate {
        install_req,
        app_container,
        registry_id: existing.registry_id,
        existing_record: existing.record,
    })
}

fn normalize_install_request(
    req: AppStoreInstallRequest,
) -> Result<AppStoreInstallRequest, String> {
    let url = normalize_https_url(&req.url)?;
    let expected_sha256 = req.expected_sha256.trim().to_string();
    let _ = parse_sha256_hex_32(&expected_sha256)?;
    let expected_id = normalize_app_id(&req.expected_id, "expectedId")?;
    let expected_version = normalize_version(&req.expected_version, "expectedVersion")?;
    let install_dir = req.install_dir.trim().to_string();
    if install_dir.is_empty() {
        return Err("installDir 不能为空".to_string());
    }
    Ok(AppStoreInstallRequest {
        url,
        expected_sha256,
        expected_id,
        expected_version,
        install_dir,
    })
}

fn normalize_update_request(req: AppStoreUpdateRequest) -> Result<AppStoreUpdateRequest, String> {
    let url = normalize_https_url(&req.url)?;
    let expected_sha256 = req.expected_sha256.trim().to_string();
    let _ = parse_sha256_hex_32(&expected_sha256)?;
    let expected_id = normalize_app_id(&req.expected_id, "expectedId")?;
    let expected_version = normalize_version(&req.expected_version, "expectedVersion")?;
    Ok(AppStoreUpdateRequest {
        url,
        expected_sha256,
        expected_id,
        expected_version,
    })
}

fn normalize_https_url(raw: &str) -> Result<String, String> {
    let url = raw.trim().to_string();
    if url.is_empty() {
        return Err("url 不能为空".to_string());
    }
    if !is_https_url(&url) {
        return Err("url 必须以 https:// 开头".to_string());
    }
    Ok(url)
}

fn normalize_app_id(raw: &str, field: &str) -> Result<String, String> {
    let id = raw.trim().to_string();
    if !crate::is_safe_id(&id) {
        return Err(format!("{field} 不合法（仅允许字母/数字/_/-）"));
    }
    Ok(id)
}

fn normalize_version(raw: &str, field: &str) -> Result<String, String> {
    let version = raw.trim().to_string();
    if !is_strict_semver(&version) {
        return Err(format!("{field} 必须是 x.y.z 格式"));
    }
    Ok(version)
}

fn is_strict_semver(version: &str) -> bool {
    let mut parts = version.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [major, minor, patch]
        .iter()
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// 安装容器占用校验。`replaceable_dir` 是失效记录的残留目录：
/// 目标恰为该目录时允许覆盖，避免残留文件阻断自愈安装。
fn validate_install_target_available(
    dst_dir: &Path,
    replaceable_dir: Option<&Path>,
) -> Result<(), String> {
    if !dst_dir.exists() {
        return Ok(());
    }
    if !dst_dir.is_dir() {
        return Err("目标应用路径已存在但不是目录，拒绝覆盖".to_string());
    }
    if replaceable_dir.is_some_and(|dir| same_path(dir, dst_dir)) {
        return Ok(());
    }
    if dst_dir.join(FW_APP_MANIFEST).is_file()
        || crate::app_layout::app_package_dir(dst_dir)
            .join(FW_APP_MANIFEST)
            .is_file()
    {
        return Err("目标应用已存在，请使用更新操作".to_string());
    }
    Err("目标应用目录已存在但不是 Fast Window v5 应用，拒绝覆盖".to_string())
}

/// 从注册记录的可执行文件路径推导应用容器目录（用于识别失效记录的残留目录）。
fn record_container_dir(record: &Value) -> Option<PathBuf> {
    let path = record
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())?;
    let parent = Path::new(path).parent()?;
    if crate::app_layout::is_package_dir(parent) {
        parent.parent().map(Path::to_path_buf)
    } else {
        Some(parent.to_path_buf())
    }
}

fn registered_app_path(value: &Value) -> Result<PathBuf, String> {
    let path = value
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "已注册应用缺少 path".to_string())?;
    let p = PathBuf::from(path);
    if !p.is_file() {
        return Err("已注册应用可执行文件不存在，拒绝更新".to_string());
    }
    Ok(p)
}

fn registered_app_id(value: &Value) -> Result<String, String> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "已注册应用缺少 id".to_string())?;
    normalize_app_id(id, "appId")
}

fn manifest_identity(manifest: &AppPackageManifest) -> Result<(String, String), String> {
    let id = normalize_app_id(&manifest.id, "fw-app.id")?;
    let version = normalize_version(&manifest.version, "fw-app.version")?;
    Ok((id, version))
}

fn validate_manifest_against_self(
    manifest: &AppPackageManifest,
) -> Result<(String, String), String> {
    let (id, version) = manifest_identity(manifest)?;
    validate_package_manifest(manifest, &id, &version)?;
    Ok((id, version))
}

/// 已安装清单身份校验：当前形态走严格全量校验；旧形态只要求基础身份成立
/// （一次性迁移通道，见 legacy 模块）。
fn validate_installed_manifest_identity(
    manifest: &AppPackageManifest,
    legacy: bool,
) -> Result<(String, String), String> {
    if legacy {
        legacy::validate_legacy_manifest_identity(manifest)
    } else {
        validate_manifest_against_self(manifest)
    }
}

fn resolve_installed_app_from_exe(exe_path: &Path) -> Result<Option<ResolvedInstalledApp>, String> {
    if !exe_path.is_file() {
        return Err(format!("应用文件不存在: {}", exe_path.display()));
    }

    let mut dir = exe_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "应用路径没有父目录".to_string())?;

    loop {
        let manifest_path = dir.join(FW_APP_MANIFEST);
        if manifest_path.is_file() {
            let InstalledManifest { manifest, legacy } =
                read_installed_manifest(&manifest_path)?;
            validate_installed_manifest_identity(&manifest, legacy)?;
            if legacy {
                legacy::validate_legacy_entry_file(&dir, &manifest)?;
            } else {
                validate_extracted_app(&dir, &manifest)?;
            }
            let executable_relative =
                safe_relative_path_no_curdir(&manifest.package.windows_executable)?;
            let declared_exe = dir.join(&executable_relative);
            if !same_path(&declared_exe, exe_path) {
                return Err(
                    "所选应用文件不是 fw-app.json 声明的 windowsExecutable，拒绝注册".to_string(),
                );
            }
            let app_container = crate::app_layout::app_container_dir_from_manifest_dir(&dir)?;
            return Ok(Some(ResolvedInstalledApp {
                app_container,
                manifest_dir: dir,
                executable_relative,
                exe_path: declared_exe,
                manifest,
                legacy,
            }));
        }
        if !dir.pop() {
            return Ok(None);
        }
    }
}

/// 从已安装应用的可执行文件向上定位包清单，并取出包内内联的服务声明。
/// 桌面类应用（type=desktop-app）返回 None。
pub(crate) fn resolve_installed_service_app(
    exe_path: &Path,
) -> Result<Option<InstalledServiceApp>, String> {
    let Some(installed) = resolve_installed_app_from_exe(exe_path)? else {
        return Ok(None);
    };
    let Some(declaration) = installed.manifest.service.clone() else {
        return Ok(None);
    };
    Ok(Some(InstalledServiceApp {
        manifest_dir: installed.manifest_dir,
        executable_relative: installed.executable_relative,
        executable_path: installed.exe_path,
        declaration,
    }))
}

fn installed_app_info(installed: &ResolvedInstalledApp) -> Result<InstalledAppInfo, String> {
    let (id, version) =
        validate_installed_manifest_identity(&installed.manifest, installed.legacy)?;
    Ok(InstalledAppInfo {
        id,
        name: installed.manifest.name.trim().to_string(),
        version,
        path: installed.exe_path.to_string_lossy().to_string(),
        icon: resolve_installed_app_icon(installed)?,
        app_kind: installed.manifest.app_type.as_str().to_string(),
        commands: resolve_app_commands(&installed.manifest, &installed.manifest_dir)?,
    })
}

/// 注册记录与它对应的清单事实。
///
/// 记录本身是要落盘的注册内容；其余字段是调用方回传结果时要用的事实，
/// 直接给出比让调用方再从 JSON 里挖一遍更可靠。
pub(crate) struct AppRegistrationRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) version: String,
    pub(crate) app_kind: String,
    pub(crate) record: Value,
}

/// 从一份已安装应用的可执行文件构建注册记录。
///
/// 这里刻意只吐出一份待落盘的记录，不直接写注册表：
/// 写盘仍由 `app_registry` 的 upsert 负责，注册表纪律只有一个出口。
/// 记录字段与前端注册面板一致——名称与图标取清单默认值，宿主快捷命令默认置空，
/// 宿主配置留空由注册表补齐。
pub(crate) fn build_registration_record_from_exe(
    exe_path: &Path,
) -> Result<AppRegistrationRecord, String> {
    let installed = resolve_installed_app_from_exe(exe_path)?
        .ok_or_else(|| "无法定位该应用的 fw-app.json，拒绝注册".to_string())?;
    let info = installed_app_info(&installed)?;

    let mut record = serde_json::Map::new();
    record.insert("id".to_string(), Value::String(info.id.clone()));
    record.insert("name".to_string(), Value::String(info.name.clone()));
    record.insert("icon".to_string(), Value::String(info.icon));
    record.insert("path".to_string(), Value::String(info.path.clone()));
    record.insert("commands".to_string(), Value::Array(Vec::new()));
    record.insert(
        "displayMode".to_string(),
        Value::String("default".to_string()),
    );
    record.insert("autoStart".to_string(), Value::Bool(false));

    Ok(AppRegistrationRecord {
        id: info.id,
        name: info.name,
        path: info.path,
        version: info.version,
        app_kind: info.app_kind,
        record: Value::Object(record),
    })
}

fn registered_record_as_installed_app(value: &Value) -> Result<RegisteredInstalledApp, String> {
    let registry_id = registered_app_id(value)?;
    let exe_path = registered_app_path(value)?;
    let installed = resolve_installed_app_from_exe(&exe_path)?
        .ok_or_else(|| "无法定位已安装应用的 fw-app.json，拒绝商店更新".to_string())?;
    Ok(RegisteredInstalledApp {
        registry_id,
        record: value.clone(),
        installed,
    })
}

/// 商店应用三态判定：全系统唯一的判定源。
/// 结论只取决于注册记录本身，以及记录指向的应用当前是否可用。
/// 记录 id 命中但记录不可解析、或记录 id 与清单 id 不一致时，结论均为「失效」。
fn classify_store_app_state(
    records: &[Value],
    expected_id: &str,
) -> Result<StoreAppState, String> {
    let mut matches = Vec::new();
    let mut broken_record: Option<Value> = None;
    for record in records {
        let registry_id = registered_app_id(record)?;
        let exact_registry_id = registry_id == expected_id;
        let installed = match registered_record_as_installed_app(record) {
            Ok(installed) => installed,
            Err(_) => {
                if exact_registry_id && broken_record.is_none() {
                    broken_record = Some(record.clone());
                }
                continue;
            }
        };

        let (app_id, _) = manifest_identity(&installed.installed.manifest)?;
        if app_id == expected_id {
            matches.push(installed);
        } else if exact_registry_id && broken_record.is_none() {
            broken_record = Some(record.clone());
        }
    }

    if matches.len() > 1 {
        return Err(format!("多个注册应用指向同一个商店应用: {expected_id}"));
    }
    if let Some(installed) = matches.pop() {
        return Ok(StoreAppState::Installed(Box::new(installed)));
    }
    Ok(match broken_record {
        Some(record) => StoreAppState::Broken(record),
        None => StoreAppState::NotInstalled,
    })
}

fn resolve_store_app_state(
    app: &AppHandle,
    expected_id: &str,
) -> Result<StoreAppState, String> {
    let records = crate::app_registry::load_registered_app_records(app)?;
    classify_store_app_state(&records, expected_id)
}

/// 读取已安装清单：先按当前形态解析，失败时经旧形态兼容归一化
/// （一次性迁移通道，见 legacy 模块）。
fn read_installed_manifest(path: &Path) -> Result<InstalledManifest, String> {
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("读取已安装 fw-app.json 失败: {e}"))?;
    if metadata.len() > APP_MANIFEST_MAX_BYTES {
        return Err("已安装 fw-app.json 过大".to_string());
    }
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("读取已安装 fw-app.json 失败: {e}"))?;
    match serde_json::from_str::<AppPackageManifest>(&text) {
        Ok(manifest) => Ok(InstalledManifest {
            manifest,
            legacy: false,
        }),
        Err(current_error) => {
            let manifest_dir = path
                .parent()
                .ok_or_else(|| "已安装 fw-app.json 没有父目录".to_string())?;
            match legacy::parse_legacy_installed_manifest(&text, manifest_dir) {
                legacy::LegacyParseOutcome::Manifest(manifest) => Ok(InstalledManifest {
                    manifest: *manifest,
                    legacy: true,
                }),
                legacy::LegacyParseOutcome::Broken(error) => {
                    Err(format!("已安装 fw-app.json 解析失败（旧形态）: {error}"))
                }
                legacy::LegacyParseOutcome::NotLegacy => {
                    Err(format!("已安装 fw-app.json 解析失败: {current_error}"))
                }
            }
        }
    }
}

/// 下载应用压缩包到临时文件并完成 sha256 校验；取消或失败时清理临时文件。
pub(crate) async fn download_app_package(
    req: &AppStoreInstallRequest,
    observer: &PackageTaskObserver,
) -> Result<PathBuf, String> {
    let apps_dir = PathBuf::from(req.install_dir.trim());
    ensure_writable_dir(&apps_dir)?;
    let expected = parse_sha256_hex_32(&req.expected_sha256)?;
    let stamp = now_ms();
    let rnd = rand_u32(stamp);
    let tmp_zip = apps_dir.join(format!(".tmp-app-download-{stamp}-{rnd:08x}.zip"));
    if tmp_zip.exists() {
        let _ = tokio::fs::remove_file(&tmp_zip).await;
    }

    let client = reqwest::Client::builder()
        .user_agent(format!("fast-window/{}", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15 * 60))
        .build()
        .map_err(|e| format!("创建 http client 失败: {e}"))?;

    let resp = client
        .get(&req.url)
        .send()
        .await
        .map_err(|e| format!("下载失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败: HTTP {}", resp.status().as_u16()));
    }
    let total_bytes = resp.content_length();

    let mut downloaded = 0u64;
    let mut hasher = Sha256::new();
    let mut f = tokio::fs::File::create(&tmp_zip)
        .await
        .map_err(|e| format!("创建临时文件失败: {e}"))?;
    let mut r = resp;
    let download_result: Result<(), String> = async {
        while let Some(chunk) = r
            .chunk()
            .await
            .map_err(|e| format!("读取下载流失败: {e}"))?
        {
            if observer.canceled() {
                return Err(TASK_CANCELED_MESSAGE.to_string());
            }
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > APP_PACKAGE_MAX_ZIP_BYTES as u64 {
                return Err("应用压缩包过大（>200MB）".to_string());
            }
            hasher.update(&chunk);
            f.write_all(&chunk)
                .await
                .map_err(|e| format!("写入临时文件失败: {e}"))?;
            observer.progress(downloaded, total_bytes);
        }
        f.flush()
            .await
            .map_err(|e| format!("写入临时文件失败: {e}"))?;
        Ok(())
    }
    .await;

    if let Err(e) = download_result {
        let _ = tokio::fs::remove_file(&tmp_zip).await;
        return Err(e);
    }

    let actual = hasher.finalize();
    if actual.as_slice() != expected.as_slice() {
        let _ = tokio::fs::remove_file(&tmp_zip).await;
        return Err(format!(
            "sha256 校验失败：expected={}, got={}",
            to_hex_lower(&expected),
            to_hex_lower(actual.as_slice())
        ));
    }

    observer.progress(downloaded, total_bytes.or(Some(downloaded)));
    Ok(tmp_zip)
}

/// 解压并校验应用包；取消或失败时清理临时目录。
pub(crate) fn extract_app_package(
    apps_dir: &Path,
    zip_path: &Path,
    expected_id: &str,
    expected_version: &str,
    observer: &PackageTaskObserver,
) -> Result<ExtractedAppPackage, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| format!("打开压缩包失败: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("解析压缩包失败: {e}"))?;

    let (manifest_idx, manifest_name) = find_fw_app_manifest(&mut zip)?;
    let prefix = manifest_name
        .strip_suffix(FW_APP_MANIFEST)
        .unwrap_or("")
        .to_string();

    let manifest = read_manifest_at(&mut zip, manifest_idx)?;
    validate_package_manifest(&manifest, expected_id, expected_version)?;

    let total_entries = count_extractable_entries(&mut zip, &prefix);
    observer.progress(0, Some(total_entries as u64));

    let stamp = now_ms();
    let tmp_dir = apps_dir.join(format!(".tmp-app-install-{expected_id}-{stamp}"));
    if tmp_dir.exists() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("创建临时目录失败: {e}"))?;

    if let Err(e) = extract_zip_tree(&mut zip, &prefix, &tmp_dir, observer, total_entries) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    if let Err(e) = validate_extracted_app(&tmp_dir, &manifest) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }
    Ok(ExtractedAppPackage { tmp_dir, manifest })
}

/// 统计将实际解压的文件条目数（不含目录），作为解压进度的分母。
fn count_extractable_entries(zip: &mut zip::ZipArchive<std::fs::File>, prefix: &str) -> usize {
    let mut count = 0usize;
    for i in 0..zip.len() {
        let Ok(zf) = zip.by_index(i) else {
            continue;
        };
        if zf.is_dir() {
            continue;
        }
        let name = normalize_zip_name(zf.name());
        if !name.starts_with(prefix) || name[prefix.len()..].is_empty() {
            continue;
        }
        count += 1;
    }
    count
}

fn find_fw_app_manifest(
    zip: &mut zip::ZipArchive<std::fs::File>,
) -> Result<(usize, String), String> {
    let mut manifest_idx = None;
    let mut manifest_name = String::new();
    for i in 0..zip.len() {
        let zf = zip
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败: {e}"))?;
        if zf.is_dir() {
            continue;
        }
        let name = normalize_zip_name(zf.name());
        if name.ends_with(FW_APP_MANIFEST) {
            if manifest_idx.is_some() {
                return Err("压缩包内存在多个 fw-app.json，拒绝安装".to_string());
            }
            manifest_idx = Some(i);
            manifest_name = name;
        }
    }
    let idx = manifest_idx.ok_or_else(|| "压缩包缺少 fw-app.json".to_string())?;
    Ok((idx, manifest_name))
}

fn read_manifest_at(
    zip: &mut zip::ZipArchive<std::fs::File>,
    manifest_idx: usize,
) -> Result<AppPackageManifest, String> {
    let mut mf = zip
        .by_index(manifest_idx)
        .map_err(|e| format!("读取 fw-app.json 失败: {e}"))?;
    let mut manifest_text = String::new();
    mf.read_to_string(&mut manifest_text)
        .map_err(|e| format!("读取 fw-app.json 失败: {e}"))?;
    serde_json::from_str(&manifest_text).map_err(|e| format!("fw-app.json 解析失败: {e}"))
}

fn validate_package_manifest(
    manifest: &AppPackageManifest,
    expected_id: &str,
    expected_version: &str,
) -> Result<(), String> {
    let id = normalize_app_id(&manifest.id, "fw-app.id")?;
    if id != expected_id {
        return Err(format!(
            "fw-app.id 不匹配：expected={}, got={}",
            expected_id, id
        ));
    }
    if manifest.name.trim().is_empty() {
        return Err("fw-app.name 不能为空".to_string());
    }
    let version = normalize_version(&manifest.version, "fw-app.version")?;
    if version != expected_version {
        return Err(format!(
            "fw-app.version 不匹配：expected={}, got={}",
            expected_version, version
        ));
    }
    let exe = safe_relative_path_no_curdir(&manifest.package.windows_executable)?;
    if !exe
        .extension()
        .and_then(|s| s.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
    {
        return Err("fw-app.package.windowsExecutable 必须指向 .exe 文件".to_string());
    }
    validate_icon(manifest.package.icon.as_deref(), "fw-app.package.icon")?;
    validate_app_type_consistency(manifest)?;
    validate_commands(&manifest.commands)?;
    Ok(())
}

/// 校验清单类别与 service 段的一致性：service-app 必带段，desktop-app 不得带段。
fn validate_app_type_consistency(manifest: &AppPackageManifest) -> Result<(), String> {
    match (manifest.app_type.is_service(), manifest.service.is_some()) {
        (true, false) => Err("fw-app.type 为 service-app 时必须提供 service 段".to_string()),
        (false, true) => Err("fw-app.type 为 desktop-app 时不允许提供 service 段".to_string()),
        _ => Ok(()),
    }
}

fn validate_icon(icon: Option<&str>, field: &str) -> Result<(), String> {
    let Some(icon) = icon.map(str::trim).filter(|icon| !icon.is_empty()) else {
        return Ok(());
    };
    if icon.starts_with("data:image/") && icon.len() > APP_ICON_DATA_URL_MAX_LEN {
        return Err(format!("{field} data URL 过大"));
    }
    if icon.starts_with("data:image/") || is_short_icon_text(icon) {
        return Ok(());
    }
    safe_relative_path_no_curdir(icon).map_err(|e| format!("{field} 不合法: {e}"))?;
    Ok(())
}

fn validate_commands(commands: &[AppPackageCommand]) -> Result<(), String> {
    if commands.len() > 128 {
        return Err("fw-app.commands 数量过多".to_string());
    }
    let mut seen = BTreeMap::<String, ()>::new();
    for command in commands {
        let id = normalize_app_id(&command.id, "fw-app.commands.id")?;
        if seen.insert(id.clone(), ()).is_some() {
            return Err(format!("fw-app.commands.id 重复: {id}"));
        }
        let title = command.title.trim();
        if title.is_empty() || title.len() > 80 {
            return Err(format!("fw-app.commands.title 不合法: {id}"));
        }
        validate_icon(
            command.icon.as_deref(),
            &format!("fw-app.commands.icon[{id}]"),
        )?;
        if let Some(hotkey) = command
            .hotkey
            .as_deref()
            .map(str::trim)
            .filter(|hotkey| !hotkey.is_empty())
        {
            hotkey
                .parse::<Shortcut>()
                .map_err(|e| format!("fw-app.commands.hotkey 不合法: {id}, {e}"))?;
        }
    }
    Ok(())
}

fn safe_relative_path_no_curdir(rel: &str) -> Result<PathBuf, String> {
    let p = safe_relative_path(rel)?;
    for c in Path::new(rel).components() {
        if matches!(c, std::path::Component::CurDir) {
            return Err("路径不合法（不允许包含 .）".to_string());
        }
    }
    Ok(p)
}

fn extract_zip_tree(
    zip: &mut zip::ZipArchive<std::fs::File>,
    prefix: &str,
    tmp_dir: &Path,
    observer: &PackageTaskObserver,
    total_entries: usize,
) -> Result<(), String> {
    let mut extracted_bytes = 0usize;
    let mut extracted_files = 0usize;
    for i in 0..zip.len() {
        if observer.canceled() {
            return Err(TASK_CANCELED_MESSAGE.to_string());
        }
        let mut zf = zip
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败: {e}"))?;
        let raw_name = normalize_zip_name(zf.name());
        if !raw_name.starts_with(prefix) {
            continue;
        }
        let rel_raw = raw_name[prefix.len()..].to_string();
        if rel_raw.is_empty() {
            continue;
        }

        if zf.is_dir() {
            let rel = safe_relative_path_no_curdir(&rel_raw)?;
            let full = tmp_dir.join(rel);
            std::fs::create_dir_all(&full).map_err(|e| format!("创建目录失败: {e}"))?;
            continue;
        }

        extracted_files += 1;
        if extracted_files > APP_PACKAGE_MAX_FILES {
            return Err("文件数量过多（>4096）".to_string());
        }
        let rel = safe_relative_path_no_curdir(&rel_raw)?;
        let full = tmp_dir.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        let mut out = std::fs::File::create(&full).map_err(|e| format!("写入文件失败: {e}"))?;
        let copied =
            std::io::copy(&mut zf, &mut out).map_err(|e| format!("解压失败: {e}"))? as usize;
        extracted_bytes = extracted_bytes.saturating_add(copied);
        if extracted_bytes > APP_PACKAGE_MAX_EXTRACT_BYTES {
            return Err("解压后体积过大（>500MB）".to_string());
        }
        observer.progress(extracted_files as u64, Some(total_entries as u64));
    }
    Ok(())
}

fn validate_extracted_app(root: &Path, manifest: &AppPackageManifest) -> Result<(), String> {
    if !root.join(FW_APP_MANIFEST).is_file() {
        return Err("解压后的应用缺少 fw-app.json".to_string());
    }
    let exe = safe_relative_path_no_curdir(&manifest.package.windows_executable)?;
    if !root.join(exe).is_file() {
        return Err("应用入口文件不存在（fw-app.package.windowsExecutable）".to_string());
    }
    if let Some(icon) = manifest.package.icon.as_deref().map(str::trim).filter(|icon| {
        !icon.is_empty() && !icon.starts_with("data:image/") && !is_short_icon_text(icon)
    }) {
        let rel = safe_relative_path_no_curdir(icon)?;
        if !root.join(rel).is_file() {
            return Err("应用图标文件不存在（fw-app.package.icon）".to_string());
        }
    }
    for command in &manifest.commands {
        let Some(icon) = command.icon.as_deref().map(str::trim).filter(|icon| {
            !icon.is_empty() && !icon.starts_with("data:image/") && !is_short_icon_text(icon)
        }) else {
            continue;
        };
        let rel = safe_relative_path_no_curdir(icon)?;
        if !root.join(rel).is_file() {
            return Err(format!(
                "宿主快捷命令图标文件不存在（fw-app.commands.icon）: {}",
                command.id
            ));
        }
    }
    Ok(())
}

pub(crate) async fn install_extracted_app_package(
    app: &AppHandle,
    package: ExtractedAppPackage,
    app_container: PathBuf,
    existing: Option<Value>,
) -> Result<AppStoreInstallResult, String> {
    let app_id = package.manifest.id.trim().to_string();
    let package_dir = crate::app_layout::app_package_dir(&app_container);
    let exe_rel = safe_relative_path_no_curdir(&package.manifest.package.windows_executable)?;
    let exe_path = package_dir.join(exe_rel);
    let record = build_registered_app_record(
        &package.manifest,
        &exe_path,
        &package.tmp_dir,
        existing.as_ref(),
    )?;

    let created_container = prepare_app_container(&app_container)?;
    let tag = format!("app-package-{app_id}");
    let overlay = match begin_overlay_dir_from_tmp(&package_dir, &package.tmp_dir, &tag) {
        Ok(overlay) => overlay,
        Err(error) => {
            cleanup_created_app_container(&app_container, created_container)?;
            return Err(format!("安装应用失败: {error}"));
        }
    };

    let registry_result = match existing.as_ref() {
        Some(existing) => {
            let previous_id = registered_app_id(existing)?;
            crate::app_registry::replace_registered_app_record(app, &previous_id, record)
        }
        None => crate::app_registry::upsert_registered_app_record(app, record),
    };

    if let Err(error) = registry_result {
        let rollback = overlay.rollback().err();
        let cleanup = cleanup_created_app_container(&app_container, created_container).err();
        return Err(match rollback {
            Some(rollback_error) => format_with_cleanup_error(
                format!("注册应用失败: {error}; 回滚失败: {rollback_error}"),
                cleanup,
            ),
            None => format_with_cleanup_error(format!("注册应用失败: {error}"), cleanup),
        });
    }
    overlay.commit()?;

    Ok(AppStoreInstallResult {
        app_id,
        version: package.manifest.version.trim().to_string(),
        path: exe_path.to_string_lossy().to_string(),
    })
}

fn prepare_app_container(app_container: &Path) -> Result<bool, String> {
    if app_container.exists() {
        if app_container.is_dir() {
            return Ok(false);
        }
        return Err("应用安装路径已存在但不是目录，拒绝安装".to_string());
    }
    std::fs::create_dir_all(app_container).map_err(|e| format!("创建应用容器目录失败: {e}"))?;
    Ok(true)
}

fn cleanup_created_app_container(app_container: &Path, created: bool) -> Result<(), String> {
    if !created {
        return Ok(());
    }
    match std::fs::remove_dir(app_container) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("清理应用容器目录失败: {e}")),
    }
}

fn format_with_cleanup_error(message: String, cleanup: Option<String>) -> String {
    match cleanup {
        Some(cleanup_error) => format!("{message}; {cleanup_error}"),
        None => message,
    }
}

/// 组装注册记录：写入注册事实（id、path）并原样保留既有注册信息。
/// 首次安装时由应用清单提供名称与图标默认值，宿主快捷命令默认置空不自动添加；
/// 后续商店更新只更新注册事实，不覆盖注册信息里用户可编辑的内容（含已登记的快捷命令）。
fn build_registered_app_record(
    manifest: &AppPackageManifest,
    registry_exe_path: &Path,
    package_root: &Path,
    existing: Option<&Value>,
) -> Result<Value, String> {
    let mut record = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    record.insert(
        "id".to_string(),
        Value::String(manifest.id.trim().to_string()),
    );
    record.insert(
        "path".to_string(),
        Value::String(registry_exe_path.to_string_lossy().to_string()),
    );

    if existing.is_none() {
        // 首次安装：名称与图标以清单为默认值写入，宿主快捷命令默认为空，待用户按需登记。
        record.insert(
            "name".to_string(),
            Value::String(manifest.name.trim().to_string()),
        );
        let exe_rel = safe_relative_path_no_curdir(&manifest.package.windows_executable)?;
        let resolve_exe = package_root.join(&exe_rel);
        let icon = resolve_app_icon(manifest, package_root, &resolve_exe)?;
        record.insert("icon".to_string(), Value::String(icon));
        record.insert("commands".to_string(), Value::Array(Vec::new()));
    }

    Ok(Value::Object(record))
}

fn resolve_installed_app_icon(installed: &ResolvedInstalledApp) -> Result<String, String> {
    match resolve_app_icon(
        &installed.manifest,
        &installed.manifest_dir,
        &installed.exe_path,
    ) {
        Ok(icon) => Ok(icon),
        Err(error) if installed.legacy => {
            // 一次性迁移通道：历史包图标提取失败不阻断识别，界面按名称回退。
            eprintln!("[app-installer] 旧形态应用图标解析失败，降级为空图标: {error}");
            Ok(String::new())
        }
        Err(error) => Err(error),
    }
}

fn resolve_app_icon(
    manifest: &AppPackageManifest,
    app_root: &Path,
    exe_path: &Path,
) -> Result<String, String> {
    if let Some(icon) = manifest
        .package
        .icon
        .as_deref()
        .map(str::trim)
        .filter(|icon| !icon.is_empty())
    {
        return resolve_manifest_icon(icon, app_root, "应用图标");
    }
    crate::thumbnails::file_thumbnail_png_data_url(exe_path, 64, 64)
        .map_err(|e| format!("提取应用图标失败: {e}"))
}

fn resolve_app_commands(
    manifest: &AppPackageManifest,
    app_root: &Path,
) -> Result<Vec<AppPackageCommand>, String> {
    manifest
        .commands
        .iter()
        .map(|command| {
            let icon = match command
                .icon
                .as_deref()
                .map(str::trim)
                .filter(|icon| !icon.is_empty())
            {
                Some(icon) if icon.starts_with("data:image/") || is_short_icon_text(icon) => {
                    Some(icon.to_string())
                }
                Some(icon) => Some(resolve_manifest_icon(icon, app_root, "宿主快捷命令图标")?),
                None => None,
            };
            Ok(AppPackageCommand {
                id: command.id.trim().to_string(),
                title: command.title.trim().to_string(),
                icon,
                hotkey: command
                    .hotkey
                    .as_deref()
                    .map(str::trim)
                    .filter(|hotkey| !hotkey.is_empty())
                    .map(str::to_string),
            })
        })
        .collect()
}

fn resolve_manifest_icon(icon: &str, app_root: &Path, label: &str) -> Result<String, String> {
    if icon.starts_with("data:image/") || is_short_icon_text(icon) {
        return Ok(icon.to_string());
    }
    let rel = safe_relative_path_no_curdir(icon)?;
    let full = app_root.join(rel);
    let bytes = std::fs::read(&full).map_err(|e| format!("读取{label}失败: {e}"))?;
    if bytes.len() > 512 * 1024 {
        return Err(format!("{label}过大（>512KB）"));
    }
    let mime = image_mime_by_ext(&full);
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:{mime};base64,{b64}"))
}

fn is_short_icon_text(icon: &str) -> bool {
    icon.len() <= 8
        && !icon.contains('/')
        && !icon.contains('\\')
        && !icon.contains('.')
        && !icon.contains(':')
}

fn image_mime_by_ext(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        _ => "image/png",
    }
}

pub(crate) fn resolve_installed_app_icon_data_url(exe_path: &Path) -> Option<String> {
    let cap_path =
        crate::service_platform::declaration::resolve_declaration_path_from_exe(exe_path)?;
    let manifest_dir = cap_path.parent()?;
    let manifest_path = manifest_dir.join(FW_APP_MANIFEST);
    let text = std::fs::read_to_string(&manifest_path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let raw_icon = value
        .get("package")
        .and_then(|pkg| pkg.get("icon"))
        .and_then(Value::as_str)
        .or_else(|| value.get("icon").and_then(Value::as_str))
        .map(str::trim)
        .filter(|icon| !icon.is_empty())?;
    resolve_manifest_icon(raw_icon, manifest_dir, "应用图标")
        .ok()
        .filter(|url| url.starts_with("data:image/"))
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_manifest(text: &str) -> AppPackageManifest {
        serde_json::from_str(text).expect("清单应可解析")
    }

    fn service_manifest() -> AppPackageManifest {
        parse_manifest(
            r#"{
                "type": "service-app",
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "package": { "windowsExecutable": "eucli-box.exe" },
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" }
                }
            }"#,
        )
    }

    fn desktop_manifest() -> AppPackageManifest {
        parse_manifest(
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "demo-app",
                "version": "0.1.0",
                "package": { "windowsExecutable": "demo-app.exe" }
            }"#,
        )
    }

    #[test]
    fn parses_service_app_and_reports_kind() {
        let manifest = service_manifest();

        assert_eq!(manifest.app_type.as_str(), "service-app");
        assert!(manifest.service.is_some());
        assert!(validate_app_type_consistency(&manifest).is_ok());
    }

    #[test]
    fn desktop_manifest_is_desktop_app() {
        let manifest = desktop_manifest();

        assert_eq!(manifest.app_type.as_str(), "desktop-app");
        assert!(manifest.service.is_none());
        assert!(validate_app_type_consistency(&manifest).is_ok());
    }

    #[test]
    fn rejects_unknown_app_type() {
        let error = serde_json::from_str::<AppPackageManifest>(
            r#"{
                "type": "daemon-app",
                "id": "demo-app",
                "name": "demo-app",
                "version": "0.1.0",
                "package": { "windowsExecutable": "demo-app.exe" }
            }"#,
        )
        .err()
        .expect("未知类别应解析失败")
        .to_string();

        assert!(
            error.contains("fw-app.type 必须为 desktop-app 或 service-app"),
            "{error}"
        );
    }

    #[test]
    fn rejects_service_app_without_service_section() {
        let manifest = parse_manifest(
            r#"{
                "type": "service-app",
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "package": { "windowsExecutable": "eucli-box.exe" }
            }"#,
        );

        assert_eq!(
            validate_app_type_consistency(&manifest).unwrap_err(),
            "fw-app.type 为 service-app 时必须提供 service 段"
        );
    }

    #[test]
    fn rejects_desktop_app_with_service_section() {
        let manifest = parse_manifest(
            r#"{
                "type": "desktop-app",
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "package": { "windowsExecutable": "eucli-box.exe" },
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" }
                }
            }"#,
        );

        assert_eq!(
            validate_app_type_consistency(&manifest).unwrap_err(),
            "fw-app.type 为 desktop-app 时不允许提供 service 段"
        );
    }

    fn write_test_package(root: &Path, manifest: &str) -> (PathBuf, PathBuf) {
        let package_dir = root.join("eucli-box").join("package");
        std::fs::create_dir_all(&package_dir).expect("创建测试目录失败");
        std::fs::write(package_dir.join(FW_APP_MANIFEST), manifest).expect("写入清单失败");
        let exe_path = package_dir.join("eucli-box.exe");
        std::fs::write(&exe_path, b"").expect("写入可执行文件失败");
        (package_dir, exe_path)
    }

    #[test]
    fn resolves_service_app_with_inline_declaration() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-service-app-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (package_dir, exe_path) = write_test_package(
            &root,
            r#"{
                "type": "service-app",
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "package": { "windowsExecutable": "eucli-box.exe" },
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" }
                }
            }"#,
        );

        let app = resolve_installed_service_app(&exe_path)
            .expect("解析服务应用失败")
            .expect("服务应用应解析出内联声明");

        assert_eq!(app.manifest_dir, package_dir);
        assert_eq!(app.executable_relative, PathBuf::from("eucli-box.exe"));
        assert_eq!(app.executable_path, package_dir.join("eucli-box.exe"));
        assert_eq!(app.declaration.ready_match, "is ready");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_no_service_app_for_desktop_app() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-desktop-app-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_test_package(
            &root,
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "demo-app",
                "version": "0.1.0",
                "package": { "windowsExecutable": "eucli-box.exe" }
            }"#,
        );

        let app = resolve_installed_service_app(&exe_path).expect("解析服务应用失败");

        assert!(app.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 旧形态（一次性迁移通道）单测夹具：扁平清单 + demo-app.exe。
    fn write_legacy_test_package(root: &Path, manifest: &str) -> (PathBuf, PathBuf) {
        let package_dir = root.join("demo-app").join("package");
        std::fs::create_dir_all(&package_dir).expect("创建测试目录失败");
        std::fs::write(package_dir.join(FW_APP_MANIFEST), manifest).expect("写入清单失败");
        let exe_path = package_dir.join("demo-app.exe");
        std::fs::write(&exe_path, b"").expect("写入可执行文件失败");
        (package_dir, exe_path)
    }

    #[test]
    fn legacy_flat_manifest_is_rejected_by_install_validation() {
        let error = serde_json::from_str::<AppPackageManifest>(
            r#"{
                "id": "demo-app",
                "name": "demo-app",
                "version": "0.1.0",
                "windowsExecutable": "demo-app.exe"
            }"#,
        )
        .err()
        .expect("旧形态不属于安装校验的新形态")
        .to_string();

        assert!(error.contains("type"), "{error}");
    }

    #[test]
    fn resolves_legacy_installed_app_info() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-info-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "windowsExecutable": "demo-app.exe",
                "icon": "D",
                "commands": [{ "id": "open", "title": "Open" }]
            }"#,
        );

        let info = resolve_installed_app_info(&exe_path)
            .expect("解析旧形态应用失败")
            .expect("旧形态应用应被识别为已安装");

        assert_eq!(info.id, "demo-app");
        assert_eq!(info.name, "Demo App");
        assert_eq!(info.version, "0.1.0");
        assert_eq!(info.app_kind, "desktop-app");
        assert_eq!(info.icon, "D");
        assert_eq!(info.commands.len(), 1);
        assert_eq!(info.path, exe_path.to_string_lossy());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_current_manifest_without_legacy_channel() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-current-reader-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (package_dir, _exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "package": { "windowsExecutable": "demo-app.exe" }
            }"#,
        );

        let installed =
            read_installed_manifest(&package_dir.join(FW_APP_MANIFEST)).expect("读取清单失败");

        assert!(!installed.legacy);
        assert_eq!(installed.manifest.id, "demo-app");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_legacy_installed_service_app() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-service-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "windowsExecutable": "demo-app.exe",
                "service": "fw-app.service.json"
            }"#,
        );
        std::fs::write(
            package_dir.join("fw-app.service.json"),
            r#"{
                "start": { "executable": "demo-app.exe" },
                "ready": { "type": "log", "match": "is ready" },
                "stop": { "type": "terminate" }
            }"#,
        )
        .expect("写入服务声明失败");

        let app = resolve_installed_service_app(&exe_path)
            .expect("解析旧形态服务应用失败")
            .expect("旧形态服务应用应解析出声明");

        assert_eq!(app.declaration.ready_match, "is ready");
        assert_eq!(app.executable_path, exe_path);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_service_manifest_without_declaration_is_still_installed() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-service-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "windowsExecutable": "demo-app.exe",
                "service": "fw-app.service.json"
            }"#,
        );

        let info = resolve_installed_app_info(&exe_path)
            .expect("解析旧形态服务应用失败")
            .expect("声明缺失时仍应识别为已安装");

        assert_eq!(info.app_kind, "service-app");
        assert!(resolve_installed_service_app(&exe_path)
            .expect("定位服务应用失败")
            .is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_legacy_installed_app_with_broken_identity() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-broken-identity-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "demo-app",
                "name": "Demo App",
                "version": "v1.0",
                "windowsExecutable": "demo-app.exe"
            }"#,
        );

        let error = resolve_installed_app_info(&exe_path)
            .err()
            .expect("应拒绝旧形态应用");

        assert!(error.contains("x.y.z"), "{error}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_legacy_installed_app_when_declared_entry_missing() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-entry-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "windowsExecutable": "other.exe"
            }"#,
        );

        let error = resolve_installed_app_info(&exe_path)
            .err()
            .expect("应拒绝旧形态应用");

        assert!(error.contains("应用入口文件不存在"), "{error}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn locates_legacy_installed_app_from_registered_record() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-record-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "windowsExecutable": "demo-app.exe"
            }"#,
        );
        let record = serde_json::json!({
            "id": "demo-app",
            "path": exe_path.to_string_lossy(),
            "hotkey": "Alt+A"
        });

        let located =
            registered_record_as_installed_app(&record).expect("定位旧形态已注册应用失败");

        assert_eq!(located.registry_id, "demo-app");
        assert_eq!(located.installed.manifest.id, "demo-app");
        assert!(located.installed.legacy);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn broken_legacy_manifest_reports_legacy_parse_error() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-legacy-broken-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_legacy_test_package(
            &root,
            r#"{ "windowsExecutable": "demo-app.exe", "id": "demo-app" }"#,
        );

        let error = resolve_installed_app_info(&exe_path)
            .err()
            .expect("应拒绝旧形态应用");

        assert!(
            error.starts_with("已安装 fw-app.json 解析失败（旧形态）"),
            "{error}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn store_state_view_serializes_to_frontend_contract() {
        let view = StoreAppStateView {
            id: "demo-app".to_string(),
            state: StoreAppStateKind::Broken,
            version: None,
        };

        let value = serde_json::to_value(&view).expect("视图应可序列化");
        assert_eq!(value["id"], "demo-app");
        assert_eq!(value["state"], "broken");
        assert!(value.get("version").is_none());
    }

    #[test]
    fn store_state_is_not_installed_without_record() {
        let state = classify_store_app_state(&[], "demo-app").expect("判定失败");

        assert!(matches!(state, StoreAppState::NotInstalled));
    }

    #[test]
    fn store_state_is_broken_when_record_file_missing() {
        let record = serde_json::json!({
            "id": "demo-app",
            "path": "C:/definitely-missing/demo-app.exe"
        });

        let state = classify_store_app_state(&[record], "demo-app").expect("判定失败");

        assert!(matches!(state, StoreAppState::Broken(_)));
    }

    #[test]
    fn store_state_is_installed_for_usable_record() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-store-state-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_test_package(
            &root,
            r#"{
                "type": "service-app",
                "id": "eucli-box",
                "name": "eucli-box",
                "version": "0.1.2",
                "package": { "windowsExecutable": "eucli-box.exe" },
                "service": {
                    "ready": { "type": "log", "match": "is ready" },
                    "stop": { "type": "terminate" }
                }
            }"#,
        );
        let record = serde_json::json!({
            "id": "eucli-box",
            "path": exe_path.to_string_lossy()
        });

        let state = classify_store_app_state(&[record], "eucli-box").expect("判定失败");

        match state {
            StoreAppState::Installed(app) => assert_eq!(app.registry_id, "eucli-box"),
            _ => panic!("应判定为已安装"),
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn first_install_seeds_app_content_without_default_commands() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-seed-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("创建测试目录失败");
        let manifest = parse_manifest(
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "package": { "windowsExecutable": "demo-app.exe", "icon": "D" },
                "commands": [{ "id": "open", "title": "Open" }]
            }"#,
        );
        let exe_path = root.join("demo-app.exe");

        let record = build_registered_app_record(&manifest, &exe_path, &root, None)
            .expect("首次安装应组装注册记录");

        assert_eq!(record["id"], "demo-app");
        assert_eq!(
            record["path"].as_str(),
            Some(exe_path.to_string_lossy().as_ref())
        );
        assert_eq!(record["name"], "Demo App");
        assert_eq!(record["icon"], "D");
        assert_eq!(
            record["commands"].as_array().map(Vec::len),
            Some(0),
            "首次安装默认不应自动添加快捷图标"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn build_registration_record_from_exe_defaults_commands_to_empty() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-register-empty-commands-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (_package_dir, exe_path) = write_test_package(
            &root,
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "package": { "windowsExecutable": "eucli-box.exe", "icon": "D" },
                "commands": [
                    { "id": "open", "title": "Open" },
                    { "id": "search", "title": "Search" }
                ]
            }"#,
        );

        let registration =
            build_registration_record_from_exe(&exe_path).expect("构建注册记录失败");

        assert_eq!(registration.id, "demo-app");
        assert_eq!(registration.name, "Demo App");
        assert_eq!(
            registration.record["commands"].as_array().map(Vec::len),
            Some(0),
            "直接按可执行文件注册时默认不应自动添加快捷图标"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_preserves_registered_app_content() {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-test-preserve-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("创建测试目录失败");
        let manifest = parse_manifest(
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "New Name",
                "version": "0.2.0",
                "package": { "windowsExecutable": "demo-app.exe", "icon": "N" },
                "commands": [{ "id": "open", "title": "New Open" }]
            }"#,
        );
        let exe_path = root.join("demo-app.exe");
        let existing = serde_json::json!({
            "id": "demo-app",
            "path": "C:/old/demo-app.exe",
            "name": "用户改名",
            "icon": "用户图标",
            "displayMode": "top",
            "commands": [{ "id": "open", "title": "用户命令" }]
        });

        let record = build_registered_app_record(&manifest, &exe_path, &root, Some(&existing))
            .expect("更新应组装注册记录");

        assert_eq!(
            record["path"].as_str(),
            Some(exe_path.to_string_lossy().as_ref())
        );
        assert_eq!(record["name"], "用户改名");
        assert_eq!(record["icon"], "用户图标");
        assert_eq!(record["displayMode"], "top");
        assert_eq!(record["commands"][0]["title"], "用户命令");

        let _ = std::fs::remove_dir_all(&root);
    }

    // === 覆盖升级与破包拦截集成测试 ===
    //
    // 这些用例只驱动真实的文件系统与真实的 zip 解析路径：
    // 升级必须只覆盖 package/ 内的程序文件，容器级用户数据保持原样；
    // 破损包必须在写入既有版本之前被拒绝，且不留下临时目录。

    fn test_observer() -> PackageTaskObserver {
        PackageTaskObserver::new(Arc::new(AtomicBool::new(false)), Arc::new(|_, _| {}))
    }

    fn unique_test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "fw-app-installer-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("创建测试根目录失败");
        root
    }

    /// `ExtractedAppPackage` 不实现 Debug，失败断言统一走这个入口。
    fn expect_extract_error(
        result: Result<ExtractedAppPackage, String>,
        message: &str,
    ) -> String {
        match result {
            Ok(_) => panic!("{message}"),
            Err(error) => error,
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write as _;

        let file = std::fs::File::create(path).expect("创建测试 zip 失败");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, options).expect("写入 zip 条目失败");
            writer.write_all(bytes).expect("写入 zip 内容失败");
        }
        writer.finish().expect("完成测试 zip 失败");
    }

    struct InstalledFixture {
        root: PathBuf,
        apps_dir: PathBuf,
        container_dir: PathBuf,
        package_dir: PathBuf,
        exe_path: PathBuf,
    }

    // 临时现场跟着 fixture 生命周期回收：无论用例成功还是断言失败都不留垃圾。
    impl Drop for InstalledFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// 造一份「已安装 v0.1.0 + 用户数据」的现场，供升级与破包用例共用。
    fn installed_app_fixture(name: &str) -> InstalledFixture {
        let root = unique_test_root(name);
        let apps_dir = root.join("apps");
        let container_dir = apps_dir.join("demo-app");
        let package_dir = container_dir.join("package");
        std::fs::create_dir_all(&package_dir).expect("创建应用包目录失败");
        std::fs::write(
            package_dir.join(FW_APP_MANIFEST),
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.1.0",
                "package": { "windowsExecutable": "demo-app.exe", "icon": "D" }
            }"#,
        )
        .expect("写入旧版本清单失败");
        let exe_path = package_dir.join("demo-app.exe");
        std::fs::write(&exe_path, b"installed-v1").expect("写入旧版本可执行文件失败");
        std::fs::create_dir_all(container_dir.join("user-data")).expect("创建用户数据目录失败");
        std::fs::write(container_dir.join("user-data").join("settings.json"), b"{\"theme\":\"dark\"}")
            .expect("写入用户数据失败");
        std::fs::create_dir_all(container_dir.join("assets")).expect("创建资产目录失败");
        std::fs::write(container_dir.join("assets").join("user.bin"), b"user-asset")
            .expect("写入用户资产失败");
        InstalledFixture {
            root,
            apps_dir,
            container_dir,
            package_dir,
            exe_path,
        }
    }

    #[test]
    fn upgrade_overlay_replaces_program_files_and_preserves_user_data() {
        let fixture = installed_app_fixture("upgrade-overlay");
        let staged = fixture.container_dir.join(".staged-package");
        std::fs::create_dir_all(&staged).expect("创建升级包目录失败");
        std::fs::write(
            staged.join(FW_APP_MANIFEST),
            r#"{
                "type": "desktop-app",
                "id": "demo-app",
                "name": "Demo App",
                "version": "0.2.0",
                "package": { "windowsExecutable": "demo-app.exe", "icon": "D" }
            }"#,
        )
        .expect("写入新版本清单失败");
        std::fs::write(staged.join("demo-app.exe"), b"installed-v2").expect("写入新版本可执行文件失败");
        std::fs::write(staged.join("new-file.txt"), b"new-file").expect("写入新增文件失败");
        std::fs::write(fixture.package_dir.join("legacy-readme.txt"), b"keep-me")
            .expect("写入旧包内非覆盖文件失败");

        let overlay =
            begin_overlay_dir_from_tmp(&fixture.package_dir, &staged, "app-package-demo-app")
                .expect("覆盖升级应成功");
        overlay.commit().expect("提交覆盖升级失败");

        assert_eq!(
            std::fs::read_to_string(&fixture.exe_path).expect("读取升级后可执行文件失败"),
            "installed-v2",
            "程序文件必须被新版本覆盖"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.container_dir.join("user-data").join("settings.json"))
                .expect("读取用户数据失败"),
            "{\"theme\":\"dark\"}",
            "升级绝不能清理用户数据"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.container_dir.join("assets").join("user.bin"))
                .expect("读取用户资产失败"),
            "user-asset",
            "升级绝不能清理本地资产"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.package_dir.join("legacy-readme.txt"))
                .expect("读取旧包文件失败"),
            "keep-me",
            "逐文件覆盖不应删除包内未被新包声明的旧文件"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.package_dir.join("new-file.txt"))
                .expect("读取新增文件失败"),
            "new-file"
        );
    }

    #[test]
    fn rejects_path_traversal_package_without_touching_installed_version() {
        let fixture = installed_app_fixture("path-traversal");
        let zip_path = fixture.apps_dir.join("..").join("malicious.zip");
        write_zip(
            &zip_path,
            &[
                (
                    FW_APP_MANIFEST,
                    br#"{
                        "type": "desktop-app",
                        "id": "demo-app",
                        "name": "Demo App",
                        "version": "0.2.0",
                        "package": { "windowsExecutable": "demo-app.exe", "icon": "D" }
                    }"#,
                ),
                ("demo-app.exe", b"installed-v2"),
                ("../escaped.txt", b"escaped"),
            ],
        );

        let error = expect_extract_error(
            extract_app_package(
                &fixture.apps_dir,
                &zip_path,
                "demo-app",
                "0.2.0",
                &test_observer(),
            ),
            "路径穿越包必须被拒绝",
        );

        assert!(error.contains("路径不合法"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&fixture.exe_path).expect("读取既有版本失败"),
            "installed-v1",
            "拒装不得改动既有版本"
        );
        assert!(!fixture.apps_dir.join("escaped.txt").exists());
        assert!(!fixture.apps_dir.parent().unwrap().join("escaped.txt").exists());
        assert_no_install_temp_dirs(&fixture.apps_dir);
    }

    #[test]
    fn rejects_corrupt_zip_without_touching_installed_version() {
        let fixture = installed_app_fixture("corrupt-zip");
        let zip_path = fixture.apps_dir.join("corrupt.zip");
        std::fs::write(&zip_path, b"this-is-not-a-zip").expect("写入损坏包失败");

        let error = expect_extract_error(
            extract_app_package(
                &fixture.apps_dir,
                &zip_path,
                "demo-app",
                "0.2.0",
                &test_observer(),
            ),
            "损坏 zip 必须被拒绝",
        );

        assert!(error.contains("解析压缩包失败"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&fixture.exe_path).expect("读取既有版本失败"),
            "installed-v1"
        );
        assert_no_install_temp_dirs(&fixture.apps_dir);
    }

    #[test]
    fn rejects_identity_mismatch_without_touching_installed_version() {
        let fixture = installed_app_fixture("identity-mismatch");
        let zip_path = fixture.apps_dir.join("mismatch.zip");
        write_zip(
            &zip_path,
            &[
                (
                    FW_APP_MANIFEST,
                    br#"{
                        "type": "desktop-app",
                        "id": "other-app",
                        "name": "Other App",
                        "version": "0.2.0",
                        "package": { "windowsExecutable": "other-app.exe" }
                    }"#,
                ),
                ("other-app.exe", b"other"),
            ],
        );

        let error = expect_extract_error(
            extract_app_package(
                &fixture.apps_dir,
                &zip_path,
                "demo-app",
                "0.2.0",
                &test_observer(),
            ),
            "身份不匹配包必须被拒绝",
        );

        assert!(error.contains("fw-app.id 不匹配"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&fixture.exe_path).expect("读取既有版本失败"),
            "installed-v1"
        );
        assert_no_install_temp_dirs(&fixture.apps_dir);
    }

    #[test]
    fn rejects_version_mismatch_without_touching_installed_version() {
        let fixture = installed_app_fixture("version-mismatch");
        let zip_path = fixture.apps_dir.join("version-mismatch.zip");
        write_zip(
            &zip_path,
            &[
                (
                    FW_APP_MANIFEST,
                    br#"{
                        "type": "desktop-app",
                        "id": "demo-app",
                        "name": "Demo App",
                        "version": "9.9.9",
                        "package": { "windowsExecutable": "demo-app.exe" }
                    }"#,
                ),
                ("demo-app.exe", b"installed-v2"),
            ],
        );

        let error = expect_extract_error(
            extract_app_package(
                &fixture.apps_dir,
                &zip_path,
                "demo-app",
                "0.2.0",
                &test_observer(),
            ),
            "版本不匹配包必须被拒绝",
        );

        assert!(error.contains("fw-app.version 不匹配"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&fixture.exe_path).expect("读取既有版本失败"),
            "installed-v1"
        );
        assert_no_install_temp_dirs(&fixture.apps_dir);
    }

    fn assert_no_install_temp_dirs(apps_dir: &Path) {
        let leftovers: Vec<String> = std::fs::read_dir(apps_dir)
            .expect("读取安装根目录失败")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".tmp-app-install-"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时解压目录：{leftovers:?}");
    }
}

#[cfg(test)]
mod property_tests {
    use super::{
        is_strict_semver, manifest_identity, normalize_app_id, normalize_https_url,
        normalize_version, safe_relative_path_no_curdir, validate_package_manifest,
        AppPackageCommand, AppPackageManifest, AppPackageSection, AppType,
    };
    use proptest::prelude::*;

    fn manifest_with(
        id: &str,
        version: &str,
        executable: &str,
        commands: Vec<AppPackageCommand>,
    ) -> AppPackageManifest {
        AppPackageManifest {
            app_type: AppType::DesktopApp,
            id: id.to_string(),
            name: "Demo App".to_string(),
            version: version.to_string(),
            package: AppPackageSection {
                windows_executable: executable.to_string(),
                icon: None,
            },
            service: None,
            commands,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn app_id_normalization_accepts_exactly_trimmed_safe_ids(raw in ".{0,64}") {
            let trimmed = raw.trim();
            let expected = !trimmed.is_empty()
                && trimmed
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
            let normalized = normalize_app_id(&raw, "appId");
            prop_assert_eq!(normalized.is_ok(), expected);
            if let Ok(id) = normalized {
                prop_assert_eq!(id, trimmed);
            }
        }

        #[test]
        fn https_url_normalization_only_accepts_trimmed_https(raw in ".*") {
            let expected = raw.trim().to_ascii_lowercase().starts_with("https://");
            let normalized = normalize_https_url(&raw);
            prop_assert_eq!(normalized.is_ok(), expected);
            if let Ok(url) = normalized {
                prop_assert_eq!(url, raw.trim());
            }
        }

        #[test]
        fn strict_semver_accepts_exactly_three_non_empty_digit_segments(raw in ".{0,64}") {
            let trimmed = raw.trim();
            let segments: Vec<&str> = trimmed.split('.').collect();
            let expected = segments.len() == 3
                && segments
                    .iter()
                    .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()));
            prop_assert_eq!(normalize_version(&raw, "version").is_ok(), expected);
            prop_assert_eq!(is_strict_semver(trimmed), expected);
        }

        #[test]
        fn manifest_identity_accepts_safe_ids_and_strict_versions(
            id in "[A-Za-z0-9_-]{1,16}",
            version in r"[0-9]{1,6}\.[0-9]{1,6}\.[0-9]{1,6}",
        ) {
            let manifest = manifest_with(&id, &version, "demo.exe", Vec::new());
            let (normalized_id, normalized_version) =
                manifest_identity(&manifest).map_err(TestCaseError::fail)?;
            prop_assert_eq!(&normalized_id, &id);
            prop_assert_eq!(&normalized_version, &version);
            prop_assert!(
                validate_package_manifest(&manifest, &normalized_id, &normalized_version).is_ok()
            );
        }

        #[test]
        fn executable_path_must_be_relative_and_end_with_exe(executable in ".*") {
            let manifest = manifest_with("demo-app", "1.2.3", &executable, Vec::new());
            let result = validate_package_manifest(&manifest, "demo-app", "1.2.3");
            let path = std::path::Path::new(executable.as_str());
            let expected = !path.as_os_str().is_empty()
                && !path.is_absolute()
                && path
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_)))
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
            prop_assert_eq!(result.is_ok(), expected);
            // 路径安全层只拒绝绝对路径与 `..`；空路径留给清单校验按「缺 exe」拒绝。
            prop_assert_eq!(safe_relative_path_no_curdir(&executable).is_ok(), {
                !path.is_absolute()
                    && path
                        .components()
                        .all(|component| matches!(component, std::path::Component::Normal(_)))
            });
        }

        #[test]
        fn command_title_must_be_trimmed_non_empty_and_bounded(
            command_id in "[A-Za-z0-9_-]{1,16}",
            title in ".{0,100}",
        ) {
            let trimmed = title.trim();
            let title_ok = !trimmed.is_empty() && trimmed.len() <= 80;
            let manifest = manifest_with(
                "demo-app",
                "1.2.3",
                "demo.exe",
                vec![AppPackageCommand {
                    id: command_id,
                    title,
                    icon: None,
                    hotkey: None,
                }],
            );
            let result = validate_package_manifest(&manifest, "demo-app", "1.2.3");
            prop_assert_eq!(result.is_ok(), title_ok);
        }
    }

    #[test]
    fn duplicate_command_ids_and_unsafe_executables_are_rejected() {
        let manifest = manifest_with(
            "demo-app",
            "1.2.3",
            "demo.exe",
            vec![
                AppPackageCommand {
                    id: "open".to_string(),
                    title: "Open".to_string(),
                    icon: None,
                    hotkey: None,
                },
                AppPackageCommand {
                    id: "open".to_string(),
                    title: "Open again".to_string(),
                    icon: None,
                    hotkey: None,
                },
            ],
        );
        assert!(validate_package_manifest(&manifest, "demo-app", "1.2.3").is_err());

        for executable in [
            "../demo.exe",
            r"..\demo.exe",
            "/demo.exe",
            r"C:\demo.exe",
            "folder/../demo.exe",
            r".\demo.exe",
            "demo",
            "demo.txt",
            " ",
        ] {
            let manifest = manifest_with("demo-app", "1.2.3", executable, Vec::new());
            assert!(
                validate_package_manifest(&manifest, "demo-app", "1.2.3").is_err(),
                "executable={executable:?}"
            );
        }
    }
}
