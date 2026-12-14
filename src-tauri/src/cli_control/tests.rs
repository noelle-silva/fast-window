//! 正式版命令行控制服务（`cli_control`）单元测试与属性测试（TDD 前置编写）。
//!
//! 锁定：
//! - 启停策略与端口优先级（启动配置 > cliControlPort > 旧 devConsolePort > 默认值）
//! - 持久化令牌鉴权（`/health` 免鉴权、其余受控接口 401 拒绝、常量时间比对）
//! - 临时端口 `127.0.0.1:0` 真实 HTTP 启停生命周期（零 `std::thread::sleep`）
//! - 注册信息 patch 严格校验、空值清除与 dry-run 预览
//! - 宿主快捷命令增改删校验
//! - 商店目录 v2 解析与 SemVer 升级判定
//! - 宿主设置与窗口动作校验

use std::io::{Read, Write};
use std::net::TcpStream;

use proptest::prelude::*;
use serde_json::{json, Map, Value};

use crate::cli_control::auth::{
    authorize_request, generate_token, mask_token, tokens_match, validate_token_input,
};
use crate::cli_control::config::{
    decide_config, ensure_host_port_writable, parse_configured_port, ControlPortSource,
    DEFAULT_CONTROL_PORT,
};
use crate::app_installer::{AppPackageCommand, InstalledAppInfo};
use crate::cli_control::handlers::apps::{
    apply_shortcut_remove, apply_shortcut_upsert, build_cli_register_record, preview_app_patch,
    validate_app_patch, ShortcutUpsertInput,
};
use crate::cli_control::handlers::host::{
    format_host_env_vars, parse_focus_mode, parse_window_action, validate_host_settings_patch,
    validate_toast_message, HostWindowAction,
};
use crate::cli_control::handlers::service::validate_service_config_input;
use crate::cli_control::handlers::store::{
    compare_semver, evaluate_host_update, parse_semver_strict, parse_store_catalog,
    HostUpdateStatus,
};
use crate::cli_control::server::EphemeralTestServer;
use crate::windowing::MainWindowFocusMode;

// =========================================================================
// 1. 启用开关与端口裁决（唯一正式本体：无 debug/dev 隐式分裂）
// =========================================================================

#[test]
fn pure_default_is_disabled_on_default_port() {
    let resolved = decide_config(None, &Map::new());
    assert!(!resolved.enabled);
    assert_eq!(resolved.port, DEFAULT_CONTROL_PORT);
    assert_eq!(resolved.port_source, ControlPortSource::Default);
    assert!(!resolved.pinned_by_launch_config);
    assert_eq!(resolved.warning, None);
}

#[test]
fn launch_config_port_explicitly_enables_and_pins_port() {
    let mut host_cfg = Map::new();
    host_cfg.insert("cliControlEnabled".into(), json!(false));
    host_cfg.insert("cliControlPort".into(), json!(50001));

    let resolved = decide_config(Some(20021), &host_cfg);
    assert!(resolved.enabled);
    assert_eq!(resolved.port, 20021);
    assert_eq!(resolved.port_source, ControlPortSource::LaunchConfig);
    assert!(resolved.pinned_by_launch_config);
    assert_eq!(resolved.warning, None);
}

#[test]
fn host_config_cli_control_port_beats_legacy_dev_console_port() {
    let mut host_cfg = Map::new();
    host_cfg.insert("cliControlEnabled".into(), json!(true));
    host_cfg.insert("cliControlPort".into(), json!(51000));
    host_cfg.insert("devConsolePort".into(), json!(50001));

    let resolved = decide_config(None, &host_cfg);
    assert!(resolved.enabled);
    assert_eq!(resolved.port, 51000);
    assert_eq!(resolved.port_source, ControlPortSource::HostConfig);
}

#[test]
fn legacy_dev_console_port_is_honored_when_new_key_is_absent() {
    let mut host_cfg = Map::new();
    host_cfg.insert("cliControlEnabled".into(), json!(true));
    host_cfg.insert("devConsolePort".into(), json!(50001));

    let resolved = decide_config(None, &host_cfg);
    assert!(resolved.enabled);
    assert_eq!(resolved.port, 50001);
    assert_eq!(resolved.port_source, ControlPortSource::HostConfig);
}

#[test]
fn unusable_ports_are_rejected_with_explanation() {
    for raw in [json!(0), json!(80), json!(1023), json!(70000), json!(-1), json!("abc"), json!(5000.5), Value::Null] {
        assert!(parse_configured_port(Some(&raw)).is_err(), "应当拒绝端口值: {raw}");
    }
    assert!(ensure_host_port_writable(Some(20021)).is_err());
    assert!(ensure_host_port_writable(None).is_ok());
}

