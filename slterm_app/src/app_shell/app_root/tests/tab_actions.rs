//! 页签动作：退出重连入口、右键菜单与终端重命名。

use super::*;
use gpui::{Modifiers, MouseButton};
use slterm_workspace::RunIntent;

fn terminal_view(project: &str, terminal: &str) -> ViewKey {
    ViewKey::Terminal {
        project_id: project_id(project),
        terminal_id: terminal_id(terminal),
    }
}

fn terminal_entity(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    project: &str,
    terminal: &str,
) -> Entity<TerminalView> {
    root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(project), terminal_id(terminal), cx)
            .unwrap()
            .1
    })
}

fn mark_exited(window: &mut VisualTestContext, entity: &Entity<TerminalView>) {
    window.update(|_, cx| {
        entity.update(cx, |view, cx| view.mark_test_exited(cx));
    });
    window.run_until_parked();
}

fn target_generation(root: &Entity<AppRoot>, cx: &TestAppContext, terminal: &str) -> u64 {
    root.read_with(cx, |root, _| {
        root.terminals
            .borrow()
            .target(terminal_id(terminal))
            .expect("终端必须已登记 worker")
            .generation()
            .get()
    })
}

/// 退出横幅的重连提示随绑定变化：默认可见，解绑后隐藏。
#[gpui::test]
fn exited_banner_hides_reconnect_shortcut_after_unbind(cx: &mut TestAppContext) {
    use super::super::keybind_config::{KeybindConfig, KeybindRuntime};

    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let entity = terminal_entity(&root, cx, PROJECT_A, TERMINAL_A);
    mark_exited(&mut window, &entity);
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("slterm-terminal-reconnect-shortcut")
            .is_some(),
        "默认绑定存在时必须显示重连提示"
    );

    cx.set_global(KeybindRuntime {
        config: KeybindConfig::from_pairs(&[(
            "unbound".to_owned(),
            "unbind:command.reconnect-terminal".to_owned(),
        )]),
        ..Default::default()
    });
    window.update(|_, cx| {
        entity.update(cx, |_, cx| cx.notify());
    });
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("slterm-terminal-reconnect").is_some(),
        "解绑快捷键不隐藏重连按钮"
    );
    assert!(
        window
            .debug_bounds("slterm-terminal-reconnect-shortcut")
            .is_none(),
        "解绑后不得继续提示默认键位"
    );
}

#[gpui::test]
fn exited_terminal_banner_reconnects_through_the_shared_chain(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let entity = terminal_entity(&root, cx, PROJECT_A, TERMINAL_A);
    mark_exited(&mut window, &entity);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.snapshot()
                .terminal(terminal_id(TERMINAL_A))
                .unwrap()
                .run_intent(),
            RunIntent::Exited
        );
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("slterm-terminal-exited").is_some(),
        "退出后必须渲染退出横幅"
    );
    let reconnect = window
        .debug_bounds("slterm-terminal-reconnect")
        .expect("退出横幅必须提供重连按钮");
    assert!(
        window
            .debug_bounds("slterm-terminal-reconnect-shortcut")
            .is_some(),
        "退出横幅必须显示快捷键提示"
    );

    let before = target_generation(&root, cx, TERMINAL_A);
    window.simulate_click(reconnect.center(), Modifiers::default());
    window.run_until_parked();

    let after = target_generation(&root, cx, TERMINAL_A);
    assert_ne!(before, after, "重连必须经 Registry 切换到新 PTY 代次");
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.snapshot()
                .terminal(terminal_id(TERMINAL_A))
                .unwrap()
                .run_intent(),
            RunIntent::Launch,
            "重连成功后必须提交运行意图"
        );
        assert!(
            !root
                .terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                .unwrap()
                .1
                .read(cx)
                .is_exited(),
            "重连成功后退出态必须清除"
        );
    });
}

#[gpui::test]
fn exited_terminal_failed_reconnect_keeps_the_panel_and_shows_the_error(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let entity = terminal_entity(&root, cx, PROJECT_A, TERMINAL_A);
    mark_exited(&mut window, &entity);
    state.borrow_mut().fail_next = true;
    draw_frame(&mut window);
    let reconnect = window
        .debug_bounds("slterm-terminal-reconnect")
        .expect("退出横幅必须提供重连按钮");
    window.simulate_click(reconnect.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);

    root.read_with(cx, |root, cx| {
        assert!(
            root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                .is_some(),
            "重连失败必须保留原面板"
        );
        assert_eq!(
            root.snapshot()
                .terminal(terminal_id(TERMINAL_A))
                .unwrap()
                .run_intent(),
            RunIntent::Exited
        );
    });
    assert!(
        window.debug_bounds("slterm-terminal-error").is_some(),
        "重连失败原因必须可见"
    );
    assert!(
        window.debug_bounds("slterm-terminal-reconnect").is_some(),
        "失败后必须保留重连入口"
    );
}

