use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use serde_json::{json, Value};

use crate::app_lifecycle::manager::same_executable_path;
use crate::app_lifecycle::AppControlEndpoint;
use crate::install_fs::begin_overlay_dir_from_tmp;
use crate::local_http;

use super::connect::{
    connect_service, parse_connect_request, parse_provider_control_reply, ConnectRequest,
    ConnectRuntimeBackend, ManagedRuntimeState, ProviderControlFailure, ProviderControlReply,
};
use super::declaration::{
    load_app_service_declaration, parse_service_declaration_bytes,
    resolve_declaration_path_from_exe,
};
use super::discovery::{
    discover_services, discover_services_with_resolvers, parse_discover_query, DiscoverQuery,
    RegisteredAppMeta, ServiceDiscoveryResponse,
};
use super::http_server::{handle_connection, HostServiceHandler};
use super::protocol::{
    error_codes, http_status_for_app_error, is_valid_app_error_code, is_valid_protocol_id,
    is_valid_semver, PlatformHttpError,
};
use super::SERVICE_CONNECTION_TIMEOUT;

const TEST_HOST_TOKEN: &str = "fw-host-service-test-token-0123456789";

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempTestDir {
    root: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "fw-service-platform-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp test dir");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn create_app(
        &self,
        app_id: &str,
        name: &str,
        exe_rel: &str,
        capabilities_json: Option<&str>,
    ) -> RegisteredAppMeta {
        self.create_app_in_dir(app_id, app_id, name, exe_rel, capabilities_json)
    }

    fn create_app_in_dir(
        &self,
        dir_name: &str,
        app_id: &str,
        name: &str,
        exe_rel: &str,
        capabilities_json: Option<&str>,
    ) -> RegisteredAppMeta {
        let package_dir = self.root.join(dir_name).join("package");
        std::fs::create_dir_all(&package_dir).expect("create package dir");
        let manifest = json!({
            "type": "desktop-app",
            "id": app_id,
            "name": name,
            "version": "1.0.0",
            "package": { "windowsExecutable": exe_rel }
        });
        std::fs::write(
            package_dir.join("fw-app.json"),
            serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write fw-app.json");

        let exe_path = package_dir.join(exe_rel);
        if let Some(parent) = exe_path.parent() {
            std::fs::create_dir_all(parent).expect("create exe parent");
        }
        std::fs::write(&exe_path, b"").expect("write dummy exe");

        if let Some(raw) = capabilities_json {
            std::fs::write(package_dir.join("fw-capabilities.json"), raw)
                .expect("write fw-capabilities.json");
        }

        RegisteredAppMeta {
            app_id: app_id.to_string(),
            name: Some(name.to_string()),
            exe_path,
            persisted_icon: None,
        }
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wait_for(duration: Duration) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(duration);
}

fn start_http_host(
    handler: Arc<dyn HostServiceHandler>,
    connections: usize,
) -> (SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test host");
    let addr = listener.local_addr().expect("local addr");
    let server = thread::spawn(move || {
        let mut workers = Vec::new();
        for stream in listener.incoming().take(connections) {
            let stream = stream.expect("accept client");
            let handler = Arc::clone(&handler);
            workers.push(thread::spawn(move || {
                handle_connection(stream, TEST_HOST_TOKEN, handler.as_ref());
            }));
        }
        for worker in workers {
            let _ = worker.join();
        }
    });
    (addr, server)
}

fn send_raw_http(addr: SocketAddr, raw: &str) -> (Duration, u16, Value) {
    let mut stream = TcpStream::connect(addr).expect("connect test host");
    stream
        .set_read_timeout(Some(Duration::from_secs(6)))
        .expect("set read timeout");
    let started = Instant::now();
    stream.write_all(raw.as_bytes()).expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).expect("read response");
    let elapsed = started.elapsed();
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n").expect("valid http response");
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status code");
    let json = serde_json::from_str::<Value>(body).unwrap_or_else(|e| {
        panic!("expected JSON response body, err={e}, raw={text}");
    });
    (elapsed, status, json)
}

fn http_get(path: &str, token: Option<&str>) -> String {
    let auth = token
        .map(|t| format!("X-FW-Control-Token: {t}\r\n"))
        .unwrap_or_default();
    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n")
}