// =========================================================================
// 2. 持久化令牌鉴权安全边界
// =========================================================================

#[test]
fn health_is_always_accessible_and_protected_routes_enforce_token() {
    let expected = Some("fwin_test_secret_token_0123456789abcdef");
    assert!(authorize_request("GET", "/health", expected, None, None).is_ok());
    assert!(authorize_request("GET", "/apps", expected, None, None).is_err());
    assert!(authorize_request("POST", "/v1/apps/update", expected, Some("wrong"), None).is_err());
    assert!(authorize_request("POST", "/v1/apps/update", expected, expected, None).is_ok());
    assert!(authorize_request(
        "POST",
        "/v1/apps/update",
        expected,
        None,
        Some("Bearer fwin_test_secret_token_0123456789abcdef")
    )
    .is_ok());
    // 未配置令牌时本地回环允许无令牌访问
    assert!(authorize_request("POST", "/v1/apps/update", None, None, None).is_ok());
}

#[test]
fn token_generation_matching_and_masking_invariants() {
    let t1 = generate_token().expect("generate token");
    let t2 = generate_token().expect("generate token 2");
    assert!(t1.starts_with("fwin_"));
    assert!(t1.len() >= 48);
    assert_ne!(t1, t2);
    assert!(tokens_match(&t1, &t1));
    assert!(!tokens_match(&t1, &t2));
    assert!(validate_token_input(&t1).is_ok());
    assert!(validate_token_input("   ").is_err());
    assert!(validate_token_input("has space").is_err());
    assert!(validate_token_input("short").is_err());

    let masked = mask_token(&t1);
    assert!(!masked.contains(&t1));
    assert!(masked.contains('…'));
}

// =========================================================================
// 3. 动态启停真实 HTTP 服务（127.0.0.1:0，零 sleep）
// =========================================================================

