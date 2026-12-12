#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiMode {
    MainVisible,
    BrowserVisible,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeEvent {
    WakeKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeAction {
    ShowMain,
    FocusMain,
    HideMain,
    ShowBrowser,
    HideBrowser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub mode: UiMode,
    pub browser_active: bool,
    pub browser_exists: bool,
    pub browser_visible: bool,
    pub browser_focused: bool,
    pub main_visible: bool,
    pub main_focused: bool,
}

pub fn decide(snapshot: Snapshot, event: WakeEvent) -> (UiMode, WakeAction) {
    match event {
        WakeEvent::WakeKey => decide_wake_key(snapshot),
    }
}

fn decide_wake_key(snapshot: Snapshot) -> (UiMode, WakeAction) {
    let browser_should_own_wake = snapshot.browser_active && snapshot.browser_exists
        || (snapshot.browser_exists
            && (snapshot.browser_visible
                || snapshot.browser_focused
                || snapshot.mode == UiMode::BrowserVisible));

    if browser_should_own_wake {
        if snapshot.browser_visible {
            return (UiMode::Hidden, WakeAction::HideBrowser);
        }
        return (UiMode::BrowserVisible, WakeAction::ShowBrowser);
    }

    if snapshot.main_visible && snapshot.main_focused {
        return (UiMode::Hidden, WakeAction::HideMain);
    }
    if snapshot.main_visible {
        return (UiMode::MainVisible, WakeAction::FocusMain);
    }
    (UiMode::MainVisible, WakeAction::ShowMain)
}

#[cfg(test)]
mod tests {
    use super::{decide, Snapshot, UiMode, WakeAction, WakeEvent};

    fn s() -> Snapshot {
        Snapshot {
            mode: UiMode::Hidden,
            browser_active: false,
            browser_exists: false,
            browser_visible: false,
            browser_focused: false,
            main_visible: false,
            main_focused: false,
        }
    }

    #[test]
    fn browser_visible_hides_browser() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_active = true;
        snap.browser_visible = true;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::Hidden);
        assert_eq!(action, WakeAction::HideBrowser);
    }

    #[test]
    fn browser_exists_and_active_shows_browser_when_hidden() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_active = true;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::BrowserVisible);
        assert_eq!(action, WakeAction::ShowBrowser);
    }

    #[test]
    fn browser_focused_shows_browser_even_if_not_visible() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_focused = true;
        snap.browser_visible = false;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::BrowserVisible);
        assert_eq!(action, WakeAction::ShowBrowser);
    }

    #[test]
    fn browser_mode_drift_shows_browser_when_not_visible() {
        let mut snap = s();
        snap.mode = UiMode::BrowserVisible;
        snap.browser_exists = true;
        snap.browser_visible = false;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::BrowserVisible);
        assert_eq!(action, WakeAction::ShowBrowser);
    }

    #[test]
    fn browser_exists_but_not_active_and_not_in_browser_mode_toggles_main() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_active = false;
        snap.mode = UiMode::Hidden;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::MainVisible);
        assert_eq!(action, WakeAction::ShowMain);
    }

    #[test]
    fn main_visible_and_focused_hides_main() {
        let mut snap = s();
        snap.main_visible = true;
        snap.main_focused = true;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::Hidden);
        assert_eq!(action, WakeAction::HideMain);
    }

    #[test]
    fn main_visible_but_not_focused_focuses_main() {
        let mut snap = s();
        snap.main_visible = true;
        snap.main_focused = false;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::MainVisible);
        assert_eq!(action, WakeAction::FocusMain);
    }

    #[test]
    fn main_hidden_shows_main() {
        let snap = s();

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::MainVisible);
        assert_eq!(action, WakeAction::ShowMain);
    }

    #[test]
    fn browser_visible_wins_over_main_visible() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_visible = true;
        snap.main_visible = true;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::Hidden);
        assert_eq!(action, WakeAction::HideBrowser);
    }

    #[test]
    fn browser_active_wins_over_main_visible_even_if_browser_not_visible() {
        let mut snap = s();
        snap.browser_exists = true;
        snap.browser_active = true;
        snap.main_visible = true;
        snap.browser_visible = false;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::BrowserVisible);
        assert_eq!(action, WakeAction::ShowBrowser);
    }

    #[test]
    fn browser_mode_drift_hides_browser_when_visible() {
        let mut snap = s();
        snap.mode = UiMode::BrowserVisible;
        snap.browser_exists = true;
        snap.browser_visible = true;

        let (mode, action) = decide(snap, WakeEvent::WakeKey);
        assert_eq!(mode, UiMode::Hidden);
        assert_eq!(action, WakeAction::HideBrowser);
    }
}

