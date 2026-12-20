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
    fn apply(
        _hook: slterm_settings::AgentHook,
        enabled: bool,
    ) -> Result<(), crate::ai_hook::integrations::HookApplyFailure> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        if !enabled && FAIL.load(Ordering::SeqCst) {
            Err(crate::ai_hook::integrations::HookApplyFailure::Other)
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

/// 启用失败：设置值保留，行内显示封闭类别与重试；重试成功后清除。
#[gpui::test]
fn failed_install_shows_closed_category_and_retry_clears(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static FAIL: AtomicBool = AtomicBool::new(true);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn inspect() -> Vec<crate::ai_hook::integrations::AgentIntegration> {
        use crate::ai_hook::integrations::{AgentIntegration, HookInspection};
        vec![AgentIntegration {
            agent: slterm_settings::AgentHook::Claude,
            executable: Some(std::path::PathBuf::from("claude")),
            inspection: HookInspection {
                available: true,
                ..HookInspection::default()
            },
        }]
    }
    fn apply(
        _hook: slterm_settings::AgentHook,
        enabled: bool,
    ) -> Result<(), crate::ai_hook::integrations::HookApplyFailure> {
        CALLS.fetch_add(1, Ordering::SeqCst);
        if enabled && FAIL.load(Ordering::SeqCst) {
            Err(crate::ai_hook::integrations::HookApplyFailure::LockBusy)
        } else {
            Ok(())
        }
    }
    FAIL.store(true, Ordering::SeqCst);
    CALLS.store(0, Ordering::SeqCst);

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

    // 默认设置值为启用：先关闭（成功），再启用（注入失败）。
    let toggle = window.debug_bounds("settings-agent-claude-toggle").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    let toggle = window.debug_bounds("settings-agent-claude-toggle").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        let state = (
            CALLS.load(Ordering::SeqCst),
            root.settings
                .values()
                .bool_on(slterm_settings::AgentHook::Claude.settings_key()),
            root.agent_hook_apply_failures.clone(),
            root.agent_hook_applying.clone(),
        );
        assert_eq!(
            root.agent_hook_apply_failures
                .get(&slterm_settings::AgentHook::Claude),
            Some(&crate::ai_hook::integrations::HookApplyFailure::LockBusy),
            "失败必须保留封闭类别: {state:?}"
        );
        assert_eq!(
            root.settings
                .values()
                .bool_on(slterm_settings::AgentHook::Claude.settings_key()),
            Some(true),
            "安装失败时设置值必须保持用户意图"
        );
    });
    assert!(
        window
            .debug_bounds("settings-agent-hook-failure-claude")
            .is_some(),
        "失败行必须显示类别与 CLI"
    );
    assert!(
        window
            .debug_bounds("settings-agent-hook-retry-claude")
            .is_some(),
        "失败行必须提供重试入口"
    );

    // 中间态：设置已保存但磁盘尚未落定时开关禁用并说明。
    root.update(cx, |root, cx| {
        root.agent_hook_applying
            .insert(slterm_settings::AgentHook::Claude);
        cx.notify();
    });
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-agent-hook-applying-claude")
            .is_some(),
        "在途必须显示「设置已保存，正在应用」"
    );
    root.update(cx, |root, cx| {
        root.agent_hook_applying
            .remove(&slterm_settings::AgentHook::Claude);
        cx.notify();
    });
    draw_frame(&mut window);

    FAIL.store(false, Ordering::SeqCst);
    let retry = window
        .debug_bounds("settings-agent-hook-retry-claude")
        .unwrap();
    window.simulate_click(retry.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(
            !root
                .agent_hook_apply_failures
                .contains_key(&slterm_settings::AgentHook::Claude),
            "重试成功后失败类别必须清除"
        );
        assert_eq!(
            root.settings
                .values()
                .bool_on(slterm_settings::AgentHook::Claude.settings_key()),
            Some(true)
        );
    });
    assert!(CALLS.load(Ordering::SeqCst) >= 2, "重试必须重走同一安装链");
}

/// 停用失败后重新启用并经审查门确认成功：停用待完成事实必须清除。
#[gpui::test]
fn reenabled_hook_through_confirmation_clears_uninstall_pending(cx: &mut TestAppContext) {
    use crate::ai_hook::HookCommitState;
    use crate::ai_hook::integrations::{ApplyOutcome, HookApplyFailure};
    fn outcome(
        _hook: slterm_settings::AgentHook,
        enabled: bool,
    ) -> Result<ApplyOutcome, HookApplyFailure> {
        if enabled {
            Ok(ApplyOutcome::NeedsConfirmation(vec![
                "echo confirmed".to_owned(),
            ]))
        } else {
            Err(HookApplyFailure::Other)
        }
    }
    fn confirm(_hook: slterm_settings::AgentHook) -> Result<HookCommitState, HookApplyFailure> {
        Ok(HookCommitState::Committed)
    }

    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_hook_confirmation_for_test(outcome, confirm);
    });
    let hook = slterm_settings::AgentHook::Claude;
    root.update(cx, |root, cx| {
        root.set_agent_hook_enabled(hook, false, cx);
    });
    root.read_with(cx, |root, _| {
        assert!(
            root.agent_hook_uninstall_pending.contains(&hook),
            "停用失败必须登记待完成事实"
        );
    });
    root.update(cx, |root, cx| {
        root.set_agent_hook_enabled(hook, true, cx);
    });
    root.update(cx, |root, cx| {
        root.confirm_agent_hook_apply(hook, cx);
    });
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(
            !root.agent_hook_uninstall_pending.contains(&hook),
            "确认重新启用成功后不得保留停用待完成事实"
        );
        assert_eq!(
            root.settings.values().bool_on(hook.settings_key()),
            Some(true)
        );
    });
}

/// 在册 AgentHookApply 任务与 applying 态同飞：重复启停意图不得覆盖在途任务。
#[gpui::test]
fn agent_hook_apply_conflict_keeps_applying_state_and_setting_intent(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};

    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_hooks_for_test(Vec::new, |_, _| {
            Err(crate::ai_hook::integrations::HookApplyFailure::Other)
        });
    });
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-agent-basic").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    let hook = slterm_settings::AgentHook::Claude;
    root.update(cx, |root, cx| {
        root.tasks
            .register(
                TaskId::AgentHookApply(hook),
                CancellationToken::new(),
                cx.spawn(async move |_, _| {}),
            )
            .unwrap();
    });
    let before = root.read_with(cx, |root, _| {
        root.settings.values().bool_on(hook.settings_key())
    });
    let toggle = window.debug_bounds("settings-agent-claude-toggle").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(root.agent_hook_applying.contains(&hook));
        assert_eq!(
            root.settings.values().bool_on(hook.settings_key()),
            before,
            "冲突拒绝不得改写设置意图"
        );
        assert!(
            !root.agent_hook_apply_failures.contains_key(&hook),
            "冲突不得登记伪失败类别"
        );
        assert!(root.tasks.is_registered(TaskId::AgentHookApply(hook)));
    });
    assert!(
        window
            .debug_bounds("settings-agent-hook-applying-claude")
            .is_some(),
        "冲突必须保留忙碌可执行提示"
    );
    root.update(cx, |root, cx| {
        root.tasks.complete(TaskId::AgentHookApply(hook));
        root.agent_hook_applying.remove(&hook);
        cx.notify();
    });
    draw_frame(&mut window);
}