#[test]
fn server_starts_serves_health_and_stops_cleanly_without_sleep() {
    let server = EphemeralTestServer::start(Some("secret-tok".to_string())).expect("start server");
    let port = server.port();

    // GET /health 免鉴权返回 200 + authRequired: true
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect health");
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    assert!(resp.starts_with("HTTP/1.1 200"), "resp={resp}");
    assert!(resp.contains("\"authRequired\":true"), "resp={resp}");

    // 未带令牌访问 /v1/host/info 返回 401
    let mut unauth = TcpStream::connect(("127.0.0.1", port)).expect("connect unauth");
    unauth
        .write_all(b"GET /v1/host/info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut unauth_resp = String::new();
    unauth.read_to_string(&mut unauth_resp).unwrap();
    assert!(unauth_resp.starts_with("HTTP/1.1 401"), "resp={unauth_resp}");

    // 停机后端口立即释放
    server.stop();
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

// =========================================================================
// 4. 应用注册信息修改严格校验、dry-run 预览与快捷命令 CRUD
// =========================================================================

#[test]
fn app_patch_validates_fields_rejects_unknown_and_previews_cleanly() {
    let current = json!({
        "id": "venera",
        "name": "Venera",
        "path": "D:\\apps\\venera\\venera.exe",
        "displayMode": "default",
        "hotkey": "Alt+V",
        "hotkeyLaunchBehavior": "launch",
        "autoStart": false
    });

    // 禁止改 id 或传入未知字段
    assert!(validate_app_patch(json!({ "id": "other" }).as_object().unwrap()).is_err());
    assert!(validate_app_patch(json!({ "unknownField": 1 }).as_object().unwrap()).is_err());
    assert!(validate_app_patch(json!({ "displayMode": "floating" }).as_object().unwrap()).is_err());
    assert!(validate_app_patch(json!({ "hotkeyLaunchBehavior": "always" }).as_object().unwrap()).is_err());
    assert!(validate_app_patch(json!({ "windowWidth": 50 }).as_object().unwrap()).is_err());
    assert!(validate_app_patch(json!({ "autoStart": "yes" }).as_object().unwrap()).is_err());

    let patch_val = json!({
        "name": "漫画阅读",
        "displayMode": "window",
        "hotkey": null,
        "autoStart": true,
        "windowWidth": 1200,
        "windowHeight": 800
    });
    let patch = validate_app_patch(patch_val.as_object().unwrap()).expect("valid patch");
    let preview = preview_app_patch(&current, &patch);
    assert_eq!(preview["name"], "漫画阅读");
    assert_eq!(preview["displayMode"], "window");
    assert!(preview.get("hotkey").is_none());
    assert_eq!(preview["autoStart"], true);
    assert_eq!(preview["windowWidth"], 1200);
    // 未修改字段保持原样
    assert_eq!(preview["path"], "D:\\apps\\venera\\venera.exe");
}

#[test]
fn shortcut_upsert_and_remove_maintain_uniqueness_and_validation() {
    let existing = vec![json!({ "id": "open", "title": "打开", "hotkey": "Alt+1" })];

    // 拒绝非法 id 或空标题
    let bad = ShortcutUpsertInput {
        id: "../bad".into(),
        title: "测试".into(),
        hotkey: None,
        icon: None,
    };
    assert!(apply_shortcut_upsert(&existing, &bad).is_err());

    // 新增
    let added = ShortcutUpsertInput {
        id: "search".into(),
        title: "搜索".into(),
        hotkey: Some("Alt+2".into()),
        icon: None,
    };
    let (list1, replaced1) = apply_shortcut_upsert(&existing, &added).expect("add shortcut");
    assert!(!replaced1);
    assert_eq!(list1.len(), 2);

    // 覆盖已有同 id
    let updated = ShortcutUpsertInput {
        id: "search".into(),
        title: "全文搜索".into(),
        hotkey: None,
        icon: None,
    };
    let (list2, replaced2) = apply_shortcut_upsert(&list1, &updated).expect("replace shortcut");
    assert!(replaced2);
    assert_eq!(list2.len(), 2);
    assert_eq!(list2[1]["title"], "全文搜索");

    // 删除存在项 & 拒绝删除不存在项
    let list3 = apply_shortcut_remove(&list2, "search").expect("remove shortcut");
    assert_eq!(list3.len(), 1);
    assert!(apply_shortcut_remove(&list3, "missing").is_err());
}

#[test]
fn cli_register_defaults_commands_to_empty_and_preserves_existing_commands() {
    let command: AppPackageCommand =
        serde_json::from_value(json!({ "id": "open", "title": "打开" })).expect("command");
    let info = InstalledAppInfo {
        id: "demo".into(),
        name: "Demo".into(),
        version: "1.0.0".into(),
        path: "D:\\Apps\\demo\\demo.exe".into(),
        icon: "D".into(),
        app_kind: "desktop-app".into(),
        commands: vec![command],
    };

    let fresh = build_cli_register_record(&info, None);
    assert_eq!(fresh["id"], "demo");
    assert_eq!(
        fresh["commands"].as_array().map(Vec::len),
        Some(0),
        "CLI 首次注册默认不应自动写入清单快捷命令"
    );

    let existing = json!({
        "id": "demo",
        "displayMode": "top",
        "hotkey": "Alt+D",
        "autoStart": true,
        "commands": [{ "id": "custom", "title": "用户自定义" }]
    });
    let replaced = build_cli_register_record(&info, Some(&existing));
    assert_eq!(replaced["displayMode"], "top");
    assert_eq!(replaced["hotkey"], "Alt+D");
    assert_eq!(replaced["autoStart"], true);
    assert_eq!(replaced["commands"].as_array().map(Vec::len), Some(1));
    assert_eq!(replaced["commands"][0]["id"], "custom");
}

// =========================================================================
// 5. 商店目录 v2 解析与 SemVer 升级比较
// =========================================================================

#[test]
fn store_catalog_v2_parses_and_validates_strictly() {
    let valid_sha = "a".repeat(64);
    let raw = json!({
        "catalogVersion": 2,
        "host": {
            "id": "fast-window",
            "name": "Fast Window",
            "version": "2.0.0",
            "platforms": {
                "windows": {
                    "downloadUrl": "https://example.com/fw.msi",
                    "sha256": valid_sha,
                    "installerType": "msi"
                }
            }
        },
        "apps": [
            {
                "type": "desktop-app",
                "id": "venera",
                "name": "Venera",
                "description": "Comic reader",
                "version": "1.5.0",
                "platforms": {
                    "windows": {
                        "downloadUrl": "https://example.com/venera.zip",
                        "sha256": valid_sha
                    }
                }
            }
        ]
    });

    let catalog = parse_store_catalog(&raw).expect("valid v2 catalog");
    assert_eq!(catalog.apps.len(), 1);
    assert_eq!(catalog.apps[0].id, "venera");

    let host_eval = evaluate_host_update("1.9.6", catalog.host.as_ref()).expect("eval");
    assert_eq!(host_eval.status, HostUpdateStatus::Available);

    let host_current = evaluate_host_update("2.0.0", catalog.host.as_ref()).expect("eval");
    assert_eq!(host_current.status, HostUpdateStatus::Current);

    // 拒绝非 v2、非 https、非法 sha256
    assert!(parse_store_catalog(&json!({ "catalogVersion": 1, "apps": [] })).is_err());
    let bad_http = json!({
        "catalogVersion": 2,
        "apps": [{
            "id": "a", "name": "A", "description": "d", "version": "1.0.0",
            "platforms": { "windows": { "downloadUrl": "http://insecure/a.zip", "sha256": valid_sha } }
        }]
    });
    assert!(parse_store_catalog(&bad_http).is_err());
}

// =========================================================================
// 6. 服务应用配置与宿主设置/窗口动作校验
// =========================================================================

#[test]
fn service_config_and_host_settings_and_window_validation() {
    assert!(validate_service_config_input(None, None).is_err());
    assert!(validate_service_config_input(Some(80), None).is_err());
    assert!(validate_service_config_input(Some(18888), Some("   ")).is_err());
    assert!(validate_service_config_input(Some(18888), Some("valid-key")).is_ok());

    assert_eq!(parse_focus_mode("autoHide").unwrap(), MainWindowFocusMode::AutoHide);
    assert_eq!(parse_focus_mode("normal").unwrap(), MainWindowFocusMode::Normal);
    assert_eq!(parse_focus_mode("alwaysOnTop").unwrap(), MainWindowFocusMode::AlwaysOnTop);
    assert!(parse_focus_mode("floating").is_err());

    assert_eq!(parse_window_action("show").unwrap(), HostWindowAction::Show);
    assert_eq!(parse_window_action("hide").unwrap(), HostWindowAction::Hide);
    assert_eq!(parse_window_action("toggle").unwrap(), HostWindowAction::Toggle);
    assert_eq!(parse_window_action("cycleFocusMode").unwrap(), HostWindowAction::CycleFocusMode);
    assert!(parse_window_action("minimize").is_err());

    assert!(validate_host_settings_patch(json!({}).as_object().unwrap()).is_err());
    assert!(validate_host_settings_patch(json!({ "unknown": true }).as_object().unwrap()).is_err());
    assert!(validate_host_settings_patch(json!({ "focusMode": "normal" }).as_object().unwrap()).is_ok());

    assert!(validate_toast_message("  ").is_err());
    assert!(validate_toast_message("更新完成").is_ok());
}

#[test]
fn host_env_vars_fully_mask_service_tokens_without_prefix_or_suffix() {
    let secret = "fw-host-service-0123456789abcdef0123456789abcdef";
    let formatted = format_host_env_vars(vec![
        (
            "FW_HOST_SERVICE_URL".to_string(),
            "http://127.0.0.1:54321".to_string(),
        ),
        ("FW_HOST_SERVICE_TOKEN".to_string(), secret.to_string()),
    ]);
    let vars = formatted["vars"].as_array().expect("vars array");
    assert_eq!(vars.len(), 2);
    assert_eq!(vars[0]["name"], "FW_HOST_SERVICE_URL");
    assert_eq!(vars[0]["value"], "http://127.0.0.1:54321");
    assert_eq!(vars[1]["name"], "FW_HOST_SERVICE_TOKEN");
    assert_eq!(vars[1]["value"], "…");
    let rendered = vars[1]["value"].as_str().unwrap();
    assert!(!rendered.contains("fw-host"));
    assert!(!rendered.contains("cdef"));
}

#[test]
fn retired_capability_routes_are_not_registered_on_control_server() {
    let server = EphemeralTestServer::start(None).expect("start server");
    let port = server.port();
    for route in [
        "/v1/capabilities/list",
        "/v1/capabilities/options",
        "/v1/capabilities/invoke",
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let req = format!(
            "POST {route} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        );
        stream.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 404"),
            "已退役路由 {route} 必须返回 404，实际: {resp}"
        );
    }
    server.stop();
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn semver_ordering_is_consistent(
        a0 in 0u64..100, a1 in 0u64..100, a2 in 0u64..100,
        b0 in 0u64..100, b1 in 0u64..100, b2 in 0u64..100,
    ) {
        let sa = format!("{a0}.{a1}.{a2}");
        let sb = format!("{b0}.{b1}.{b2}");
        let pa = parse_semver_strict(&sa).unwrap();
        let pb = parse_semver_strict(&sb).unwrap();
        prop_assert_eq!(compare_semver(pa, pb), (a0, a1, a2).cmp(&(b0, b1, b2)));
    }

    #[test]
    fn catalog_parser_never_panics_on_arbitrary_json(raw in ".*") {
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            let _ = parse_store_catalog(&value);
        }
    }

    #[test]
    fn host_env_token_masking_never_leaks_any_character(token in ".{1,128}") {
        let formatted = format_host_env_vars(vec![
            ("FW_HOST_SERVICE_TOKEN".to_string(), token),
        ]);
        prop_assert_eq!(formatted["vars"][0]["value"].as_str(), Some("…"));
    }
}