#[cfg(test)]
mod property_tests {
    use super::{decide, Snapshot, UiMode, WakeAction, WakeEvent};
    use proptest::prelude::*;

    fn snapshot_strategy() -> impl Strategy<Value = Snapshot> {
        (
            prop_oneof![
                Just(UiMode::MainVisible),
                Just(UiMode::BrowserVisible),
                Just(UiMode::Hidden),
            ],
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(
                    mode,
                    browser_active,
                    browser_exists,
                    browser_visible,
                    browser_focused,
                    main_visible,
                    main_focused,
                )| Snapshot {
                    mode,
                    browser_active,
                    browser_exists,
                    browser_visible,
                    browser_focused,
                    main_visible,
                    main_focused,
                },
            )
    }

    fn browser_owns_wake(snapshot: &Snapshot) -> bool {
        snapshot.browser_exists
            && (snapshot.browser_active
                || snapshot.browser_visible
                || snapshot.browser_focused
                || snapshot.mode == UiMode::BrowserVisible)
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            // 绝不在源码树生成 proptest-regressions/：失败案例只在本条验证会话里复现。
            failure_persistence: None,
            cases: 256,
            ..ProptestConfig::default()
        })]

        #[test]
        fn every_action_maps_to_a_consistent_mode(snapshot in snapshot_strategy()) {
            let (mode, action) = decide(snapshot, WakeEvent::WakeKey);
            match action {
                WakeAction::ShowMain | WakeAction::FocusMain => prop_assert_eq!(mode, UiMode::MainVisible),
                WakeAction::ShowBrowser => prop_assert_eq!(mode, UiMode::BrowserVisible),
                WakeAction::HideMain | WakeAction::HideBrowser => prop_assert_eq!(mode, UiMode::Hidden),
            }
        }

        #[test]
        fn browser_voice_owns_wake_and_toggles_visibility(snapshot in snapshot_strategy()) {
            let (_, action) = decide(snapshot, WakeEvent::WakeKey);
            if browser_owns_wake(&snapshot) {
                prop_assert!(matches!(action, WakeAction::ShowBrowser | WakeAction::HideBrowser));
                // 先找回、再收起：可见时收起，不可见时拉回。
                prop_assert_eq!(matches!(action, WakeAction::HideBrowser), snapshot.browser_visible);
            } else {
                prop_assert!(matches!(
                    action,
                    WakeAction::ShowMain | WakeAction::FocusMain | WakeAction::HideMain
                ));
            }
        }

        #[test]
        fn main_voice_focuses_before_hiding(
            snapshot in snapshot_strategy().prop_filter(
                "剥离浏览器优先态，单独校验主窗口语义",
                |snapshot| !browser_owns_wake(snapshot),
            ),
        ) {
            let (_, action) = decide(snapshot, WakeEvent::WakeKey);
            if snapshot.main_visible && snapshot.main_focused {
                prop_assert_eq!(action, WakeAction::HideMain);
            } else if snapshot.main_visible {
                prop_assert_eq!(action, WakeAction::FocusMain);
            } else {
                prop_assert_eq!(action, WakeAction::ShowMain);
            }
        }

        #[test]
        fn browser_priority_is_independent_of_main_window_state(
            snapshot in snapshot_strategy(),
            main_visible in any::<bool>(),
            main_focused in any::<bool>(),
        ) {
            if !browser_owns_wake(&snapshot) {
                return Ok(());
            }
            let with_main = Snapshot { main_visible, main_focused, ..snapshot };
            let (_, action) = decide(with_main, WakeEvent::WakeKey);
            prop_assert!(matches!(action, WakeAction::ShowBrowser | WakeAction::HideBrowser));
        }
    }
}