fn http_post(path: &str, token: Option<&str>, body: &str) -> String {
    let auth = token
        .map(|t| format!("X-FW-Control-Token: {t}\r\n"))
        .unwrap_or_default();
    format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

struct MockRuntimeEntry {
    exe_path: PathBuf,
    state: ManagedRuntimeState,
    current_seq: Option<u64>,
}

type ControlHandlerFn = Arc<
    dyn Fn(
            &str,
            u64,
            &Path,
            &AppControlEndpoint,
            &str,
            &str,
            Duration,
        ) -> Result<ProviderControlReply, ProviderControlFailure>
        + Send
        + Sync,
>;

struct MockBackend {
    apps: Mutex<HashMap<String, RegisteredAppMeta>>,
    runtimes: Mutex<HashMap<String, MockRuntimeEntry>>,
    control_calls: AtomicUsize,
    icon_reads: AtomicUsize,
    icons: Mutex<HashMap<String, Option<String>>>,
    registry_error: Mutex<Option<String>>,
    on_control: Mutex<Option<ControlHandlerFn>>,
}

impl MockBackend {
    fn new(apps: Vec<RegisteredAppMeta>) -> Self {
        let map = apps
            .into_iter()
            .map(|app| (app.app_id.clone(), app))
            .collect();
        Self {
            apps: Mutex::new(map),
            runtimes: Mutex::new(HashMap::new()),
            control_calls: AtomicUsize::new(0),
            icon_reads: AtomicUsize::new(0),
            icons: Mutex::new(HashMap::new()),
            registry_error: Mutex::new(None),
            on_control: Mutex::new(None),
        }
    }

    fn set_runtime(&self, app_id: &str, state: ManagedRuntimeState) {
        let exe_path = self
            .apps
            .lock()
            .expect("lock apps")
            .get(app_id)
            .map(|app| app.exe_path.clone())
            .unwrap_or_default();
        self.set_runtime_for_exe(app_id, exe_path, state);
    }

    fn set_runtime_for_exe(&self, app_id: &str, exe_path: PathBuf, state: ManagedRuntimeState) {
        let current_seq = match &state {
            ManagedRuntimeState::ControlReady { instance_seq, .. } => Some(*instance_seq),
            _ => None,
        };
        self.runtimes.lock().expect("lock runtimes").insert(
            app_id.to_string(),
            MockRuntimeEntry {
                exe_path,
                state,
                current_seq,
            },
        );
    }

    fn upsert_app(&self, app: RegisteredAppMeta) {
        self.apps
            .lock()
            .expect("lock apps")
            .insert(app.app_id.clone(), app);
    }

    fn remove_app(&self, app_id: &str) {
        self.apps.lock().expect("lock apps").remove(app_id);
    }

    fn set_current_seq(&self, app_id: &str, seq: Option<u64>) {
        if let Some(entry) = self.runtimes.lock().expect("lock runtimes").get_mut(app_id) {
            entry.current_seq = seq;
        }
    }

    fn set_icon(&self, app_id: &str, icon: Option<String>) {
        self.icons
            .lock()
            .expect("lock icons")
            .insert(app_id.to_string(), icon);
    }

    fn set_control_handler<F>(&self, handler: F)
    where
        F: Fn(
                &str,
                u64,
                &Path,
                &AppControlEndpoint,
                &str,
                &str,
                Duration,
            ) -> Result<ProviderControlReply, ProviderControlFailure>
            + Send
            + Sync
            + 'static,
    {
        *self.on_control.lock().expect("lock on_control") = Some(Arc::new(handler));
    }
}

impl ConnectRuntimeBackend for MockBackend {
    fn find_registered_app(&self, app_id: &str) -> Result<Option<RegisteredAppMeta>, String> {
        if let Some(err) = self.registry_error.lock().expect("lock").clone() {
            return Err(err);
        }
        Ok(self.apps.lock().expect("lock apps").get(app_id).cloned())
    }

    fn inspect_runtime(
        &self,
        app_id: &str,
        expected_exe_path: &Path,
    ) -> Result<ManagedRuntimeState, String> {
        let guard = self.runtimes.lock().expect("lock runtimes");
        let Some(entry) = guard.get(app_id) else {
            return Ok(ManagedRuntimeState::NotRunning);
        };
        if matches!(entry.state, ManagedRuntimeState::NotRunning) {
            return Ok(ManagedRuntimeState::NotRunning);
        }
        if !same_executable_path(&entry.exe_path, expected_exe_path) {
            return Ok(ManagedRuntimeState::PathMismatch);
        }
        Ok(entry.state.clone())
    }

    fn is_instance_current(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
    ) -> Result<bool, String> {
        Ok(self
            .runtimes
            .lock()
            .expect("lock runtimes")
            .get(app_id)
            .filter(|entry| same_executable_path(&entry.exe_path, expected_exe_path))
            .and_then(|entry| entry.current_seq)
            == Some(instance_seq))
    }

    fn request_connection(
        &self,
        app_id: &str,
        instance_seq: u64,
        expected_exe_path: &Path,
        endpoint: &AppControlEndpoint,
        protocol: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<ProviderControlReply, ProviderControlFailure> {
        self.control_calls.fetch_add(1, Ordering::SeqCst);
        let handler = self.on_control.lock().expect("lock").clone();
        if let Some(handler) = handler {
            return handler(
                app_id,
                instance_seq,
                expected_exe_path,
                endpoint,
                protocol,
                version,
                timeout,
            );
        }
        Ok(ProviderControlReply {
            status: 200,
            body: br#"{"connection":{"baseUrl":"http://127.0.0.1:31245"}}"#.to_vec(),
        })
    }
}

struct MockHttpHandler {
    backend: Arc<MockBackend>,
    ordered_ids: Vec<String>,
    connect_timeout: Duration,
}

impl HostServiceHandler for MockHttpHandler {
    fn discover(&self, query: DiscoverQuery) -> Result<ServiceDiscoveryResponse, PlatformHttpError> {
        if let Some(err) = self.backend.registry_error.lock().expect("lock").clone() {
            return Err(PlatformHttpError::new(
                500,
                error_codes::INTERNAL_ERROR,
                err,
            ));
        }
        let map = self.backend.apps.lock().expect("lock apps");
        let apps: Vec<RegisteredAppMeta> = self
            .ordered_ids
            .iter()
            .filter_map(|id| map.get(id).cloned())
            .collect();
        drop(map);
        Ok(discover_services(&apps, &query, |app| {
            self.backend.icon_reads.fetch_add(1, Ordering::SeqCst);
            self.backend
                .icons
                .lock()
                .expect("lock icons")
                .get(&app.app_id)
                .cloned()
                .flatten()
        }))
    }

    fn connect(&self, request: ConnectRequest) -> Result<Value, PlatformHttpError> {
        connect_service(self.backend.as_ref(), &request, self.connect_timeout)
    }
}

// =========================================================================
// Group 1: Protocol ID, SemVer 2.0.0, & FW_APP_ Error Code Validation
// =========================================================================

#[test]
fn validates_protocol_ids_strictly() {
    for valid in [
        "text-selection.actions",
        "filesystem.search",
        "ai.chat",
        "notes.quick-capture",
        "a.b",
    ] {
        assert!(is_valid_protocol_id(valid), "expected valid: {valid}");
    }

    for invalid in [
        "",
        "text-selection",
        "text-selection.actions.extra",
        "Text-Selection.actions",
        "text_selection.actions",
        "text-selection.v1",
        "v2.actions",
        "-text.actions",
        "text-.actions",
        "text--selection.actions",
        "text.-actions",
        "text.actions-",
        " text-selection.actions",
        "text-selection.actions ",
        ".actions",
        "text.",
    ] {
        assert!(!is_valid_protocol_id(invalid), "expected invalid: {invalid}");
    }
}

#[test]
fn validates_semver_strictly() {
    for valid in [
        "0.0.1",
        "1.0.0",
        "2.10.30",
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-0.3.7",
        "1.0.0-x-y-z.--",
        "1.0.0+20130313144700",
        "1.0.0-beta+exp.sha.5114f85",
    ] {
        assert!(is_valid_semver(valid), "expected valid semver: {valid}");
    }

    for invalid in [
        "",
        "1",
        "1.0",
        "1.0.0.0",
        "v1.0.0",
        "01.0.0",
        "1.01.0",
        "1.0.01",
        "1.0.0-01",
        "1.0.0-",
        "1.0.0+",
        "1.0.0-alpha..1",
        "1.0.0+build..1",
        " 1.0.0",
        "1.0.0 ",
    ] {
        assert!(!is_valid_semver(invalid), "expected invalid semver: {invalid}");
    }
}

#[test]
fn validates_app_error_codes_and_maps_http_status() {
    assert!(is_valid_app_error_code("FW_APP_SERVICE_NOT_READY"));
    assert!(is_valid_app_error_code("FW_APP_SERVICE_UNAVAILABLE"));
    assert!(is_valid_app_error_code("FW_APP_CONNECTION_INFO_FAILED"));
    assert!(is_valid_app_error_code("FW_APP_INTERNAL_ERROR"));
    assert!(is_valid_app_error_code("FW_APP_CUSTOM_2"));

    assert!(!is_valid_app_error_code("FW_APP_"));
    assert!(!is_valid_app_error_code("FW_HOST_APP_NOT_RUNNING"));
    assert!(!is_valid_app_error_code("fw_app_lowercase"));
    assert!(!is_valid_app_error_code("FW_APP_BAD-CHAR"));
    assert!(!is_valid_app_error_code("UNKNOWN"));

    assert_eq!(http_status_for_app_error("FW_APP_SERVICE_NOT_READY"), 503);
    assert_eq!(http_status_for_app_error("FW_APP_SERVICE_UNAVAILABLE"), 503);
    assert_eq!(
        http_status_for_app_error("FW_APP_CONNECTION_INFO_FAILED"),
        502
    );
    assert_eq!(http_status_for_app_error("FW_APP_INTERNAL_ERROR"), 502);
    assert_eq!(http_status_for_app_error("FW_APP_CUSTOM_ERR"), 502);
}

// =========================================================================
// Group 2: Static Declaration Parsing, Path Resolution, & Error Isolation (A01, A02)
// =========================================================================

#[test]
fn resolves_declaration_sibling_to_fw_app_json_even_for_nested_executable() {
    let dir = TempTestDir::new("nested-exe");
    let app = dir.create_app(
        "nested",
        "Nested",
        "bin/nested.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    // 放在 bin/ 下的伪造声明不应被误读，必须以 fw-app.json 同级为准
    std::fs::write(
        app.exe_path.parent().unwrap().join("fw-capabilities.json"),
        r#"{"schemaVersion":"1.0.0","services":[{"protocol":"fake.wrong","version":"9.9.9"}]}"#,
    )
    .expect("write fake nested declaration");

    let resolved = resolve_declaration_path_from_exe(&app.exe_path).expect("declaration path");
    assert_eq!(
        resolved,
        dir.path().join("nested").join("package").join("fw-capabilities.json")
    );
    let loaded = load_app_service_declaration(&app.app_id, &app.exe_path);
    assert!(loaded.diagnostics.is_empty());
    assert_eq!(loaded.valid.len(), 1);
    assert_eq!(loaded.valid[0].protocol, "text-selection.actions");
}

#[test]
fn missing_file_or_empty_services_means_no_services_without_error() {
    let dir = TempTestDir::new("empty-decl");
    let no_file = dir.create_app("plain", "Plain", "plain.exe", None);
    let empty_list = dir.create_app(
        "empty",
        "Empty",
        "empty.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[]}"#),
    );

    let r1 = load_app_service_declaration(&no_file.app_id, &no_file.exe_path);
    assert!(r1.valid.is_empty());
    assert!(r1.diagnostics.is_empty());
    assert!(r1.file_error.is_none());

    let r2 = load_app_service_declaration(&empty_list.app_id, &empty_list.exe_path);
    assert!(r2.valid.is_empty());
    assert!(r2.diagnostics.is_empty());
    assert!(r2.file_error.is_none());
}

#[test]
fn classifies_file_level_declaration_errors_without_index() {
    let dir = TempTestDir::new("file-errors");

    // 1. 不可读（用同名目录模拟）
    let unreadable = dir.create_app("dir-cap", "DirCap", "dir-cap.exe", None);
    std::fs::create_dir(
        unreadable
            .exe_path
            .parent()
            .unwrap()
            .join("fw-capabilities.json"),
    )
    .expect("create directory named fw-capabilities.json");
    let r_unreadable = load_app_service_declaration(&unreadable.app_id, &unreadable.exe_path);
    assert!(r_unreadable.valid.is_empty());
    assert_eq!(r_unreadable.diagnostics.len(), 1);
    assert_eq!(
        r_unreadable.diagnostics[0].code,
        error_codes::DECLARATION_UNREADABLE
    );
    assert_eq!(r_unreadable.diagnostics[0].index, None);

    // 2. 损坏 JSON
    let r_corrupt = parse_service_declaration_bytes("corrupt", b"{ not valid json");
    assert_eq!(r_corrupt.diagnostics.len(), 1);
    assert_eq!(
        r_corrupt.diagnostics[0].code,
        error_codes::INVALID_DECLARATION
    );
    assert_eq!(r_corrupt.diagnostics[0].index, None);

    // 3. 顶层非对象
    let r_array = parse_service_declaration_bytes("arr", b"[]");
    assert_eq!(r_array.diagnostics[0].code, error_codes::INVALID_DECLARATION);
    assert_eq!(r_array.diagnostics[0].index, None);

    // 4. 不支持的 schemaVersion（合法 SemVer 但 != 1.0.0）
    let r_unsupported = parse_service_declaration_bytes(
        "future",
        br#"{"schemaVersion":"2.0.0","services":[]}"#,
    );
    assert_eq!(r_unsupported.diagnostics.len(), 1);
    assert_eq!(
        r_unsupported.diagnostics[0].code,
        error_codes::UNSUPPORTED_SCHEMA
    );
    assert_eq!(r_unsupported.diagnostics[0].index, None);

    // 5. 非法 SemVer 的 schemaVersion -> INVALID_DECLARATION
    let r_bad_schema = parse_service_declaration_bytes(
        "bad-schema",
        br#"{"schemaVersion":"v1","services":[]}"#,
    );
    assert_eq!(
        r_bad_schema.diagnostics[0].code,
        error_codes::INVALID_DECLARATION
    );
    assert_eq!(r_bad_schema.diagnostics[0].index, None);

    // 6. 缺少 services 数组
    let r_no_services =
        parse_service_declaration_bytes("no-svc", br#"{"schemaVersion":"1.0.0"}"#);
    assert_eq!(
        r_no_services.diagnostics[0].code,
        error_codes::INVALID_DECLARATION
    );
    assert_eq!(r_no_services.diagnostics[0].index, None);
}

#[test]
fn isolates_invalid_items_and_all_duplicate_triples_while_keeping_valid_siblings() {
    let raw = br#"{
      "schemaVersion": "1.0.0",
      "services": [
        { "protocol": "text-selection.actions", "version": "1.0.0" },
        { "protocol": "BAD_PROTO", "version": "1.0.0" },
        { "protocol": "text-selection.actions", "version": "2.0.0" },
        { "protocol": "text-selection.actions", "version": "1.0.0" },
        "not-an-object",
        { "protocol": "filesystem.search", "version": "not-semver" },
        { "protocol": "filesystem.search", "version": "1.0.0" }
      ]
    }"#;

    let loaded = parse_service_declaration_bytes("folders", raw);

    // 冲突三元组 (folders, text-selection.actions, 1.0.0) 的第 0、3 项全部失效，不任取一条；
    // 合法兄弟项 text-selection.actions@2.0.0 和 filesystem.search@1.0.0 保持可用。
    assert_eq!(loaded.valid.len(), 2);
    assert_eq!(loaded.valid[0].protocol, "text-selection.actions");
    assert_eq!(loaded.valid[0].version, "2.0.0");
    assert_eq!(loaded.valid[1].protocol, "filesystem.search");
    assert_eq!(loaded.valid[1].version, "1.0.0");

    assert!(loaded.duplicate_targets.contains(&(
        "text-selection.actions".to_string(),
        "1.0.0".to_string()
    )));

    let dup_indices: Vec<usize> = loaded
        .diagnostics
        .iter()
        .filter(|d| d.code == error_codes::DUPLICATE_SERVICE)
        .filter_map(|d| d.index)
        .collect();
    assert_eq!(dup_indices, vec![0, 3], "重复三元组的全部冲突项都必须各自报错");

    let invalid_indices: Vec<usize> = loaded
        .diagnostics
        .iter()
        .filter(|d| d.code == error_codes::INVALID_DECLARATION)
        .filter_map(|d| d.index)
        .collect();
    assert_eq!(invalid_indices, vec![1, 4, 5]);
}

// =========================================================================
// Group 3: GET /services Discovery & HTTP Query / Auth / Retired Routes (A01, A02, A03)
// =========================================================================

#[test]
fn parses_discover_query_strictly_and_rejects_legacy_or_unknown_params() {
    let q = parse_discover_query("/services?protocol=text-selection.actions").expect("valid");
    assert_eq!(q.protocol, "text-selection.actions");
    assert!(!q.include_icon);

    let q_icon =
        parse_discover_query("/services?protocol=text-selection.actions&includeIcon=true")
            .expect("valid with icon");
    assert!(q_icon.include_icon);

    let q_no_icon =
        parse_discover_query("/services?protocol=text-selection.actions&includeIcon=false")
            .expect("valid explicit false");
    assert!(!q_no_icon.include_icon);

    for bad in [
        "/services",
        "/services?protocol=",
        "/services?protocol=INVALID",
        "/services?protocol=text-selection.actions&protocol=filesystem.search",
        "/services?protocol=text-selection.actions&appId=folders",
        "/services?protocol=text-selection.actions&launchPolicy=allowLaunch",
        "/services?protocol=text-selection.actions&includeIcon=1",
        "/services?protocol=text-selection.actions&includeIcon=true&includeIcon=false",
        "/services?protocol=text-selection.actions&extra=1",
    ] {
        let err = parse_discover_query(bad).expect_err(&format!("must reject {bad}"));
        assert_eq!(err.status, 400);
        assert_eq!(err.error.code, error_codes::INVALID_REQUEST);
    }
}

#[test]
fn discovery_merges_versions_isolates_errors_skips_icons_by_default_and_never_probes_runtime() {
    let dir = TempTestDir::new("discover-multi");
    let folders = dir.create_app(
        "folders",
        "收藏集",
        "folders.exe",
        Some(
            r#"{
              "schemaVersion": "1.0.0",
              "services": [
                { "protocol": "text-selection.actions", "version": "1.0.0" },
                { "protocol": "text-selection.actions", "version": "2.0.0" }
              ]
            }"#,
        ),
    );
    let everything = dir.create_app(
        "everything",
        "Everything",
        "everything.exe",
        Some(
            r#"{
              "schemaVersion": "1.0.0",
              "services": [
                { "protocol": "text-selection.actions", "version": "1.0.0" }
              ]
            }"#,
        ),
    );
    let empty = dir.create_app(
        "empty-app",
        "Empty",
        "empty.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[]}"#),
    );
    let no_decl = dir.create_app("shortcut-only", "Shortcut Only", "shortcut.exe", None);
    let broken = dir.create_app("broken-app", "Broken", "broken.exe", Some("{broken"));
    let dup_only = dir.create_app(
        "dup-only",
        "DupOnly",
        "dup.exe",
        Some(
            r#"{
              "schemaVersion": "1.0.0",
              "services": [
                { "protocol": "text-selection.actions", "version": "1.0.0" },
                { "protocol": "text-selection.actions", "version": "1.0.0" }
              ]
            }"#,
        ),
    );

    let ordered_ids = vec![
        folders.app_id.clone(),
        everything.app_id.clone(),
        empty.app_id.clone(),
        no_decl.app_id.clone(),
        broken.app_id.clone(),
        dup_only.app_id.clone(),
    ];
    let backend = Arc::new(MockBackend::new(vec![
        folders, everything, empty, no_decl, broken, dup_only,
    ]));
    // 只有 folders 在运行，everything 未运行：两者都必须被静态发现，且零运行时探测
    backend.set_runtime(
        "folders",
        ManagedRuntimeState::ControlReady {
            instance_seq: 1,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:1".to_string(),
                token: "secret-control-token".to_string(),
            },
        },
    );
    backend.set_icon(
        "folders",
        Some("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=".to_string()),
    );
    // everything 缺失图标：按需请求图标时应省略 icon 字段但保留提供方
    backend.set_icon("everything", None);

    let handler = Arc::new(MockHttpHandler {
        backend: Arc::clone(&backend),
        ordered_ids,
        connect_timeout: SERVICE_CONNECTION_TIMEOUT,
    });
    let (addr, server) = start_http_host(handler, 3);

    // 1. 默认发现：不读图标、不暴露 path / icon / token
    let (_, status, body) = send_raw_http(
        addr,
        &http_get("/services?protocol=text-selection.actions", Some(TEST_HOST_TOKEN)),
    );
    assert_eq!(status, 200);
    assert_eq!(body["protocol"], "text-selection.actions");
    assert_eq!(backend.control_calls.load(Ordering::SeqCst), 0);
    assert_eq!(backend.icon_reads.load(Ordering::SeqCst), 0);

    let providers = body["providers"].as_array().expect("providers array");
    assert_eq!(providers.len(), 2, "dup-only 与 broken 不得生成虚假提供方卡片");
    assert_eq!(providers[0]["appId"], "folders");
    assert_eq!(providers[0]["name"], "收藏集");
    assert_eq!(providers[0]["versions"], json!(["1.0.0", "2.0.0"]));
    assert!(providers[0].get("icon").is_none());
    assert!(providers[0].get("path").is_none());
    assert_eq!(providers[1]["appId"], "everything");
    assert_eq!(providers[1]["versions"], json!(["1.0.0"]));

    let errors = body["errors"].as_array().expect("errors array");
    assert!(errors
        .iter()
        .any(|e| e["appId"] == "broken-app" && e["code"] == error_codes::INVALID_DECLARATION && e.get("index").is_none()));
    assert!(errors
        .iter()
        .any(|e| e["appId"] == "dup-only" && e["code"] == error_codes::DUPLICATE_SERVICE && e["index"] == 0));
    assert!(errors
        .iter()
        .any(|e| e["appId"] == "dup-only" && e["code"] == error_codes::DUPLICATE_SERVICE && e["index"] == 1));

    // 2. includeIcon=true：按需读取图标，缺失图标省略字段但保留提供方
    let (_, status, body) = send_raw_http(
        addr,
        &http_get(
            "/services?protocol=text-selection.actions&includeIcon=true",
            Some(TEST_HOST_TOKEN),
        ),
    );
    assert_eq!(status, 200);
    assert_eq!(backend.icon_reads.load(Ordering::SeqCst), 2);
    assert_eq!(
        body["providers"][0]["icon"],
        "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4="
    );
    assert!(body["providers"][1].get("icon").is_none());

    // 3. 无匹配协议返回成功空集
    let (_, status, body) = send_raw_http(
        addr,
        &http_get("/services?protocol=unmatched.service", Some(TEST_HOST_TOKEN)),
    );
    assert_eq!(status, 200);
    assert_eq!(body["protocol"], "unmatched.service");
    assert_eq!(body["providers"], json!([]));

    server.join().expect("join server");
}

