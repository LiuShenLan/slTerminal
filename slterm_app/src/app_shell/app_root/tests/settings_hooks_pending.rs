//! Hooks 停用失败的卸载待完成事实与重试测试。

use super::settings_overlay::{focus_workspace, open_settings};
use super::*;

/// 停用失败：开关保持关，事实进入未完成操作并可重试清除。
#[gpui::test]
fn failed_disable_shows_hook_uninstall_pending_and_retry_clears(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FAIL: AtomicBool = AtomicBool::new(true);
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    fn inspect() -> Vec<crate::ai_hook::integrations::AgentIntegration> {
        use crate::ai_hook::integrations::{AgentIntegration, HookInspection};
        vec![AgentIntegration {
            agent: slterm_settings::AgentHook::Claude,
            executable: Some(std::path::PathBuf::from("claude")),
            inspection: HookInspection {
                available: true,
                installed: true,
                enabled: true,
                ..HookInspection::default()
            },
        }]
    }
    fn apply(_hook: slterm_settings::AgentHook, enabled: bool) -> Result<(), String> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        if !enabled && FAIL.load(Ordering::SeqCst) {
            Err("injected uninstall failure".to_owned())
        } else {
            Ok(())
        }
    }
    FAIL.store(true, Ordering::SeqCst);

    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_hooks_for_test(inspect, apply);
    });
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-agent-basic").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    let toggle = window.debug_bounds("settings-agent-claude-toggle").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| {
            root.agent_hook_uninstall_pending
                .contains(&slterm_settings::AgentHook::Claude)
        }) {
            break;
        }
        if std::time::Instant::now() >= deadline {
            let state = root.read_with(cx, |root, _| {
                (
                    CALLS.load(Ordering::SeqCst),
                    root.agent_hooks_error,
                    root.agent_hook_uninstall_pending.clone(),
                )
            });
            panic!("等待停用失败事实超时: {state:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings
                .values()
                .bool_on(slterm_settings::AgentHook::Claude.settings_key()),
            Some(false),
            "停用失败时开关必须保持关"
        );
    });

    // 未完成操作区展示卸载待完成事实与重试入口。
    let application = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(application.center(), Modifiers::default());
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-content").unwrap();
    window.simulate_event(gpui::ScrollWheelEvent {
        position: page.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-4000.0))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-unfinished").is_some());
    assert!(
        window.debug_bounds("settings-unfinished-hook-0").is_some(),
        "停用失败必须进入未完成操作区"
    );

    FAIL.store(false, Ordering::SeqCst);
    let retry = window
        .debug_bounds("settings-unfinished-hook-retry-0")
        .unwrap();
    window.simulate_click(retry.center(), Modifiers::default());
    window.run_until_parked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| root.agent_hook_uninstall_pending.is_empty()) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待卸载重试超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("settings-unfinished-hook-0").is_none(),
        "重试成功后事实必须消失"
    );
}
