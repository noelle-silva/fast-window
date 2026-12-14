//! FastWindow CLI (`fwin`) 端到端 HTTP 契约与语义锁定测试（TDD 前置编写）。
//!
//! 端口一律交给操作系统分配（`127.0.0.1:0`），不写死任何数字，
//! 确保多分支、多进程并行跑测试时互不冲突。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use fastwindow_cli::cli;
use fastwindow_cli::config::{ConfigFile, ConfigSource};
use fastwindow_cli::exit_code;
use serde_json::{json, Value};

#[derive(Clone, Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Clone)]
struct MockResponse {
    status: u16,
    body: String,
}

impl MockResponse {
    fn ok(body: Value) -> Self {
        Self {
            status: 200,
            body: body.to_string(),
        }
    }

    fn with_status(status: u16, body: Value) -> Self {
        Self {
            status,
            body: body.to_string(),
        }
    }
}

type RouteHandler = Arc<dyn Fn(&CapturedRequest) -> MockResponse + Send + Sync>;

struct StubHost {
    port: u16,
    requests: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl StubHost {
    fn start(handler: impl Fn(&CapturedRequest) -> MockResponse + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stub host");
        let port = listener.local_addr().expect("local addr").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let handler: RouteHandler = Arc::new(handler);

        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                handle_connection(stream, &captured, &handler);
            }
        });

        Self { port, requests }
    }

    fn run(&self, args: &[&str]) -> fastwindow_cli::render::Rendered {
        self.run_with_stdin(args, "")
    }

    fn run_with_stdin(&self, args: &[&str], stdin_text: &str) -> fastwindow_cli::render::Rendered {
        let mut owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        owned.push("--port".to_string());
        owned.push(self.port.to_string());
        let invocation = cli::parse(&owned).expect("parse should succeed");
        let mut cursor = Cursor::new(stdin_text.as_bytes().to_vec());
        cli::execute(
            &invocation,
            &ConfigSource::InMemory(ConfigFile::default()),
            &mut cursor,
        )
    }

    fn recorded(&self) -> Vec<CapturedRequest> {
        self.requests.lock().expect("lock requests").clone()
    }
}

fn handle_connection(
    mut stream: TcpStream,
    captured: &Arc<Mutex<Vec<CapturedRequest>>>,
    handler: &RouteHandler,
) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    let method = parts.first().copied().unwrap_or("").to_string();
    let path = parts.get(1).copied().unwrap_or("").to_string();

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let req = CapturedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    };
    captured.lock().expect("lock").push(req.clone());

    let resp = handler(&req);
    let reason = match resp.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let wire = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        resp.status,
        reason,
        resp.body.len(),
        resp.body
    );
    let _ = stream.write_all(wire.as_bytes());
    let _ = stream.flush();
}

fn parse_json_output(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("应输出合法 JSON，实际: {text}\n错误: {e}"))
}

// =========================================================================
// 1. CLI 本体规范：--help 与 guide 分职、版本、退出码与 --json 契约
// =========================================================================

