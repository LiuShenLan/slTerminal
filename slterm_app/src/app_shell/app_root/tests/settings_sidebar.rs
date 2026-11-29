//! 固定设置按钮菜单与设置页活动栏面板的恢复入口测试。

use super::*;
use crate::settings_state::SettingsPageId;

/// 全部入口移除后，固定设置按钮右键菜单仍可恢复活动栏。
#[gpui::test]
fn settings_button_menu_restores_entries_when_activity_bar_is_empty(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let mut sidebar = slterm_sidebar::SidebarState::default();
    for view in SideViewId::ALL {
        sidebar.set_button_hidden(view, true);
    }
    store.save_sidebar_state(&sidebar).unwrap();
    drop(store);
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-side-button-nav").is_none());

    let button = window
        .debug_bounds("app-root-settings-button")
        .expect("固定设置按钮必须始终渲染");
    window.simulate_mouse_down(button.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(button.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("app-root-settings-menu").is_some(),
        "设置按钮右键必须提供恢复入口"
    );

    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views.state().visible_buttons(),
            SideViewId::ALL.to_vec(),
            "恢复只恢复入口，不打开视图"
        );
        assert!(root.side_views.state().hidden_buttons().is_empty());
        assert!(
            slterm_sidebar::SideSlot::ALL.into_iter().all(|slot| root
                .side_views
                .state()
                .open_view(slot)
                .is_none())
        );
    });
    assert!(window.debug_bounds("app-root-side-button-nav").is_some());
}

/// 应用页活动栏面板可恢复已移除入口；恢复只恢复入口。
#[gpui::test]
fn application_page_sidebar_panel_restores_removed_entries(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let mut sidebar = slterm_sidebar::SidebarState::default();
    sidebar.set_button_hidden(SideViewId::AgentHistory, true);
    store.save_sidebar_state(&sidebar).unwrap();
    drop(store);
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);

    let button = window
        .debug_bounds("app-root-settings-button")
        .expect("固定设置按钮必须渲染");
    window.simulate_click(button.center(), Modifiers::default());
    draw_frame(&mut window);
    let view = root.read_with(cx, |root, _| {
        root.settings_overlay
            .as_ref()
            .expect("设置浮层必须打开")
            .view
            .clone()
    });
    view.update(cx, |view, cx| {
        view.select_page_for_test(SettingsPageId::Application, cx)
    });
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-sidebar-organization")
            .is_some(),
        "应用页末尾必须提供活动栏按钮面板"
    );

    let page = window
        .debug_bounds("settings-page-content")
        .expect("设置页内容必须渲染");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: page.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-2000.0))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    draw_frame(&mut window);
    let restore = window
        .debug_bounds("settings-sidebar-command.restore-hidden-side-buttons")
        .expect("已移除入口存在时恢复按钮必须可用");
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views
                .state()
                .open_view(slterm_sidebar::SideSlot::Upper),
            Some(SideViewId::Nav),
            "打开设置浮层与恢复按钮渲染不得关闭导航视图"
        );
    });
    window.simulate_click(restore.center(), Modifiers::default());
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        let state = root.side_views.state();
        assert!(state.button_is_visible(SideViewId::AgentHistory));
        assert!(state.hidden_buttons().is_empty());
        assert_eq!(
            state.open_view(slterm_sidebar::SideSlot::Upper),
            Some(SideViewId::Nav),
            "恢复入口不得打开被移除视图: {state:?}"
        );
    });
}