#[test]
fn enforces_session_auth_and_retires_all_legacy_routes() {
    let backend = Arc::new(MockBackend::new(Vec::new()));
    let handler = Arc::new(MockHttpHandler {
        backend,
        ordered_ids: Vec::new(),
        connect_timeout: SERVICE_CONNECTION_TIMEOUT,
    });
    let (addr, server) = start_http_host(handler, 7);

    // 缺令牌 / 错令牌 -> 401 FW_HOST_INVALID_SESSION
    let (_, s1, b1) = send_raw_http(addr, &http_get("/services?protocol=a.b", None));
    assert_eq!(s1, 401);
    assert_eq!(b1["error"]["code"], error_codes::INVALID_SESSION);

    let (_, s2, b2) = send_raw_http(addr, &http_get("/services?protocol=a.b", Some("wrong-token")));
    assert_eq!(s2, 401);
    assert_eq!(b2["error"]["code"], error_codes::INVALID_SESSION);

    // 旧能力路由彻底返回 404 FW_HOST_INVALID_REQUEST
    let (_, s3, b3) = send_raw_http(addr, &http_get("/capabilities", Some(TEST_HOST_TOKEN)));
    assert_eq!(s3, 404);
    assert_eq!(b3["error"]["code"], error_codes::INVALID_REQUEST);

    let (_, s4, b4) = send_raw_http(
        addr,
        &http_post("/capability/invoke", Some(TEST_HOST_TOKEN), "{}"),
    );
    assert_eq!(s4, 404);
    assert_eq!(b4["error"]["code"], error_codes::INVALID_REQUEST);

    let (_, s5, b5) = send_raw_http(
        addr,
        &http_post("/capability/query-options", Some(TEST_HOST_TOKEN), "{}"),
    );
    assert_eq!(s5, 404);
    assert_eq!(b5["error"]["code"], error_codes::INVALID_REQUEST);

    // 方法错误 -> 405 FW_HOST_INVALID_REQUEST
    let (_, s6, b6) = send_raw_http(addr, &http_post("/services", Some(TEST_HOST_TOKEN), "{}"));
    assert_eq!(s6, 405);
    assert_eq!(b6["error"]["code"], error_codes::INVALID_REQUEST);

    let (_, s7, b7) = send_raw_http(addr, &http_get("/services/connect", Some(TEST_HOST_TOKEN)));
    assert_eq!(s7, 405);
    assert_eq!(b7["error"]["code"], error_codes::INVALID_REQUEST);

    server.join().expect("join server");
}