#[gpui::test]
fn right_click_tab_menu_offers_reconnect_only_for_exited_terminals(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let entity = terminal_entity(&root, cx, PROJECT_A, TERMINAL_A);
    draw_frame(&mut window);

    let selector = format!("app-root-tab-{}", terminal_id(TERMINAL_A));
    let tab = window
        .debug_bounds(Box::leak(selector.into_boxed_str()))
        .expect("终端页签必须渲染");
    window.simulate_mouse_down(tab.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(tab.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        let menu = root
            .tab_context_menu
            .as_ref()
            .expect("页签右键必须打开菜单");
        assert_eq!(menu.view, terminal_view(PROJECT_A, TERMINAL_A));
        assert!(
            !menu.reconnect_enabled,
            "运行中终端不得提供可用的重连菜单项"
        );
    });
    assert!(window.debug_bounds("app-root-tab-context-menu").is_some());
    assert!(
        window
            .debug_bounds("app-root-tab-context-menu-reconnect")
            .is_some(),
        "页签菜单必须暴露重连项"
    );
    assert!(
        window
            .debug_bounds("app-root-tab-context-menu-reconnect-reason")
            .is_some(),
        "未退出终端必须显示重连禁用原因"
    );
    assert!(
        window
            .debug_bounds("app-root-tab-context-menu-rename")
            .is_some(),
        "页签菜单必须暴露重命名项"
    );
    assert!(
        window
            .debug_bounds("app-root-tab-context-menu-rename-reason")
            .is_none(),
        "重命名项保持可用且不显示原因"
    );
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.close_tab_context_menu(window, cx))
            .unwrap();
    });

    mark_exited(&mut window, &entity);
    draw_frame(&mut window);
    window.simulate_mouse_down(tab.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(tab.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("app-root-tab-context-menu-reconnect-reason")
            .is_none(),
        "已退出终端重连项不得渲染禁用原因"
    );
    root.read_with(cx, |root, _| {
        let menu = root
            .tab_context_menu
            .as_ref()
            .expect("退出终端页签右键必须打开菜单");
        assert!(menu.reconnect_enabled, "已退出终端必须启用重连菜单项");
    });

    let before = target_generation(&root, cx, TERMINAL_A);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.reconnect_from_tab_menu(window, cx).unwrap();
        });
    });
    window.run_until_parked();
    assert_ne!(
        before,
        target_generation(&root, cx, TERMINAL_A),
        "菜单重连必须复用同一重连链"
    );
}

#[gpui::test]
fn terminal_rename_updates_the_title_without_changing_runtime(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let before = target_generation(&root, cx, TERMINAL_A);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_terminal_rename(terminal_id(TERMINAL_A), window, cx)
                .unwrap();
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("terminal-rename-dialog").is_some(),
        "重命名必须提供可见输入面"
    );
    let input = root.read_with(cx, |root, _| {
        root.terminal_rename_dialog
            .as_ref()
            .expect("重命名对话框必须打开")
            .input
            .clone()
    });
    window.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_value("构建终端".to_owned(), window, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();

    root.read_with(cx, |root, cx| {
        assert!(
            root.terminal_rename_dialog.is_none(),
            "提交后必须关闭输入面"
        );
        let record = root.snapshot().terminal(terminal_id(TERMINAL_A)).unwrap();
        assert_eq!(record.custom_title(), Some("构建终端"));
        assert_eq!(
            record.run_intent(),
            RunIntent::Launch,
            "重命名不得改变运行意图"
        );
        assert_eq!(
            root.tab_title(&terminal_view(PROJECT_A, TERMINAL_A), cx),
            "构建终端"
        );
    });
    assert_eq!(
        before,
        target_generation(&root, cx, TERMINAL_A),
        "重命名不得重建 PTY"
    );

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_terminal_rename(terminal_id(TERMINAL_A), window, cx)
                .unwrap();
        });
    });
    let input = root.read_with(cx, |root, _| {
        root.terminal_rename_dialog.as_ref().unwrap().input.clone()
    });
    window.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    root.read_with(cx, |root, cx| {
        let record = root.snapshot().terminal(terminal_id(TERMINAL_A)).unwrap();
        assert_eq!(record.custom_title(), None, "空标题必须清除自定义标题");
        assert_ne!(
            root.tab_title(&terminal_view(PROJECT_A, TERMINAL_A), cx),
            "构建终端",
            "清除后必须回退运行视图标题"
        );
    });
}

#[gpui::test]
fn duplicate_file_tabs_use_relative_paths_and_full_path_tooltips(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    for directory in ["a", "b"] {
        let dir = temp.path().join(directory);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("note.txt"), "body\n").unwrap();
    }
    let first =
        CanonicalPath::new(dunce::canonicalize(temp.path().join("a/note.txt")).unwrap()).unwrap();
    let second =
        CanonicalPath::new(dunce::canonicalize(temp.path().join("b/note.txt")).unwrap()).unwrap();
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, first.clone());
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, second.clone());
    let views = root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .layout()
            .group(group_id(GROUP_A))
            .unwrap()
            .views()
            .to_vec()
    });
    assert_eq!(views.len(), 2);
    let (titles, tooltips) = root.read_with(cx, |root, cx| {
        (
            views
                .iter()
                .map(|view| root.tab_display_title(view, &views, cx))
                .collect::<Vec<_>>(),
            views
                .iter()
                .map(|view| root.tab_tooltip(view, cx))
                .collect::<Vec<_>>(),
        )
    });
    assert_ne!(titles[0], titles[1], "同名文件页签必须可区分");
    assert_eq!(titles[0], "a/note.txt");
    assert_eq!(titles[1], "b/note.txt");
    assert_eq!(
        std::path::Path::new(&tooltips[0]),
        first.as_path(),
        "tooltip 必须包含完整路径"
    );
    assert_eq!(
        std::path::Path::new(&tooltips[1]),
        second.as_path(),
        "tooltip 必须包含完整路径"
    );
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("app-root-tab-tooltip-0").is_some()
            && window.debug_bounds("app-root-tab-tooltip-1").is_some(),
        "每个页签必须渲染带 tooltip 的 hover 覆盖层"
    );
}
