//! 终端右键菜单：右键只出菜单，复制、粘贴与搜索走同一视图动作。

use super::*;
use gpui::{Modifiers, MouseButton};

fn open_terminal_menu(window: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    draw_frame(window);
    let bounds = window
        .debug_bounds(terminal_selector(TERMINAL_A))
        .expect("终端必须渲染");
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw_frame(window);
    bounds
}

/// 终端内容菜单复制项统一文案：无选区禁用并显示原因，有选区可用并复制。
#[gpui::test]
fn terminal_copy_menu_uses_reason_only_without_selection(cx: &mut TestAppContext) {
    use slterm_terminal::index::{Column, Line, Point as TermPoint, Side};
    use slterm_terminal::selection::{Selection, SelectionType};

    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let view = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .expect("终端视图必须存在")
            .1
    });
    window.update(|_window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".to_owned()));
    });
    open_terminal_menu(&mut window);
    assert!(
        window.debug_bounds("terminal-context-menu-copy").is_some(),
        "复制项必须保留原有调试选择器"
    );
    assert!(
        window
            .debug_bounds("terminal-context-menu-copy-reason")
            .is_some(),
        "无选区时复制项必须禁用并显示原因"
    );
    assert!(
        window
            .debug_bounds("terminal-context-menu-paste-reason")
            .is_none(),
        "粘贴项保持可用且不显示原因"
    );
    click_copy_menu_item(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("sentinel".to_owned()),
        "禁用复制项不得改写系统剪贴板"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    view.update(cx, |view, _| {
        view.feed_test_bytes(b"hello");
        let mut selection = Selection::new(
            SelectionType::Simple,
            TermPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        selection.update(TermPoint::new(Line(0), Column(4)), Side::Right);
        view.set_test_selection(selection);
    });
    open_terminal_menu(&mut window);
    assert!(
        window
            .debug_bounds("terminal-context-menu-copy-reason")
            .is_none(),
        "有选区时复制项不得渲染禁用原因"
    );
    click_copy_menu_item(&mut window);
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("hello".to_owned()),
        "启用复制项必须复制当前选区"
    );
}

fn click_copy_menu_item(window: &mut VisualTestContext) {
    let copy = window
        .debug_bounds("terminal-context-menu-copy")
        .expect("复制项必须渲染");
    window.simulate_click(copy.center(), Modifiers::default());
    draw_frame(window);
}

#[gpui::test]
fn right_click_opens_the_menu_without_copying_or_pasting(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    window.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep".to_owned()));
    });
    open_terminal_menu(&mut window);

    root.read_with(cx, |root, _| {
        let menu = root
            .terminal_context_menu
            .as_ref()
            .expect("右键必须打开终端上下文菜单");
        assert_eq!(menu.terminal_id, terminal_id(TERMINAL_A));
        assert!(!menu.copy_enabled, "无选区时复制项必须禁用");
    });
    assert!(window.debug_bounds("terminal-context-menu").is_some());
    assert!(
        matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "右键本身不得写入 PTY"
    );
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("keep"), "右键本身不得复制");

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.terminal_context_menu_paste(window, cx).unwrap();
        });
    });
    window.run_until_parked();
    let bytes = loop {
        match state.borrow().sessions[&panel.sequence()].try_recv() {
            Ok(Msg::Input(input)) => break input,
            Ok(_) => continue,
            Err(_) => panic!("菜单粘贴必须写入 PTY"),
        }
    };
    assert_eq!(bytes.as_ref(), b"keep");
}

#[gpui::test]
fn menu_multiline_paste_confirms_with_the_line_count(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    window.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("one\ntwo".to_owned()));
    });
    open_terminal_menu(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.terminal_context_menu_paste(window, cx).unwrap();
        });
    });
    assert!(cx.has_pending_prompt(), "菜单的多行粘贴同样必须确认");
    let (_, detail) = cx.pending_prompt().unwrap();
    assert!(detail.contains('2'), "确认必须显示行数: {detail}");
    let cancel = window.update(|_, cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(crate::i18n::Message::TerminalPasteCancel)
            .to_owned()
    });
    cx.simulate_prompt_answer(&cancel);
    window.run_until_parked();
    assert!(
        matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "取消必须零写入"
    );
}

#[gpui::test]
fn menu_search_opens_the_same_terminal_search(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    open_terminal_menu(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.terminal_context_menu_search(window, cx).unwrap();
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, cx| {
        let view = root
            .terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1;
        assert!(
            view.read(cx).terminal_search.is_some(),
            "菜单搜索必须打开同一终端搜索"
        );
        assert!(root.terminal_context_menu.is_none(), "菜单动作后必须收合");
    });
}

/// 菜单目标终端关闭后，渲染帧自动收合菜单且陈旧动作拒绝残留副作用。
#[gpui::test]
fn stale_terminal_menu_closes_when_target_is_closed(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    window.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep".to_owned()));
    });
    open_terminal_menu(&mut window);
    assert!(window.debug_bounds("terminal-context-menu").is_some());
    let closed = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.close_terminal(terminal_id(TERMINAL_A), window, cx)
        })
    });
    assert!(closed.is_ok(), "关闭终端必须被接受: {closed:?}");
    window.run_until_parked();
    // 目标已不在快照后，陈旧菜单动作必须收合且不写 PTY。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.terminal_context_menu_paste(window, cx).unwrap();
        });
    });
    assert!(
        root.read_with(cx, |root, _| root.terminal_context_menu.is_none()),
        "陈旧菜单动作后菜单必须收合"
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("keep".to_owned()),
        "陈旧动作不得改写剪贴板"
    );
    let session = state
        .borrow_mut()
        .sessions
        .remove(&panel.sequence())
        .unwrap();
    loop {
        match session.try_recv() {
            Ok(Msg::Input(_)) => panic!("陈旧菜单动作不得写入 PTY"),
            Ok(_) => continue,
            Err(_) => break,
        }
    }
}