// =========================================================================
// Group 4: POST /services/connect Precision, States, Timeout, Transparency, Spoofing (A03, A05, A06, A07)
// =========================================================================

#[test]
fn validates_connect_request_body_strictly() {
    let ok = parse_connect_request(
        br#"{"appId":"folders","protocol":"text-selection.actions","version":"1.0.0"}"#,
    )
    .expect("valid connect request");
    assert_eq!(ok.app_id, "folders");
    assert_eq!(ok.protocol, "text-selection.actions");
    assert_eq!(ok.version, "1.0.0");

    for bad in [
        b"{bad" as &[u8],
        b"{}",
        br#"{"appId":"","protocol":"text-selection.actions","version":"1.0.0"}"#,
        br#"{"appId":"bad/id","protocol":"text-selection.actions","version":"1.0.0"}"#,
        br#"{"appId":"folders","protocol":"BAD","version":"1.0.0"}"#,
        br#"{"appId":"folders","protocol":"text-selection.actions","version":"1.0"}"#,
        br#"{"appId":"folders","protocol":"text-selection.actions","version":" 1.0.0 "}"#,
    ] {
        let err = parse_connect_request(bad).expect_err("must reject invalid connect body");
        assert_eq!(err.status, 400);
        assert_eq!(err.error.code, error_codes::INVALID_REQUEST);
    }
}