#[test]
fn help_and_guide_are_strictly_separated() {
    let help = cli::parse(&["--help".to_string()]).expect("help parses");
    let mut empty = Cursor::new(Vec::<u8>::new());
    let help_out = cli::execute(&help, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(help_out.exit_code, exit_code::OK);
    assert!(help_out.text.contains("fwin"));
    assert!(help_out.text.contains("--json"));
    assert!(help_out.text.contains("guide"));
    assert!(!help_out.text.contains("cap "), "主帮助不应包含已退役的 cap 命令组");
    assert!(!help_out.text.contains("能力 API"), "主帮助不应宣传已退役的能力 API");

    let guide_list = cli::parse(&["guide".to_string()]).expect("guide list parses");
    let list_out = cli::execute(
        &guide_list,
        &ConfigSource::InMemory(ConfigFile::default()),
        &mut empty,
    );
    assert_eq!(list_out.exit_code, exit_code::OK);
    assert!(list_out.text.contains("overview"));
    assert!(list_out.text.contains("setup"));
    assert!(list_out.text.contains("ai"));

    let guide_ai = cli::parse(&["guide".to_string(), "ai".to_string()]).expect("guide ai parses");
    let ai_out = cli::execute(&guide_ai, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(ai_out.exit_code, exit_code::OK);
    assert!(ai_out.text.contains("--json"));
    assert!(ai_out.text.contains("退出码"));
    assert!(!ai_out.text.contains("fwin cap"), "guide ai 不得引用已退役的 fwin cap");

    let guide_overview = cli::parse(&["guide".to_string(), "overview".to_string()]).expect("overview parses");
    let overview_out = cli::execute(&guide_overview, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(overview_out.exit_code, exit_code::OK);
    assert!(overview_out.text.contains("五大控制能力域"));
    assert!(!overview_out.text.contains("`cap`"));

    let guide_boundaries = cli::parse(&["guide".to_string(), "boundaries".to_string()]).expect("boundaries parses");
    let boundaries_out = cli::execute(&guide_boundaries, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(boundaries_out.exit_code, exit_code::OK);
    assert!(!boundaries_out.text.contains("fwin cap"));
    assert!(boundaries_out.text.contains("快捷命令"));

    let guide_unknown = cli::parse(&["guide".to_string(), "nonexistent".to_string()]).expect("parse");
    let err_out = cli::execute(
        &guide_unknown,
        &ConfigSource::InMemory(ConfigFile::default()),
        &mut empty,
    );
    assert_eq!(err_out.exit_code, exit_code::USAGE_ERROR);
    assert!(err_out.text.contains("overview"));
}

#[test]
fn version_reports_fwin_and_supports_json() {
    let mut empty = Cursor::new(Vec::<u8>::new());
    let inv = cli::parse(&["--version".to_string(), "--json".to_string()]).expect("parse");
    let out = cli::execute(&inv, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(out.exit_code, exit_code::OK);
    let parsed = parse_json_output(&out.text);
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["data"]["name"], "fwin");
    assert_eq!(parsed["data"]["version"], "0.3.0");
    assert_eq!(parsed["data"]["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn parse_error_in_json_mode_emits_structured_json_and_usage_exit_code() {
    let err = cli::parse(&["--json".to_string(), "--unknown-flag".to_string()])
        .expect_err("unknown flag must fail");
    assert_eq!(err.exit_code, exit_code::USAGE_ERROR);
    assert!(err.json);
    let rendered = cli::render_parse_error(&err);
    assert_eq!(rendered.exit_code, exit_code::USAGE_ERROR);
    let parsed = parse_json_output(&rendered.text);
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "INVALID_ARGUMENT");
}

// =========================================================================
// 2. 便携配置管理与显式配置失败不静默回退
// =========================================================================

#[test]
fn config_subcommands_manage_host_port_token_and_mask_secret() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("config.toml");
    let source = ConfigSource::Explicit(cfg_path.clone());
    let mut empty = Cursor::new(Vec::<u8>::new());

    let set_port = cli::parse(&["config".into(), "set-port".into(), "51234".into()]).unwrap();
    let out = cli::execute(&set_port, &source, &mut empty);
    assert_eq!(out.exit_code, exit_code::OK);

    let set_host = cli::parse(&["config".into(), "set-host".into(), "127.0.0.1".into()]).unwrap();
    assert_eq!(cli::execute(&set_host, &source, &mut empty).exit_code, exit_code::OK);

    // 通过 stdin 写入令牌，避免命令行历史泄露机密
    let set_token = cli::parse(&[
        "config".into(),
        "set-token".into(),
        "--token-file".into(),
        "-".into(),
    ])
    .unwrap();
    let mut stdin = Cursor::new(b"secret-token-abcdef123456\n".to_vec());
    let out = cli::execute(&set_token, &source, &mut stdin);
    assert_eq!(out.exit_code, exit_code::OK);

    // config show 人类模式下必须对令牌脱敏
    let show = cli::parse(&["config".into(), "show".into()]).unwrap();
    let show_out = cli::execute(&show, &source, &mut empty);
    assert_eq!(show_out.exit_code, exit_code::OK);
    assert!(show_out.text.contains("51234"));
    assert!(!show_out.text.contains("secret-token-abcdef123456"));

    // clear-token 清除令牌
    let clear = cli::parse(&["config".into(), "clear-token".into()]).unwrap();
    assert_eq!(cli::execute(&clear, &source, &mut empty).exit_code, exit_code::OK);
    let reloaded = fastwindow_cli::config::load(&cfg_path).unwrap();
    assert_eq!(reloaded.token, None);
    assert_eq!(reloaded.port, Some(51234));
}

#[test]
fn corrupt_explicit_config_fails_with_config_error_never_silent_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("broken.toml");
    std::fs::write(&cfg_path, "port = [invalid toml").unwrap();

    let source = ConfigSource::Explicit(cfg_path);
    let inv = cli::parse(&["ping".into(), "--json".into()]).unwrap();
    let mut empty = Cursor::new(Vec::<u8>::new());
    let out = cli::execute(&inv, &source, &mut empty);
    assert_eq!(out.exit_code, exit_code::CONFIG_ERROR);
    let parsed = parse_json_output(&out.text);
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "CONFIG_INVALID");
}

// =========================================================================
// 3. 连通性、鉴权令牌与语义化退出码
// =========================================================================

#[test]
fn ping_reaches_host_and_reports_auth_status() {
    let host = StubHost::start(|req| {
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/health");
        MockResponse::ok(json!({
            "ok": true,
            "name": "Fast Window",
            "version": "1.9.6",
            "profile": "release",
            "port": 47821,
            "authRequired": true
        }))
    });

    let out = host.run(&["ping", "--json"]);
    assert_eq!(out.exit_code, exit_code::OK);
    let parsed = parse_json_output(&out.text);
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["data"]["version"], "1.9.6");
    assert_eq!(parsed["data"]["authRequired"], true);
}

#[test]
fn token_header_is_sent_and_401_maps_to_auth_exit_code() {
    let host = StubHost::start(|req| {
        if req.headers.get("x-fw-control-token").map(String::as_str) != Some("my-secret") {
            return MockResponse::with_status(
                401,
                json!({
                    "ok": false,
                    "code": "UNAUTHORIZED",
                    "message": "控制令牌无效或缺失"
                }),
            );
        }
        MockResponse::ok(json!({ "ok": true, "apps": [] }))
    });

    let denied = host.run(&["apps", "--json"]);
    assert_eq!(denied.exit_code, exit_code::AUTH_ERROR);
    let parsed = parse_json_output(&denied.text);
    assert_eq!(parsed["error"]["code"], "UNAUTHORIZED");

    let allowed = host.run(&["apps", "--token", "my-secret", "--json"]);
    assert_eq!(allowed.exit_code, exit_code::OK);
}

#[test]
fn unreachable_host_returns_transport_exit_code_with_production_setup_hint() {
    let unused_port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let inv = cli::parse(&["ping".into(), "--port".into(), unused_port.to_string()]).unwrap();
    let mut empty = Cursor::new(Vec::<u8>::new());
    let out = cli::execute(&inv, &ConfigSource::InMemory(ConfigFile::default()), &mut empty);
    assert_eq!(out.exit_code, exit_code::TRANSPORT_ERROR);
    assert!(out.text.contains("设置"));
    assert!(out.text.contains("端口"));
}

#[test]
fn not_found_and_ambiguous_errors_map_to_exit_code_6() {
    let host = StubHost::start(|_| {
        MockResponse::with_status(
            404,
            json!({
                "ok": false,
                "code": "TARGET_NOT_FOUND",
                "message": "找不到应用「foo」"
            }),
        )
    });

    let out = host.run(&["stop", "foo"]);
    assert_eq!(out.exit_code, exit_code::NOT_FOUND_OR_CONFLICT);
    assert!(out.text.contains("TARGET_NOT_FOUND"));
}

// =========================================================================
// 4. 五大宿主管理控制能力域 HTTP 契约锁定与旧能力命令退役校验
// =========================================================================

#[test]
fn app_update_and_unregister_and_shortcut_commands_match_v1_contract() {
    let host = StubHost::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/apps/update") => MockResponse::ok(json!({
            "ok": true,
            "data": {
                "appId": "venera",
                "dryRun": true,
                "before": { "id": "venera", "name": "Venera", "displayMode": "default" },
                "after": { "id": "venera", "name": "漫画", "displayMode": "window", "autoStart": true }
            }
        })),
        ("POST", "/v1/apps/unregister") => MockResponse::ok(json!({
            "ok": true,
            "data": { "appId": "venera", "name": "Venera", "removed": true, "dryRun": false }
        })),
        ("POST", "/v1/apps/shortcuts/upsert") => MockResponse::ok(json!({
            "ok": true,
            "data": { "appId": "venera", "shortcutId": "search", "replaced": false, "dryRun": false }
        })),
        ("POST", "/v1/apps/shortcuts/remove") => MockResponse::ok(json!({
            "ok": true,
            "data": { "appId": "venera", "shortcutId": "search", "removed": true, "dryRun": false }
        })),
        _ => MockResponse::with_status(404, json!({ "ok": false, "code": "NOT_FOUND", "message": "unexpected" })),
    });

    let upd = host.run(&[
        "app",
        "update",
        "venera",
        "--name",
        "漫画",
        "--display-mode",
        "window",
        "--auto-start",
        "true",
        "--clear-hotkey",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(upd.exit_code, exit_code::OK, "{}", upd.text);

    let unreg = host.run(&["app", "unregister", "venera", "--stop", "--json"]);
    assert_eq!(unreg.exit_code, exit_code::OK, "{}", unreg.text);

    let sc_set = host.run(&[
        "app",
        "shortcut",
        "set",
        "venera",
        "--id",
        "search",
        "--title",
        "搜索漫画",
        "--hotkey",
        "Alt+S",
        "--json",
    ]);
    assert_eq!(sc_set.exit_code, exit_code::OK, "{}", sc_set.text);

    let sc_rm = host.run(&["app", "shortcut", "remove", "venera", "--id", "search", "--json"]);
    assert_eq!(sc_rm.exit_code, exit_code::OK, "{}", sc_rm.text);

    let reqs = host.recorded();
    assert_eq!(reqs.len(), 4);
    let update_body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(update_body["target"], "venera");
    assert_eq!(update_body["dryRun"], true);
    assert_eq!(update_body["patch"]["name"], "漫画");
    assert_eq!(update_body["patch"]["displayMode"], "window");
    assert_eq!(update_body["patch"]["autoStart"], true);
    assert!(update_body["patch"]["hotkey"].is_null());

    let unreg_body: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(unreg_body["stopFirst"], true);
}

#[test]
fn store_catalog_install_update_and_tasks_match_v1_contract() {
    let host = StubHost::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/store/catalog") => MockResponse::ok(json!({
            "ok": true,
            "data": {
                "catalogVersion": 2,
                "apps": [
                    {
                        "id": "venera",
                        "name": "Venera",
                        "version": "2.0.0",
                        "installed": true,
                        "installedVersion": "1.2.0",
                        "updateAvailable": true
                    }
                ]
            }
        })),
        ("POST", "/v1/store/update") => MockResponse::ok(json!({
            "ok": true,
            "data": {
                "tasks": [
                    { "appId": "venera", "appName": "Venera", "action": "update", "phase": "applying", "status": "succeeded" }
                ]
            }
        })),
        ("GET", "/v1/store/tasks") => MockResponse::ok(json!({
            "ok": true,
            "data": { "tasks": [] }
        })),
        _ => MockResponse::with_status(404, json!({ "ok": false, "code": "NOT_FOUND", "message": "unexpected" })),
    });

    let list_out = host.run(&["store", "list", "--outdated", "--json"]);
    assert_eq!(list_out.exit_code, exit_code::OK, "{}", list_out.text);

    let upd_out = host.run(&["store", "update", "--all", "--wait", "--json"]);
    assert_eq!(upd_out.exit_code, exit_code::OK, "{}", upd_out.text);

    let tasks_out = host.run(&["store", "tasks", "--json"]);
    assert_eq!(tasks_out.exit_code, exit_code::OK, "{}", tasks_out.text);

    let reqs = host.recorded();
    let list_body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(list_body["outdatedOnly"], true);
    let upd_body: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(upd_body["all"], true);
    assert_eq!(upd_body["wait"], true);
}

