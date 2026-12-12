use super::{
    HostActionError, HostActionErrorCode, HostActionTarget, HostAppAction,
};

pub(crate) struct ParsedCommand {
    pub(crate) action: HostAppAction,
    pub(crate) target: HostActionTarget,
}

const ACTION_LIST: &str =
    "stop / kill / start / restart / status / list / folder / info / capability / env / register";

/// 解析一行短命令。
///
/// 语法只有一个形状：`<动作> [目标]`。目标在绝大多数动作下必填；
/// 只有查询类动作与宿主级动作允许省略，省略即看全部或看宿主自己。
/// 调度类操作宁可多问一次，也不替用户扩大影响面。
pub(crate) fn parse_command(input: &str) -> Result<ParsedCommand, HostActionError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(HostActionError::new(
            HostActionErrorCode::EmptyCommand,
            "请输入命令，例如 stop venera",
        ));
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or_default().to_lowercase();
    let rest = parts.next().unwrap_or_default().trim();

    let action = match head.as_str() {
        "stop" => HostAppAction::Stop,
        "kill" | "force-stop" | "force_stop" => HostAppAction::ForceStop,
        "start" => HostAppAction::Start,
        "restart" => HostAppAction::Restart,
        "status" => HostAppAction::Status,
        "list" => HostAppAction::List,
        "folder" => HostAppAction::Folder,
        "info" => HostAppAction::Info,
        "capability" => HostAppAction::Capability,
        "env" => HostAppAction::Env,
        "register" => HostAppAction::Register,
        _ => {
            return Err(HostActionError::new(
                HostActionErrorCode::UnknownAction,
                format!("不认识的动作「{head}」，可用：{ACTION_LIST}"),
            ))
        }
    };

    if action == HostAppAction::List && !rest.is_empty() {
        return Err(HostActionError::new(
            HostActionErrorCode::InvalidCommand,
            "list 不需要目标，直接输入 list 即可",
        ));
    }

    // env 的目标会被 dispatcher 忽略，因此写不写都合法。
    let target_optional = matches!(
        action,
        HostAppAction::Status | HostAppAction::List | HostAppAction::Env
    );

    if rest.is_empty() {
        if target_optional {
            return Ok(ParsedCommand {
                action,
                target: HostActionTarget::All,
            });
        }
        return Err(HostActionError::new(
            HostActionErrorCode::MissingTarget,
            format!("缺少目标，例如 {} venera", action.label()),
        ));
    }

    // register 的目标是应用可执行文件路径：原样保留，
    // 既不能按 `--all` 保留字解析，也不该被后续任何名字匹配规则改写。
    if action == HostAppAction::Register {
        return Ok(ParsedCommand {
            action,
            target: HostActionTarget::App(rest.to_string()),
        });
    }

    Ok(ParsedCommand {
        action,
        target: HostActionTarget::from_raw(rest),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_graceful_stop() {
        let parsed = parse_command("stop venera").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Stop);
        assert_eq!(
            parsed.target,
            HostActionTarget::App("venera".to_string())
        );
    }

    #[test]
    fn parses_force_stop_aliases() {
        for text in ["kill venera", "force-stop venera", "force_stop venera"] {
            let parsed = parse_command(text).expect("command should parse");
            assert_eq!(parsed.action, HostAppAction::ForceStop);
            assert_eq!(
                parsed.target,
                HostActionTarget::App("venera".to_string())
            );
        }
    }

    #[test]
    fn parses_new_actions() {
        for (text, expected) in [
            ("start venera", HostAppAction::Start),
            ("restart venera", HostAppAction::Restart),
            ("status venera", HostAppAction::Status),
            ("folder venera", HostAppAction::Folder),
            ("info venera", HostAppAction::Info),
        ] {
            let parsed = parse_command(text).expect("command should parse");
            assert_eq!(parsed.action, expected);
            assert_eq!(
                parsed.target,
                HostActionTarget::App("venera".to_string())
            );
        }
    }

    #[test]
    fn parses_capability_with_target() {
        let parsed = parse_command("capability venera").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Capability);
        assert_eq!(
            parsed.target,
            HostActionTarget::App("venera".to_string())
        );
    }

    #[test]
    fn capability_all_target_is_left_to_dispatcher() {
        // 解析层不替 dispatcher 做判断：--all 照样解成 All，由 dispatcher 统一拒绝，
        // 这样窗口与 HTTP 两条入口拿到的是同一句错误文案。
        let parsed = parse_command("capability --all").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Capability);
        assert_eq!(parsed.target, HostActionTarget::All);
    }

    #[test]
    fn env_needs_no_target() {
        let parsed = parse_command("env").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Env);
        assert_eq!(parsed.target, HostActionTarget::All);
    }

    #[test]
    fn parses_register_with_exe_path() {
        let parsed = parse_command(r"register D:\apps\venera\venera.exe")
            .expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Register);
        assert_eq!(
            parsed.target,
            HostActionTarget::App(r"D:\apps\venera\venera.exe".to_string())
        );
    }

    #[test]
    fn register_keeps_path_with_spaces_intact() {
        // 目标是文件路径：空格属于路径本身，不能被切掉。
        let parsed = parse_command(r"register C:\Program Files\Venera\venera.exe")
            .expect("command should parse");
        assert_eq!(
            parsed.target,
            HostActionTarget::App(r"C:\Program Files\Venera\venera.exe".to_string())
        );
    }

    #[test]
    fn register_does_not_treat_all_as_reserved() {
        // `--all` 对其它动作是保留字，但对 register 只是普通路径文本。
        let parsed = parse_command("register --all").expect("command should parse");
        assert_eq!(
            parsed.target,
            HostActionTarget::App("--all".to_string())
        );
    }

    #[test]
    fn register_needs_a_target() {
        let error = match parse_command("register") {
            Ok(_) => panic!("register without target must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, HostActionErrorCode::MissingTarget);
    }

    #[test]
    fn env_tolerates_a_target() {
        // 目标对 env 没有语义，dispatcher 会忽略它；解析层因此不制造额外错误。
        let parsed = parse_command("env venera").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Env);
        assert_eq!(
            parsed.target,
            HostActionTarget::App("venera".to_string())
        );
    }

    #[test]
    fn parses_all_target() {
        let parsed = parse_command("stop --all").expect("command should parse");
        assert_eq!(parsed.target, HostActionTarget::All);
    }

    #[test]
    fn list_needs_no_target() {
        let parsed = parse_command("list").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::List);
        assert_eq!(parsed.target, HostActionTarget::All);
    }

    #[test]
    fn list_rejects_target() {
        let error = match parse_command("list venera") {
            Ok(_) => panic!("list with target must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, HostActionErrorCode::InvalidCommand);
    }

    #[test]
    fn status_defaults_to_all() {
        let parsed = parse_command("status").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Status);
        assert_eq!(parsed.target, HostActionTarget::All);
    }

    #[test]
    fn trims_surrounding_whitespace() {
        let parsed = parse_command("  STOP   venera  ").expect("command should parse");
        assert_eq!(parsed.action, HostAppAction::Stop);
        assert_eq!(
            parsed.target,
            HostActionTarget::App("venera".to_string())
        );
    }

    #[test]
    fn rejects_empty_command() {
        let error = match parse_command("   ") {
            Ok(_) => panic!("blank command must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, HostActionErrorCode::EmptyCommand);
    }

    #[test]
    fn rejects_unknown_action() {
        let error = match parse_command("launch venera") {
            Ok(_) => panic!("unknown action must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, HostActionErrorCode::UnknownAction);
    }

    #[test]
    fn rejects_missing_target() {
        let error = match parse_command("stop") {
            Ok(_) => panic!("missing target must fail"),
            Err(error) => error,
        };
        assert_eq!(error.code, HostActionErrorCode::MissingTarget);
    }
}

#[cfg(test)]
mod property_tests {
    use super::{parse_command, HostActionErrorCode, HostActionTarget, HostAppAction};
    use proptest::prelude::*;

    const KNOWN_WORDS: [&str; 13] = [
        "stop", "kill", "force-stop", "force_stop", "start", "restart", "status", "list",
        "folder", "info", "capability", "env", "register",
    ];

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn arbitrary_command_text_never_panics(input in ".*") {
            let _ = parse_command(&input);
        }

        #[test]
        fn register_preserves_the_executable_path_verbatim(target in ".*") {
            prop_assume!(!target.trim().is_empty());
            let parsed = parse_command(&format!("register {target}")).map_err(|error| TestCaseError::fail(error.message))?;
            prop_assert_eq!(parsed.action, HostAppAction::Register);
            prop_assert_eq!(parsed.target, HostActionTarget::App(target.trim().to_string()));
        }

        #[test]
        fn unknown_action_words_are_rejected(word in "[A-Za-z][A-Za-z0-9_-]{0,16}") {
            prop_assume!(!KNOWN_WORDS.contains(&word.to_lowercase().as_str()));
            let parsed = parse_command(&format!("{word} target"));
            prop_assert!(matches!(
                parsed,
                Err(ref error) if error.code == HostActionErrorCode::UnknownAction
            ));
        }

        #[test]
        fn actions_without_a_target_are_rejected(action in prop_oneof![
            Just("stop"),
            Just("kill"),
            Just("force-stop"),
            Just("force_stop"),
            Just("start"),
            Just("restart"),
            Just("folder"),
            Just("info"),
            Just("capability"),
            Just("register"),
        ]) {
            let parsed = parse_command(action);
            prop_assert!(matches!(
                parsed,
                Err(ref error) if error.code == HostActionErrorCode::MissingTarget
            ));
        }

        #[test]
        fn targetless_queries_default_to_all(action in prop_oneof![
            Just("status"),
            Just("list"),
            Just("env"),
        ]) {
            let parsed = parse_command(action).map_err(|error| TestCaseError::fail(error.message))?;
            prop_assert_eq!(parsed.target, HostActionTarget::All);
        }

        #[test]
        fn list_rejects_any_target(target in r"[^\s]+") {
            let parsed = parse_command(&format!("list {target}"));
            prop_assert!(matches!(
                parsed,
                Err(ref error) if error.code == HostActionErrorCode::InvalidCommand
            ));
        }

        #[test]
        fn all_is_the_only_reserved_target(text in ".*") {
            let parsed = HostActionTarget::from_raw(&text);
            let trimmed = text.trim();
            if trimmed == "--all" {
                prop_assert_eq!(parsed, HostActionTarget::All);
            } else {
                prop_assert_eq!(parsed, HostActionTarget::App(trimmed.to_string()));
            }
        }
    }

    #[test]
    fn action_words_are_case_insensitive_and_trimmed() {
        let parsed = parse_command("  STOP   demo  ").expect("parse");
        assert_eq!(parsed.action, HostAppAction::Stop);
        assert_eq!(parsed.target, HostActionTarget::App("demo".to_string()));
    }
}