#[test]
fn connect_verifies_registration_declaration_and_exact_version_without_fallback() {
    let dir = TempTestDir::new("connect-decl");
    let folders = dir.create_app(
        "folders",
        "收藏集",
        "folders.exe",
        Some(
            r#"{
              "schemaVersion": "1.0.0",
              "services": [
                { "protocol": "text-selection.actions", "version": "1.0.0" },
                { "protocol": "text-selection.actions", "version": "2.0.0" },
                { "protocol": "BROKEN_OTHER", "version": "bad" },
                { "protocol": "filesystem.search", "version": "1.0.0" },
                { "protocol": "filesystem.search", "version": "1.0.0" }
              ]
            }"#,
        ),
    );
    let broken_file = dir.create_app("broken", "Broken", "broken.exe", Some("{broken"));
    let unsupported = dir.create_app(
        "unsupported",
        "Unsupported",
        "u.exe",
        Some(r#"{"schemaVersion":"9.0.0","services":[]}"#),
    );
    let plain = dir.create_app("plain", "Plain", "plain.exe", None);

    let backend = Arc::new(MockBackend::new(vec![
        folders,
        broken_file,
        unsupported,
        plain,
    ]));
    backend.set_runtime(
        "folders",
        ManagedRuntimeState::ControlReady {
            instance_seq: 1,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:1".to_string(),
                token: "tok".to_string(),
            },
        },
    );

    // 1. 未注册 -> 404 FW_HOST_APP_NOT_REGISTERED
    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "ghost".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();
    assert_eq!(err.status, 404);
    assert_eq!(err.error.code, error_codes::APP_NOT_REGISTERED);

    // 2. 无声明文件 -> 404 FW_HOST_SERVICE_NOT_DECLARED
    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "plain".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();
    assert_eq!(err.status, 404);
    assert_eq!(err.error.code, error_codes::SERVICE_NOT_DECLARED);

    // 3. 声明损坏 -> 409 FW_HOST_INVALID_DECLARATION
    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "broken".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.error.code, error_codes::INVALID_DECLARATION);

    // 4. schema 不支持 -> 409 FW_HOST_UNSUPPORTED_SCHEMA
    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "unsupported".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.error.code, error_codes::UNSUPPORTED_SCHEMA);

    // 5. 缺失精确版本（不自动降级或升级）-> 404 FW_HOST_VERSION_NOT_DECLARED
    for missing_ver in ["1.0.1", "3.0.0", "1.0.0+build1"] {
        let err = connect_service(
            backend.as_ref(),
            &ConnectRequest {
                app_id: "folders".to_string(),
                protocol: "text-selection.actions".to_string(),
                version: missing_ver.to_string(),
            },
            SERVICE_CONNECTION_TIMEOUT,
        )
        .unwrap_err();
        assert_eq!(err.status, 404);
        assert_eq!(err.error.code, error_codes::VERSION_NOT_DECLARED);
    }

    // 6. 目标三元组重复冲突 -> 409 FW_HOST_DUPLICATE_SERVICE
    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "folders".to_string(),
            protocol: "filesystem.search".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();
    assert_eq!(err.status, 409);
    assert_eq!(err.error.code, error_codes::DUPLICATE_SERVICE);

    // 7. 同一文件中有其他损坏项与重复项，但目标三元组本身合法 -> 放行连接！
    let ok = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "folders".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "2.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .expect("valid target must succeed despite unrelated sibling errors");
    assert_eq!(ok["connection"]["baseUrl"], "http://127.0.0.1:31245");
}