#[test]
fn service_info_and_config_support_stdin_key_file() {
    let host = StubHost::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/service/info") => MockResponse::ok(json!({
            "ok": true,
            "data": { "appId": "eucli-box", "appKind": "service-app" }
        })),
        ("POST", "/v1/service/config") => MockResponse::ok(json!({
            "ok": true,
            "data": { "appId": "eucli-box", "updated": { "port": "18888", "key": "updated" } }
        })),
        _ => MockResponse::with_status(404, json!({ "ok": false, "code": "NOT_FOUND", "message": "unexpected" })),
    });

    let info_out = host.run(&["service", "info", "eucli-box", "--json"]);
    assert_eq!(info_out.exit_code, exit_code::OK, "{}", info_out.text);

    let set_out = host.run_with_stdin(
        &["service", "set", "eucli-box", "--port", "18888", "--key-file", "-", "--json"],
        "service-secret-key\n",
    );
    assert_eq!(set_out.exit_code, exit_code::OK, "{}", set_out.text);

    let reqs = host.recorded();
    let set_body: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(set_body["port"], 18888);
    assert_eq!(set_body["key"], "service-secret-key");
}

#[test]
fn retired_capability_commands_and_aliases_are_rejected() {
    for raw_args in [
        vec!["cap"],
        vec!["cap", "list", "ai-once"],
        vec!["cap", "options", "ai-once", "ask", "--source", "models"],
        vec!["cap", "invoke", "ai-once", "ask"],
        vec!["capability", "ai-once"],
        vec!["--json", "cap", "list", "ai-once"],
        vec!["--json", "capability", "ai-once"],
    ] {
        let args: Vec<String> = raw_args.into_iter().map(String::from).collect();
        let err = cli::parse(&args).expect_err(&format!("已退役命令必须拒绝解析: {:?}", args));
        assert_eq!(err.exit_code, exit_code::USAGE_ERROR);
        assert_eq!(err.code, "INVALID_ARGUMENT");
    }
}

