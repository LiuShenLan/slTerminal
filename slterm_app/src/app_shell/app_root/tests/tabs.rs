//! 页签溢出与完整列表的虚拟窗口测试；所有终端均使用内存会话。

use gpui::{Bounds, Pixels, px};

use super::*;

fn panel_terminal(root: &Entity<AppRoot>, cx: &TestAppContext, panel_id: PanelId) -> TerminalId {
    root.read_with(cx, |root, cx| {
        let project_id = root.snapshot().registry().active().unwrap();
        match root.projects[&project_id].read(cx).panels[&panel_id].view_key {
            ViewKey::Terminal { terminal_id, .. } => terminal_id,
            _ => panic!("本切片测试只创建终端视图"),
        }
    })
}

fn only_group(root: &Entity<AppRoot>, cx: &TestAppContext) -> PanelGroupId {
    root.read_with(cx, |root, _| {
        let project_id = root.snapshot().registry().active().unwrap();
        let groups = root
            .snapshot()
            .registry()
            .project(project_id)
            .unwrap()
            .layout()
            .group_ids();
        assert_eq!(groups.len(), 1);
        groups[0]
    })
}

fn tab_selector(id: TerminalId) -> &'static str {
    Box::leak(format!("app-root-tab-{id}").into_boxed_str())
}

fn click(window: &mut VisualTestContext, bounds: Bounds<Pixels>) {
    window.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
}

fn assert_active_and_focused(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    project_id: ProjectId,
    group_id: PanelGroupId,
    panel_id: PanelId,
) {
    let (view, expected_focus) = root.read_with(cx, |root, cx| {
        let panel = &root.projects[&project_id].read(cx).panels[&panel_id];
        (panel.view_key.clone(), panel.focus_handle(cx))
    });
    root.read_with(cx, |root, _| {
        let group = root
            .snapshot()
            .registry()
            .project(project_id)
            .unwrap()
            .layout()
            .group(group_id)
            .unwrap();
        assert_eq!(
            group.active(),
            &view,
            "完整列表目标面板 {}",
            panel_id.sequence()
        );
    });
    assert_eq!(
        root.read_with(cx, |root, cx| root.focused_panel(project_id, cx)),
        Some(panel_id)
    );
    assert_eq!(
        window.update(|window, cx| window.focused(cx)),
        Some(expected_focus)
    );
}

fn open_complete_list(window: &mut VisualTestContext, group_id: PanelGroupId) {
    let selector = Box::leak(format!("app-root-tab-list-{group_id}").into_boxed_str());
    let button = window.debug_bounds(selector).unwrap();
    assert!(button.size.width > px(0.0) && button.size.height > px(0.0));
    click(window, button);
    draw_frame(window);
}

#[gpui::test]
fn tab_bar_new_terminal_button_creates_and_focuses_terminal(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    let project = open_generated_project(&root, &mut window, "D:/work/tabs");
    let first_panel = new_generated_terminal(&root, &mut window);
    draw_frame(&mut window);

    let button = window
        .debug_bounds("app-root-new-terminal")
        .expect("页签栏必须提供新建终端按钮");
    assert!(button.size.width > px(0.0) && button.size.height > px(0.0));
    click(&mut window, button);
    draw_frame(&mut window);

    assert_eq!(
        root.read_with(cx, |root, cx| root.panel_count(project, cx)),
        2
    );
    assert_eq!(state.borrow().attempts, 2);
    let focused = root.read_with(cx, |root, cx| root.focused_panel(project, cx));
    assert!(focused.is_some(), "新建终端必须取得焦点");
    assert_ne!(focused, Some(first_panel), "焦点必须移到新终端");
}

#[gpui::test]
fn clicking_a_tab_reuses_its_panel_and_restores_real_focus(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    let project = open_generated_project(&root, &mut window, "D:/work/tabs");
    let panels: Vec<_> = (0..3)
        .map(|_| new_generated_terminal(&root, &mut window))
        .collect();
    let group = only_group(&root, cx);
    let terminals: Vec<_> = panels
        .iter()
        .map(|panel| panel_terminal(&root, cx, *panel))
        .collect();
    draw_frame(&mut window);

    for terminal in &terminals {
        assert!(window.debug_bounds(tab_selector(*terminal)).is_some());
    }
    let tab = window.debug_bounds(tab_selector(terminals[0])).unwrap();
    click(&mut window, tab);
    draw_frame(&mut window);

    assert_active_and_focused(&root, &mut window, cx, project, group, panels[0]);
    assert!(
        window
            .debug_bounds(terminal_selector(&terminals[0].to_string()))
            .is_some()
    );
    assert!(
        window
            .debug_bounds(terminal_selector(&terminals[1].to_string()))
            .is_none()
    );
    assert_eq!(
        root.read_with(cx, |root, cx| root.panel_count(project, cx)),
        3
    );
    assert_eq!(state.borrow().attempts, 3);
}

#[gpui::test]
fn dismissing_complete_list_preserves_active_and_restores_real_focus(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let project = open_generated_project(&root, &mut window, "D:/work/tabs");
    let panels: Vec<_> = (0..3)
        .map(|_| new_generated_terminal(&root, &mut window))
        .collect();
    let group = only_group(&root, cx);
    draw_frame(&mut window);
    open_complete_list(&mut window, group);
    assert!(window.debug_bounds("app-root-tab-list-menu").is_some());

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    assert!(window.debug_bounds("app-root-tab-list-menu").is_none());
    assert_active_and_focused(
        &root,
        &mut window,
        cx,
        project,
        group,
        *panels.last().unwrap(),
    );
}

/// 同名终端页签不追加编号或序号后缀，保持本地化默认标题。
#[gpui::test]
fn duplicate_terminal_tabs_keep_default_label_without_numbering(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path());
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_B);
    for terminal_key in [TERMINAL_A, TERMINAL_B] {
        let terminal = terminal_entity(&root, cx, PROJECT_A, terminal_key);
        window.update(|_, cx| {
            terminal.update(cx, |view, _| view.title.clear());
        });
    }
    draw_frame(&mut window);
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
    let (default_label, titles) = root.read_with(cx, |root, cx| {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        (
            language
                .text(crate::i18n::Message::PanelTerminal)
                .to_owned(),
            views
                .iter()
                .map(|view| root.tab_display_title(view, &views, cx))
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(titles, vec![default_label.clone(), default_label]);
    assert!(
        titles
            .iter()
            .all(|title| !title.contains(" · ") && !title.chars().any(|c| c.is_ascii_digit())),
        "终端页签标题不得追加编号或序号后缀: {titles:?}"
    );
}