#[test]
fn connect_reports_runtime_states_immediately_without_waking_or_polling() {
    let dir = TempTestDir::new("runtime-states");
    let app = dir.create_app(
        "folders",
        "收藏集",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let backend = Arc::new(MockBackend::new(vec![app]));
    let req = ConnectRequest {
        app_id: "folders".to_string(),
        protocol: "text-selection.actions".to_string(),
        version: "1.0.0".to_string(),
    };

    for (state, expected_code) in [
        (ManagedRuntimeState::NotRunning, error_codes::APP_NOT_RUNNING),
        (ManagedRuntimeState::Starting, error_codes::APP_STARTING),
        (
            ManagedRuntimeState::ControlNotReady,
            error_codes::SERVICE_NOT_READY,
        ),
    ] {
        backend.set_runtime("folders", state);
        let started = Instant::now();
        let err = connect_service(backend.as_ref(), &req, SERVICE_CONNECTION_TIMEOUT).unwrap_err();
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(err.status, 503);
        assert_eq!(err.error.code, expected_code);
    }

    assert_eq!(
        backend.control_calls.load(Ordering::SeqCst),
        0,
        "未就绪状态不得发送任何控制通道请求"
    );
}

#[test]
fn forwards_arbitrary_nested_connection_objects_verbatim_and_validates_errors() {
    let complex_http = json!({
        "baseUrl": "http://127.0.0.1:31245",
        "nested": { "scheme": "bearer", "scopes": ["read", "write"], "enabled": true, "nullable": null },
        "versionTag": 2,
        "unknownCustomField": { "arr": [1, 2.5, false, {"k": "v"}] }
    });
    let r1 = parse_provider_control_reply(
        200,
        json!({ "connection": complex_http }).to_string().as_bytes(),
    )
    .expect("complex http connection");
    assert_eq!(r1, json!({ "connection": complex_http }));

    let complex_pipe = json!({
        "transport": "named-pipe",
        "pipeName": "\\\\.\\pipe\\fast-window-folders",
        "framing": { "codec": "length-prefixed", "maxFrameBytes": 1048576 }
    });
    let r2 = parse_provider_control_reply(
        200,
        json!({ "ok": true, "connection": complex_pipe })
            .to_string()
            .as_bytes(),
    )
    .expect("complex pipe connection");
    assert_eq!(r2, json!({ "connection": complex_pipe }));

    // FW_APP_ 显式错误原码保留且 HTTP 状态按规范映射
    let e_not_ready = parse_provider_control_reply(
        503,
        r#"{"error":{"code":"FW_APP_SERVICE_NOT_READY","message":"业务库正在初始化"}}"#.as_bytes(),
    )
    .unwrap_err();
    assert_eq!(e_not_ready.status, 503);
    assert_eq!(e_not_ready.error.code, "FW_APP_SERVICE_NOT_READY");
    assert_eq!(e_not_ready.error.message, "业务库正在初始化");

    let e_unavail = parse_provider_control_reply(
        503,
        r#"{"error":{"code":"FW_APP_SERVICE_UNAVAILABLE","message":"已禁用服务"}}"#.as_bytes(),
    )
    .unwrap_err();
    assert_eq!(e_unavail.status, 503);
    assert_eq!(e_unavail.error.code, "FW_APP_SERVICE_UNAVAILABLE");

    let e_conn_failed = parse_provider_control_reply(
        500,
        r#"{"error":{"code":"FW_APP_CONNECTION_INFO_FAILED","message":"业务端口未监听"}}"#
            .as_bytes(),
    )
    .unwrap_err();
    assert_eq!(e_conn_failed.status, 502);
    assert_eq!(e_conn_failed.error.code, "FW_APP_CONNECTION_INFO_FAILED");

    // 提供方冒充 FW_HOST_ 错误码必须被拦截为 502 FW_HOST_INVALID_RESPONSE
    let e_spoof = parse_provider_control_reply(
        503,
        r#"{"error":{"code":"FW_HOST_APP_NOT_RUNNING","message":"假冒宿主错误"}}"#.as_bytes(),
    )
    .unwrap_err();
    assert_eq!(e_spoof.status, 502);
    assert_eq!(e_spoof.error.code, error_codes::INVALID_RESPONSE);

    // 各类非法响应 -> 502 FW_HOST_INVALID_RESPONSE
    for (status, body) in [
        (200, b"not json" as &[u8]),
        (200, br#"{}"#),
        (200, br#"{"connection":null}"#),
        (200, br#"{"connection":"http://127.0.0.1:1"}"#),
        (200, br#"{"connection":[]}"#),
        (200, br#"{"ok":false,"connection":{"baseUrl":"x"}}"#),
        (
            200,
            br#"{"connection":{"a":1},"error":{"code":"FW_APP_INTERNAL_ERROR","message":"x"}}"#,
        ),
        (500, br#"{"ok":false,"error":"plain text error"}"#),
        (500, b""),
    ] {
        let err = parse_provider_control_reply(status, body).unwrap_err();
        assert_eq!(err.status, 502, "status={status}");
        assert_eq!(err.error.code, error_codes::INVALID_RESPONSE);
    }
}

#[test]
fn discards_late_response_when_provider_exits_or_replaces_during_connect() {
    let dir = TempTestDir::new("process-switch");
    let app = dir.create_app(
        "folders",
        "收藏集",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let backend = Arc::new(MockBackend::new(vec![app]));
    backend.set_runtime(
        "folders",
        ManagedRuntimeState::ControlReady {
            instance_seq: 10,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:1".to_string(),
                token: "tok-old".to_string(),
            },
        },
    );

    // 模拟在 getServiceConnection 返回前，目标进程已退出并换成了新进程（instance_seq=11）
    let backend_for_cb = Arc::clone(&backend);
    backend.set_control_handler(move |app_id, _seq, _exe, _ep, _proto, _ver, _timeout| {
        backend_for_cb.set_runtime(app_id, ManagedRuntimeState::Starting);
        backend_for_cb.set_current_seq(app_id, Some(11));
        Ok(ProviderControlReply {
            status: 200,
            body: br#"{"connection":{"baseUrl":"http://127.0.0.1:9999","stale":true}}"#.to_vec(),
        })
    });

    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "folders".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .unwrap_err();

    assert_eq!(err.status, 503);
    assert_eq!(err.error.code, error_codes::APP_STARTING);
}

#[test]
fn real_loopback_control_channel_enforces_3s_timeout_and_zero_retries() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind hanging provider");
    let provider_addr = listener.local_addr().expect("provider addr");
    let received_requests = Arc::new(AtomicUsize::new(0));
    let received_clone = Arc::clone(&received_requests);
    let (closed_tx, closed_rx) = mpsc::channel();

    let provider = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept host");
        let req = local_http::read_request(&mut stream).expect("read control request");
        received_clone.fetch_add(1, Ordering::SeqCst);
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/control");
        assert_eq!(req.header("x-fw-control-token"), Some("provider-secret"));
        let body: Value = serde_json::from_slice(&req.body).expect("control json");
        assert_eq!(body["action"], "getServiceConnection");
        assert_eq!(body["protocol"], "text-selection.actions");
        assert_eq!(body["version"], "1.0.0");

        // 刻意不回包，等待宿主按 3 秒上限断开
        stream
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("set timeout");
        let wait_start = Instant::now();
        let mut buf = [0u8; 32];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    assert!(
                        wait_start.elapsed() < Duration::from_secs(6),
                        "宿主未在合理时间内关闭超时的下游连接"
                    );
                }
                Err(_) => break,
            }
        }
        let _ = closed_tx.send(wait_start.elapsed());
    });

    let started = Instant::now();
    let result = crate::app_lifecycle::request_service_connection(
        &AppControlEndpoint {
            url: format!("http://{provider_addr}"),
            token: "provider-secret".to_string(),
        },
        "text-selection.actions",
        "1.0.0",
        SERVICE_CONNECTION_TIMEOUT,
        || true,
    );
    let elapsed = started.elapsed();

    assert!(
        matches!(result, Err(ProviderControlFailure::Timeout)),
        "expected Timeout, got {result:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(2_850) && elapsed <= Duration::from_millis(3_800),
        "超时必须在 3 秒上限附近完成: {elapsed:?}"
    );
    assert_eq!(
        received_requests.load(Ordering::SeqCst),
        1,
        "不得自动重试，仅允许发出 1 次控制请求"
    );
    let downstream_closed = closed_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("下游连接应被关闭");
    assert!(downstream_closed <= Duration::from_secs(4));
    provider.join().expect("join provider");
}

#[test]
fn hanging_connect_does_not_block_concurrent_discover_and_host_never_caches_connection() {
    let dir = TempTestDir::new("concurrent-nocache");
    let slow_app = dir.create_app(
        "slow-provider",
        "Slow Provider",
        "slow.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let fast_app = dir.create_app(
        "fast-provider",
        "Fast Provider",
        "fast.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let ordered_ids = vec![slow_app.app_id.clone(), fast_app.app_id.clone()];
    let backend = Arc::new(MockBackend::new(vec![slow_app, fast_app]));
    for id in ["slow-provider", "fast-provider"] {
        backend.set_runtime(
            id,
            ManagedRuntimeState::ControlReady {
                instance_seq: 1,
                endpoint: AppControlEndpoint {
                    url: "http://127.0.0.1:1".to_string(),
                    token: "tok".to_string(),
                },
            },
        );
    }
    let fast_seq = Arc::new(AtomicUsize::new(0));
    let fast_seq_cb = Arc::clone(&fast_seq);
    backend.set_control_handler(move |app_id, _seq, _exe, _ep, _proto, _ver, _timeout| {
        if app_id == "slow-provider" {
            wait_for(Duration::from_millis(900));
            return Err(ProviderControlFailure::Timeout);
        }
        let n = fast_seq_cb.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ProviderControlReply {
            status: 200,
            body: json!({ "connection": { "port": 40000 + n } })
                .to_string()
                .into_bytes(),
        })
    });

    let handler = Arc::new(MockHttpHandler {
        backend,
        ordered_ids,
        connect_timeout: Duration::from_secs(1),
    });
    let (addr, server) = start_http_host(handler, 4);

    let slow_client = thread::spawn(move || {
        send_raw_http(
            addr,
            &http_post(
                "/services/connect",
                Some(TEST_HOST_TOKEN),
                r#"{"appId":"slow-provider","protocol":"text-selection.actions","version":"1.0.0"}"#,
            ),
        )
    });
    wait_for(Duration::from_millis(120));

    let (discover_elapsed, s_disc, _) = send_raw_http(
        addr,
        &http_get("/services?protocol=text-selection.actions", Some(TEST_HOST_TOKEN)),
    );
    assert_eq!(s_disc, 200);
    assert!(
        discover_elapsed < Duration::from_millis(300),
        "慢连接不得阻塞并发发现: {discover_elapsed:?}"
    );

    let (_, s_c1, b_c1) = send_raw_http(
        addr,
        &http_post(
            "/services/connect",
            Some(TEST_HOST_TOKEN),
            r#"{"appId":"fast-provider","protocol":"text-selection.actions","version":"1.0.0"}"#,
        ),
    );
    let (_, s_c2, b_c2) = send_raw_http(
        addr,
        &http_post(
            "/services/connect",
            Some(TEST_HOST_TOKEN),
            r#"{"appId":"fast-provider","protocol":"text-selection.actions","version":"1.0.0"}"#,
        ),
    );
    assert_eq!(s_c1, 200);
    assert_eq!(s_c2, 200);
    assert_eq!(b_c1["connection"]["port"], 40001);
    assert_eq!(
        b_c2["connection"]["port"], 40002,
        "宿主绝不缓存连接对象，每次连接都向提供方现场索取"
    );

    let (_, s_slow, b_slow) = slow_client.join().expect("join slow client");
    assert_eq!(s_slow, 504);
    assert_eq!(b_slow["error"]["code"], error_codes::CONNECTION_TIMEOUT);
    server.join().expect("join server");
}

#[test]
fn real_loopback_control_channel_aborts_early_when_instance_changes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind provider");
    let provider_addr = listener.local_addr().expect("provider addr");
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let provider = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = local_http::read_request(&mut stream);
        let _ = accepted_tx.send(());
        wait_for(Duration::from_secs(2));
    });

    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_check = Arc::clone(&alive);
    let killer = thread::spawn(move || {
        let _ = accepted_rx.recv_timeout(Duration::from_secs(1));
        wait_for(Duration::from_millis(120));
        alive.store(false, Ordering::SeqCst);
    });

    let started = Instant::now();
    let result = crate::app_lifecycle::request_service_connection(
        &AppControlEndpoint {
            url: format!("http://{provider_addr}"),
            token: "tok".to_string(),
        },
        "text-selection.actions",
        "1.0.0",
        SERVICE_CONNECTION_TIMEOUT,
        move || alive_check.load(Ordering::SeqCst),
    );
    let elapsed = started.elapsed();

    assert!(
        matches!(result, Err(ProviderControlFailure::InstanceChanged)),
        "expected InstanceChanged, got {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "实例切换应立即中止等待，而不是等满 3 秒: {elapsed:?}"
    );
    killer.join().expect("join killer");
    provider.join().expect("join provider");
}