#[test]
fn app_update_supports_stdin_json_patch_avoiding_shell_escaping() {
    let host = StubHost::start(|req| {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/apps/update");
        MockResponse::ok(json!({
            "ok": true,
            "data": {
                "appId": "venera",
                "dryRun": false,
                "before": { "id": "venera", "name": "Venera" },
                "after": { "id": "venera", "name": "漫画\"精选\"\n第二行" }
            }
        }))
    });

    let out = host.run_with_stdin(
        &["app", "update", "venera", "--patch-file", "-", "--json"],
        r#"{"name":"漫画\"精选\"\n第二行"}"#,
    );
    assert_eq!(out.exit_code, exit_code::OK, "{}", out.text);
    let parsed = parse_json_output(&out.text);
    assert_eq!(parsed["data"]["after"]["name"], "漫画\"精选\"\n第二行");

    let reqs = host.recorded();
    let body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(body["target"], "venera");
    assert_eq!(body["patch"]["name"], "漫画\"精选\"\n第二行");
}

#[test]
fn shortcut_list_live_and_host_env_match_v1_contract() {
    let host = StubHost::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/v1/apps/shortcuts/list") => MockResponse::ok(json!({
            "ok": true,
            "data": {
                "appId": "venera",
                "name": "Venera",
                "registered": [],
                "live": [{ "id": "open", "title": "打开" }]
            }
        })),
        ("GET", "/v1/host/env") => MockResponse::ok(json!({
            "ok": true,
            "data": {
                "vars": [
                    { "name": "FW_HOST_SERVICE_URL", "value": "http://127.0.0.1:54321" },
                    { "name": "FW_HOST_SERVICE_TOKEN", "value": "…" }
                ]
            }
        })),
        _ => MockResponse::with_status(404, json!({ "ok": false, "code": "NOT_FOUND", "message": "unexpected" })),
    });

    let sc = host.run(&["app", "shortcut", "list", "venera", "--live", "--wake", "--json"]);
    assert_eq!(sc.exit_code, exit_code::OK, "{}", sc.text);
    let sc_json = parse_json_output(&sc.text);
    assert_eq!(sc_json["data"]["live"][0]["id"], "open");

    let env_alias = host.run(&["env", "--json"]);
    assert_eq!(env_alias.exit_code, exit_code::OK, "{}", env_alias.text);
    let env_json = parse_json_output(&env_alias.text);
    assert_eq!(env_json["data"]["vars"][0]["name"], "FW_HOST_SERVICE_URL");
    assert_eq!(env_json["data"]["vars"][1]["name"], "FW_HOST_SERVICE_TOKEN");
    assert_eq!(env_json["data"]["vars"][1]["value"], "…");

    let reqs = host.recorded();
    let sc_body: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(sc_body["target"], "venera");
    assert_eq!(sc_body["live"], true);
    assert_eq!(sc_body["wake"], true);
}

