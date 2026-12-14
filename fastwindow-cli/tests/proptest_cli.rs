//! FastWindow CLI (`fwin`) 属性测试（TDD 前置编写）：
//! 锁定参数解析永不 panic、全局选项任意位置有效、端口范围、TOML 往返（含 token）、
//! IPv4/IPv6 URL 构造与退出码不变量。
//!
//! 所有 `proptest!` 都显式关闭 `failure_persistence`：
//! 失败反例只存在于本次验证会话，绝不在源码树生成 `proptest-regressions/`。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use fastwindow_cli::cli::{self, Command};
use fastwindow_cli::config::{ConfigFile, Endpoint, EndpointOverride, DEFAULT_PORT, MIN_PORT};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn arbitrary_arguments_never_panic(args in prop::collection::vec(".*", 0..10)) {
        let _ = cli::parse(&args);
    }

    #[test]
    fn valid_port_flag_overrides_endpoint(port in MIN_PORT..=u16::MAX) {
        let args = vec!["ping".to_string(), "--port".to_string(), port.to_string()];
        let invocation = cli::parse(&args).map_err(|e| TestCaseError::fail(e.message))?;
        prop_assert_eq!(invocation.global.endpoint.port, Some(port));
        let endpoint = invocation
            .global
            .endpoint
            .resolve(&ConfigFile::default())
            .map_err(TestCaseError::fail)?;
        prop_assert_eq!(endpoint.port(), port);
    }

    #[test]
    fn global_json_flag_works_before_or_after_command(before in any::<bool>()) {
        let args = if before {
            vec!["--json".to_string(), "ping".to_string()]
        } else {
            vec!["ping".to_string(), "--json".to_string()]
        };
        let invocation = cli::parse(&args).map_err(|e| TestCaseError::fail(e.message))?;
        prop_assert!(invocation.global.json);
        prop_assert_eq!(invocation.command, Command::Health);
    }

    #[test]
    fn privileged_ports_are_rejected(port in 0u16..MIN_PORT) {
        let args = vec!["ping".to_string(), "--port".to_string(), port.to_string()];
        prop_assert!(cli::parse(&args).is_err());
        let host = "127.0.0.1".parse().expect("valid loopback");
        prop_assert!(Endpoint::new(host, port).is_err());
    }

    #[test]
    fn arbitrary_port_text_is_accepted_iff_within_range(raw in ".*") {
        let expected = raw
            .trim()
            .parse::<u16>()
            .map(|port| port >= MIN_PORT)
            .unwrap_or(false);
        let args = vec!["ping".to_string(), "--port".to_string(), raw];
        prop_assert_eq!(cli::parse(&args).is_ok(), expected);
    }

    #[test]
    fn ipv4_urls_are_plain_and_ipv6_urls_are_bracketed(
        address in any::<u32>(),
        port in MIN_PORT..=u16::MAX,
    ) {
        let endpoint = Endpoint::new(IpAddr::V4(Ipv4Addr::from(address)), port)
            .map_err(TestCaseError::fail)?;
        prop_assert_eq!(
            endpoint.base_url(),
            format!("http://{}:{}", Ipv4Addr::from(address), port)
        );
    }

    #[test]
    fn ipv6_urls_are_always_bracketed(
        address in any::<u128>(),
        port in MIN_PORT..=u16::MAX,
    ) {
        let endpoint = Endpoint::new(IpAddr::V6(Ipv6Addr::from(address)), port)
            .map_err(TestCaseError::fail)?;
        let base = endpoint.base_url();
        prop_assert_eq!(
            base.as_str(),
            format!("http://[{}]:{}", Ipv6Addr::from(address), port)
        );
    }

    #[test]
    fn config_toml_round_trips_host_port_and_token(
        host in prop::option::of("[A-Za-z0-9.:_-]{0,32}"),
        port in any::<Option<u16>>(),
        token in prop::option::of("[A-Za-z0-9._-]{0,48}"),
    ) {
        let original = ConfigFile { host, port, token };
        let text = original.to_toml().map_err(TestCaseError::fail)?;
        let parsed = ConfigFile::parse(&text).map_err(TestCaseError::fail)?;
        prop_assert_eq!(parsed, original);
    }

    #[test]
    fn endpoint_resolution_follows_cli_over_file_over_default(
        file_host in any::<Option<String>>(),
        file_port in any::<Option<u16>>(),
        cli_host in any::<Option<String>>(),
        cli_port in any::<Option<u16>>(),
    ) {
        let file = ConfigFile { host: file_host.clone(), port: file_port, token: None };
        let overrides = EndpointOverride {
            host: cli_host.clone(),
            port: cli_port,
            token: None,
            timeout_ms: None,
        };

        let host_source = cli_host.or(file_host);
        let configured_host = host_source
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let host_usable = configured_host
            .map(|raw| raw.parse::<IpAddr>().is_ok())
            .unwrap_or(true);
        let port = cli_port.or(file_port).unwrap_or(DEFAULT_PORT);
        let expected_ok = host_usable && port >= MIN_PORT;

        let resolved = overrides.resolve(&file);
        prop_assert_eq!(resolved.is_ok(), expected_ok);
        if let Ok(endpoint) = resolved {
            prop_assert_eq!(endpoint.port(), port);
        }
    }

    #[test]
    fn legacy_top_level_action_aliases_still_parse(
        word in prop_oneof![
            Just("stop"),
            Just("kill"),
            Just("start"),
            Just("restart"),
            Just("status"),
            Just("folder"),
            Just("info"),
        ],
        target in r"[^-\s][^\s]{0,31}",
    ) {
        let args = vec![word.to_string(), target.clone()];
        let invocation = cli::parse(&args).map_err(|e| TestCaseError::fail(e.message))?;
        match invocation.command {
            Command::Action { action, target: parsed_target, label } => {
                prop_assert!(!action.is_empty());
                prop_assert_eq!(label, word);
                prop_assert_eq!(parsed_target, target);
            }
            other => prop_assert!(false, "unexpected command: {:?}", other),
        }
    }

    #[test]
    fn retired_cap_and_capability_commands_are_always_rejected(
        head in prop_oneof![Just("cap"), Just("capability")],
        tail in prop::collection::vec("[^-][^\\s]{0,16}", 0..5),
    ) {
        let mut args = vec![head.to_string()];
        args.extend(tail);
        let err = cli::parse(&args).expect_err("retired cap/capability command must be rejected");
        prop_assert_eq!(err.exit_code, fastwindow_cli::exit_code::USAGE_ERROR);
    }
}
