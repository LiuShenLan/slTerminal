//! 设置加载降级：首帧可行动提示、设置入口未读标记与打开设置动作。

use super::settings_pages::{focus_workspace, open_settings};
use super::*;

/// 降级警告必须进入首帧汇总，动作按钮打开设置并清除未读标记。
#[gpui::test]
fn settings_degradation_is_announced_with_action_and_unread_marker(cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    cx.update(|cx| {
        cx.set_global(crate::settings_state::SettingsLoadState {
            warning: Some(crate::settings_state::SettingsLoadWarning::Corrupted),
        });
    });
    let (root, mut window, _state) = open_root(cx);
    window.run_until_parked();
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    });
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("settings-entry-unread").is_some(),
        "加载降级必须点亮设置入口未读标记"
    );
    assert!(
        window.debug_bounds("in-app-notices").is_some(),
        "加载降级必须进入首帧汇总提示"
    );
    let action = window
        .debug_bounds("in-app-notice-action")
        .expect("首帧提示必须提供打开设置动作");

    window.simulate_click(action.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_some()),
        "动作按钮必须打开设置"
    );
    assert!(
        window.debug_bounds("settings-entry-unread").is_none(),
        "打开设置后未读标记必须清除"
    );
    assert!(
        window.debug_bounds("in-app-notice-action").is_none(),
        "动作执行后提示必须收起"
    );

    cx.update(|cx| {
        cx.set_global(crate::settings_state::SettingsLoadState { warning: None });
    });
    crate::notify::reset_in_app_notices_for_test();
}

/// 高版本设置必须给出可执行的重置入口，成功后警告与按钮一起消失。
#[gpui::test]
fn unsupported_settings_version_offers_executable_reset(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    root.update(cx, |root, _| {
        root.settings_load_warning =
            Some(crate::settings_state::SettingsLoadWarning::UnsupportedVersion(9));
    });
    open_settings(&mut window);
    draw_frame(&mut window);
    let reset = window
        .debug_bounds("settings-reset-file")
        .expect("高版本必须提供可执行的重置入口");

    window.simulate_click(reset.center(), Modifiers::default());
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);

    assert_eq!(
        root.read_with(cx, |root, _| root.settings_load_warning),
        None,
        "重置成功后必须清除高版本降级"
    );
    assert!(
        window.debug_bounds("settings-reset-file").is_none(),
        "重置入口必须随降级一起消失"
    );
}

/// 设置「应用」页保留启动修复诊断记录，且修复提示可确认。
#[gpui::test]
fn startup_report_panel_lists_repairs_and_notice_ack_stops_repeats(cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.startup_report = crate::app_shell::app_root::startup_notices::StartupRepairReport {
            workspace: 2,
            side_view_repaired: 1,
            side_view_damaged: 1,
            ..Default::default()
        };
    });
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        window
            .debug_bounds("settings-startup-report-workspace")
            .is_some(),
        "设置页必须保留工作区修复记录"
    );
    assert!(
        window
            .debug_bounds("settings-startup-report-side-view-damaged")
            .is_some(),
        "无法修复项必须可在设置页查看"
    );

    // 修复提示由确认动作登记报告指纹；同一报告不再重复提示。
    window.update(|_, cx| {
        crate::app_shell::app_root::events::notify_side_view_states_repaired(1, cx);
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("in-app-notice-action").is_some(),
        "修复提示必须提供可行动入口"
    );
    let dismiss = window.debug_bounds("in-app-notice-dismiss").unwrap();
    window.simulate_click(dismiss.center(), Modifiers::default());
    draw_frame(&mut window);
    let expected = crate::app_shell::app_root::startup_notices::StartupRepairReport {
        workspace: 2,
        side_view_repaired: 1,
        side_view_damaged: 1,
        ..Default::default()
    }
    .fingerprint();
    assert_eq!(
        root.read_with(cx, |root, _| root.startup_notices_ack.clone()),
        Some(expected),
        "关闭修复提示必须登记当前报告指纹"
    );
    crate::notify::reset_in_app_notices_for_test();
}