#[test]
fn host_settings_window_and_toast_match_v1_contract() {
    let host = StubHost::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/host/settings") => MockResponse::ok(json!({
            "ok": true,
            "data": { "wakeShortcut": "control+alt+Space", "focusMode": "autoHide" }
        })),
        ("POST", "/v1/host/settings") => MockResponse::ok(json!({
            "ok": true,
            "data": { "before": { "focusMode": "autoHide" }, "after": { "focusMode": "alwaysOnTop" } }
        })),
        ("POST", "/v1/host/window") => MockResponse::ok(json!({
            "ok": true,
            "data": { "action": "show", "applied": true }
        })),
        ("POST", "/v1/host/toast") => MockResponse::ok(json!({
            "ok": true,
            "data": { "message": "操作已完成" }
        })),
        _ => MockResponse::with_status(404, json!({ "ok": false, "code": "NOT_FOUND", "message": "unexpected" })),
    });

    assert_eq!(host.run(&["host", "settings", "--json"]).exit_code, exit_code::OK);
    assert_eq!(
        host.run(&["host", "set", "--focus-mode", "alwaysOnTop", "--json"]).exit_code,
        exit_code::OK
    );
    assert_eq!(host.run(&["host", "window", "show", "--json"]).exit_code, exit_code::OK);
    assert_eq!(host.run(&["host", "toast", "操作已完成", "--json"]).exit_code, exit_code::OK);

    let reqs = host.recorded();
    let set_body: Value = serde_json::from_str(&reqs[1].body).unwrap();
    assert_eq!(set_body["focusMode"], "alwaysOnTop");
    let win_body: Value = serde_json::from_str(&reqs[2].body).unwrap();
    assert_eq!(win_body["action"], "show");
    let toast_body: Value = serde_json::from_str(&reqs[3].body).unwrap();
    assert_eq!(toast_body["message"], "操作已完成");
}