// =========================================================================
// Group 6: Declaration Lifecycle via Overlay Install / Update / Withdraw / Rollback (A04)
// =========================================================================

#[test]
fn declaration_updates_and_rollback_keep_discovery_and_connect_accurate_and_user_data_intact() {
    let dir = TempTestDir::new("overlay-a04");
    let app_container = dir.path().join("folders");
    let package_dir = app_container.join("package");
    let data_dir = app_container.join("data");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let user_data_file = data_dir.join("collections.json");
    std::fs::write(&user_data_file, r#"{"userCollections":["work"]}"#).expect("write user data");

    let write_pkg = |tmp: &Path, version: &str, cap_json: Option<&str>| {
        let _ = std::fs::remove_dir_all(tmp);
        std::fs::create_dir_all(tmp).expect("create tmp");
        std::fs::write(
            tmp.join("fw-app.json"),
            json!({
                "type": "desktop-app",
                "id": "folders",
                "name": "收藏集",
                "version": version,
                "package": { "windowsExecutable": "folders.exe" },
                "commands": [{ "id": "open", "title": "打开收藏集" }]
            })
            .to_string(),
        )
        .expect("write manifest");
        std::fs::write(tmp.join("folders.exe"), version.as_bytes()).expect("write exe");
        if let Some(cap) = cap_json {
            std::fs::write(tmp.join("fw-capabilities.json"), cap).expect("write cap");
        }
    };

    let tmp = dir.path().join("staging");
    let exe_path = package_dir.join("folders.exe");
    let app_meta = || {
        vec![RegisteredAppMeta {
            app_id: "folders".to_string(),
            name: Some("收藏集".to_string()),
            exe_path: exe_path.clone(),
            persisted_icon: None,
        }]
    };
    let q_actions = DiscoverQuery {
        protocol: "text-selection.actions".to_string(),
        include_icon: false,
    };

    // 1. 首次安装 v1.0.0：声明 1.0.0
    write_pkg(
        &tmp,
        "1.0.0",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    begin_overlay_dir_from_tmp(&package_dir, &tmp, "v1")
        .expect("install v1")
        .commit()
        .expect("commit v1");
    let res = discover_services(&app_meta(), &q_actions, |_| None);
    assert_eq!(res.providers[0].versions, vec!["1.0.0"]);

    // 2. 升级 v1.1.0：增项 2.0.0
    write_pkg(
        &tmp,
        "1.1.0",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"},{"protocol":"text-selection.actions","version":"2.0.0"}]}"#),
    );
    begin_overlay_dir_from_tmp(&package_dir, &tmp, "v2")
        .expect("update v2")
        .commit()
        .expect("commit v2");
    let res = discover_services(&app_meta(), &q_actions, |_| None);
    assert_eq!(res.providers[0].versions, vec!["1.0.0", "2.0.0"]);

    // 3. 升级 v2.0.0：撤下末项（显式空列表覆盖）-> 发现为空，无残留服务
    write_pkg(
        &tmp,
        "2.0.0",
        Some(r#"{"schemaVersion":"1.0.0","services":[]}"#),
    );
    begin_overlay_dir_from_tmp(&package_dir, &tmp, "v3")
        .expect("update v3")
        .commit()
        .expect("commit v3");
    let res = discover_services(&app_meta(), &q_actions, |_| None);
    assert!(res.providers.is_empty());
    assert!(res.errors.is_empty());

    // 4. 升级 v2.1.0（恢复 3.0.0）但在提交前失败回滚 -> 仍维持 v2.0.0 的空列表
    write_pkg(
        &tmp,
        "2.1.0",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"3.0.0"}]}"#),
    );
    let pending = begin_overlay_dir_from_tmp(&package_dir, &tmp, "v4").expect("stage v4");
    pending.rollback().expect("rollback v4");
    let res = discover_services(&app_meta(), &q_actions, |_| None);
    assert!(res.providers.is_empty());
    assert_eq!(
        std::fs::read_to_string(&user_data_file).expect("read user data"),
        r#"{"userCollections":["work"]}"#,
        "升级与回滚全过程不得改动用户数据"
    );
}

// =========================================================================
// Group 7: Process Identity Consistency & Lazy Metadata/Icon Resolution Regressions
// =========================================================================

#[test]
fn connect_rejects_old_running_process_when_registered_path_switches_to_new_program() {
    let dir = TempTestDir::new("path-switch-before");
    let v1 = dir.create_app_in_dir(
        "folders-v1",
        "folders",
        "收藏集 V1",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let v2 = dir.create_app_in_dir(
        "folders-v2",
        "folders",
        "收藏集 V2",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"},{"protocol":"text-selection.actions","version":"2.0.0"}]}"#),
    );

    let backend = Arc::new(MockBackend::new(vec![v1.clone()]));
    backend.set_runtime_for_exe(
        "folders",
        v1.exe_path.clone(),
        ManagedRuntimeState::ControlReady {
            instance_seq: 1,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:43001".to_string(),
                token: "v1-ctrl".to_string(),
            },
        },
    );

    // 旧程序 V1 仍在运行期间，将同一 appId 的注册路径改为新程序 V2
    backend.upsert_app(v2);

    for ver in ["1.0.0", "2.0.0"] {
        let err = connect_service(
            backend.as_ref(),
            &ConnectRequest {
                app_id: "folders".to_string(),
                protocol: "text-selection.actions".to_string(),
                version: ver.to_string(),
            },
            SERVICE_CONNECTION_TIMEOUT,
        )
        .expect_err("注册路径切换后绝不能向旧进程索取连接");
        assert_eq!(err.status, 503);
        assert_eq!(err.error.code, error_codes::APP_NOT_RUNNING);
        assert!(
            err.error.message.contains("不一致") && err.error.message.contains("停止或重启"),
            "冲突说明应清晰提示路径不一致并交由用户停止或重启: {}",
            err.error.message
        );
    }

    assert_eq!(
        backend.control_calls.load(Ordering::SeqCst),
        0,
        "旧进程控制通道不得收到任何 getServiceConnection 请求"
    );
}

