//! 活动栏按钮菜单边界禁用态与键盘导航测试。

use super::sidebar::open_side_button_menu;
use super::*;

/// 活动栏按钮菜单：首位上移/置顶、末位下移/置底禁用并显示原因，其余动作可用。
#[gpui::test]
fn side_button_menu_boundary_moves_show_reasons_only_when_disabled(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);

    open_side_button_menu(&root, &mut window, cx, SideViewId::Nav);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views
                .state()
                .buttons(slterm_sidebar::SideSlot::Upper),
            [
                SideViewId::Nav,
                SideViewId::AgentHistory,
                SideViewId::Explorer,
                SideViewId::Commit,
                SideViewId::AgentFiles
            ],
            "初始槽内顺序必须保持默认"
        );
        assert_eq!(
            root.side_button_menu.as_ref().map(|menu| menu.view),
            Some(SideViewId::Nav),
            "Shift+F10 必须为聚焦按钮打开菜单"
        );
    });
    for selector in [
        "app-root-side-button-menu-move-up-reason",
        "app-root-side-button-menu-move-top-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "首位按钮上移/置顶必须禁用并显示原因: {selector}"
        );
    }
    for selector in [
        "app-root-side-button-menu-move-down",
        "app-root-side-button-menu-move-bottom",
        "app-root-side-button-menu-move-other-slot",
        "app-root-side-button-menu-remove",
        "app-root-side-button-menu-reset-order",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "菜单项必须渲染: {selector}"
        );
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views
                .state()
                .buttons(slterm_sidebar::SideSlot::Upper),
            [
                SideViewId::Nav,
                SideViewId::AgentHistory,
                SideViewId::Explorer,
                SideViewId::Commit,
                SideViewId::AgentFiles
            ],
            "禁用首项不得改变按钮顺序"
        );
    });

    open_side_button_menu(&root, &mut window, cx, SideViewId::Explorer);
    for selector in [
        "app-root-side-button-menu-move-up-reason",
        "app-root-side-button-menu-move-down-reason",
        "app-root-side-button-menu-move-top-reason",
        "app-root-side-button-menu-move-bottom-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "中间按钮四向移动均可用且不得渲染原因: {selector}"
        );
    }
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    open_side_button_menu(&root, &mut window, cx, SideViewId::AgentFiles);
    for selector in [
        "app-root-side-button-menu-move-down-reason",
        "app-root-side-button-menu-move-bottom-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "末位按钮下移/置底必须禁用并显示原因: {selector}"
        );
    }
    assert!(
        window
            .debug_bounds("app-root-side-button-menu-move-up-reason")
            .is_none(),
        "末位按钮上移保持可用且不显示原因"
    );
}

/// 键盘 Down 首次命中禁用项后，再次 Down 必须跳过禁用项到下一个可用动作。
#[gpui::test]
fn side_button_menu_keyboard_skips_disabled_boundary_item(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);

    open_side_button_menu(&root, &mut window, cx, SideViewId::Nav);
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-side-button-menu").is_none());
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views
                .state()
                .buttons(slterm_sidebar::SideSlot::Upper),
            [
                SideViewId::AgentHistory,
                SideViewId::Nav,
                SideViewId::Explorer,
                SideViewId::Commit,
                SideViewId::AgentFiles
            ],
            "跳过禁用首项后应执行 MoveDown"
        );
    });
}
