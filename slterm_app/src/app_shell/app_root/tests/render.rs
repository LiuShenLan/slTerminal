//! AppRoot 空项目与终端的渲染边界。

use gpui::{Bounds, Modifiers, MouseButton, Pixels};

use super::*;

fn click(window: &mut VisualTestContext, bounds: Bounds<Pixels>) {
    window.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
}

#[gpui::test]
fn new_terminal_failure_shows_in_app_notice(cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.close_in_progress = true;
            root.new_terminal_from_pointer(window, cx);
        });
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));

    let language = cx.update(|cx| cx.global::<crate::app_shell::config::Settings>().language);
    let expected = language
        .text(crate::i18n::Message::NotifyNewTerminalFailed)
        .to_owned();
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "新建终端失败必须进入应用内通知"
    );
}

#[gpui::test]
fn empty_project_cta_creates_first_terminal(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    draw_frame(&mut window);

    assert!(window.debug_bounds("app-root-empty").is_some());
    let button = window
        .debug_bounds("app-root-empty-new-terminal")
        .expect("空项目必须提供新建终端按钮");
    click(&mut window, button);
    draw_frame(&mut window);

    assert_eq!(state.borrow().attempts, 1);
    assert!(window.debug_bounds("slterm-terminal").is_some());
    assert!(window.debug_bounds("app-root-empty").is_none());
}

#[gpui::test]
fn empty_project_renders_empty_state_without_terminal(cx: &mut TestAppContext) {
    let (_root, mut window, state) = open_root(cx);
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-empty").is_some());

    add_project(&_root, &mut window, PROJECT_A, "D:/work/a");
    draw_frame(&mut window);

    assert!(window.debug_bounds("app-root-empty").is_some());
    assert!(window.debug_bounds("slterm-terminal").is_none());
    assert_eq!(state.borrow().attempts, 0);
}

/// 无活跃项目必须显示 typed 空态与两个真实入口，不得是纯空白。
#[gpui::test]
fn no_active_project_shows_typed_empty_state_with_actions(cx: &mut TestAppContext) {
    let (_root, mut window, _) = open_root(cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("app-root-empty").is_some(),
        "无活跃项目必须显示空态"
    );
    assert!(
        window.debug_bounds("app-root-empty-add-project").is_some(),
        "空态必须提供添加项目入口"
    );
    assert!(
        window
            .debug_bounds("app-root-empty-open-settings")
            .is_some(),
        "空态必须提供打开设置入口"
    );
}