#[test]
fn connect_discards_late_reply_when_registered_path_switches_or_unregisters_mid_flight() {
    let dir = TempTestDir::new("path-switch-midflight");
    let v1 = dir.create_app_in_dir(
        "folders-v1",
        "folders",
        "收藏集 V1",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    let v2 = dir.create_app_in_dir(
        "folders-v2",
        "folders",
        "收藏集 V2",
        "folders.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );

    // 1. 请求在途时注册路径切换为 V2（V1 进程尚未退出，仍回 200）
    let backend = Arc::new(MockBackend::new(vec![v1.clone()]));
    backend.set_runtime_for_exe(
        "folders",
        v1.exe_path.clone(),
        ManagedRuntimeState::ControlReady {
            instance_seq: 7,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:43002".to_string(),
                token: "v1-ctrl".to_string(),
            },
        },
    );
    let backend_cb = Arc::clone(&backend);
    let v2_for_cb = v2.clone();
    backend.set_control_handler(move |_id, _seq, _exe, _ep, _proto, _ver, _timeout| {
        backend_cb.upsert_app(v2_for_cb.clone());
        Ok(ProviderControlReply {
            status: 200,
            body: br#"{"connection":{"baseUrl":"http://127.0.0.1:49999","from":"stale-v1"}}"#
                .to_vec(),
        })
    });

    let err = connect_service(
        backend.as_ref(),
        &ConnectRequest {
            app_id: "folders".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .expect_err("在途改注册路径必须丢弃旧进程迟到应答");
    assert_eq!(err.status, 503);
    assert_eq!(err.error.code, error_codes::APP_NOT_RUNNING);

    // 2. 请求在途时目标应用取消注册 -> 丢弃旧进程迟到应答并返回 404 APP_NOT_REGISTERED
    let backend2 = Arc::new(MockBackend::new(vec![v1.clone()]));
    backend2.set_runtime_for_exe(
        "folders",
        v1.exe_path.clone(),
        ManagedRuntimeState::ControlReady {
            instance_seq: 8,
            endpoint: AppControlEndpoint {
                url: "http://127.0.0.1:43003".to_string(),
                token: "v1-ctrl".to_string(),
            },
        },
    );
    let backend2_cb = Arc::clone(&backend2);
    backend2.set_control_handler(move |id, _seq, _exe, _ep, _proto, _ver, _timeout| {
        backend2_cb.remove_app(id);
        Ok(ProviderControlReply {
            status: 200,
            body: br#"{"connection":{"baseUrl":"http://127.0.0.1:49998","from":"removed"}}"#
                .to_vec(),
        })
    });

    let err2 = connect_service(
        backend2.as_ref(),
        &ConnectRequest {
            app_id: "folders".to_string(),
            protocol: "text-selection.actions".to_string(),
            version: "1.0.0".to_string(),
        },
        SERVICE_CONNECTION_TIMEOUT,
    )
    .expect_err("在途取消注册必须丢弃迟到应答");
    assert_eq!(err2.status, 404);
    assert_eq!(err2.error.code, error_codes::APP_NOT_REGISTERED);
}

#[test]
fn discover_services_lazily_resolves_name_and_icon_only_for_matching_providers() {
    let dir = TempTestDir::new("lazy-discover");
    let mut matched = dir.create_app(
        "matched-app",
        "Matched",
        "matched.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"text-selection.actions","version":"1.0.0"}]}"#),
    );
    // 清除持久化名称，验证名称回落只对命中应用触发
    matched.name = None;

    let mut unrelated_no_decl = dir.create_app("unrelated-plain", "Plain", "plain.exe", None);
    unrelated_no_decl.name = None;

    let mut unrelated_other_proto = dir.create_app(
        "unrelated-search",
        "Search",
        "search.exe",
        Some(r#"{"schemaVersion":"1.0.0","services":[{"protocol":"filesystem.search","version":"1.0.0"}]}"#),
    );
    unrelated_other_proto.name = None;

    let apps = vec![matched, unrelated_no_decl, unrelated_other_proto];
    let name_reads = Mutex::new(Vec::<String>::new());
    let icon_reads = Mutex::new(Vec::<String>::new());

    // includeIcon=false：名称回落仅读取 matched-app，图标零读取
    let res_no_icon = discover_services_with_resolvers(
        &apps,
        &DiscoverQuery {
            protocol: "text-selection.actions".to_string(),
            include_icon: false,
        },
        |meta| {
            name_reads.lock().unwrap().push(meta.app_id.clone());
            Some("来自清单的名称".to_string())
        },
        |meta| {
            icon_reads.lock().unwrap().push(meta.app_id.clone());
            Some("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=".to_string())
        },
    );
    assert_eq!(res_no_icon.providers.len(), 1);
    assert_eq!(res_no_icon.providers[0].name, "来自清单的名称");
    assert_eq!(*name_reads.lock().unwrap(), vec!["matched-app".to_string()]);
    assert!(icon_reads.lock().unwrap().is_empty());

    // includeIcon=true：名称回落与图标解析均仅触碰 matched-app，零触碰无关应用
    name_reads.lock().unwrap().clear();
    let res_with_icon = discover_services_with_resolvers(
        &apps,
        &DiscoverQuery {
            protocol: "text-selection.actions".to_string(),
            include_icon: true,
        },
        |meta| {
            name_reads.lock().unwrap().push(meta.app_id.clone());
            Some("来自清单的名称".to_string())
        },
        |meta| {
            icon_reads.lock().unwrap().push(meta.app_id.clone());
            Some("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=".to_string())
        },
    );
    assert_eq!(res_with_icon.providers.len(), 1);
    assert!(res_with_icon.providers[0].icon.is_some());
    assert_eq!(*name_reads.lock().unwrap(), vec!["matched-app".to_string()]);
    assert_eq!(*icon_reads.lock().unwrap(), vec!["matched-app".to_string()]);
}

// =========================================================================
// Property Tests (proptest! with failure_persistence: None)
// =========================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn arbitrary_bytes_declaration_parser_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = parse_service_declaration_bytes("fuzz-app", &bytes);
    }

    #[test]
    fn arbitrary_connect_body_parser_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = parse_connect_request(&bytes);
    }

    #[test]
    fn arbitrary_provider_reply_never_returns_forged_host_error_code(
        status in prop::sample::select(vec![200u16, 400, 404, 500, 502, 503]),
        code in "FW_HOST_[A-Z0-9_]{1,24}",
        msg in ".{1,32}",
    ) {
        let body = json!({ "error": { "code": code, "message": msg } }).to_string();
        let err = parse_provider_control_reply(status, body.as_bytes()).expect_err("must reject spoofed host code");
        prop_assert_eq!(err.status, 502);
        prop_assert_eq!(err.error.code, error_codes::INVALID_RESPONSE);
    }

    #[test]
    fn valid_generated_protocol_ids_always_pass(
        domain in "[a-z]{1,8}(-[a-z]{1,8}){0,2}",
        func in "[a-z]{1,8}(-[a-z]{1,8}){0,2}",
    ) {
        let proto = format!("{domain}.{func}");
        prop_assert!(is_valid_protocol_id(&proto));
    }

    #[test]
    fn valid_generated_semver_always_pass(
        major in 0u32..1000,
        minor in 0u32..1000,
        patch in 0u32..1000,
    ) {
        let ver = format!("{major}.{minor}.{patch}");
        prop_assert!(is_valid_semver(&ver));
    }
}
