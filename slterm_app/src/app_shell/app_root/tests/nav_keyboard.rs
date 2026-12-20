//! 导航与历史行的键盘菜单入口。

use super::*;

/// 导航项目行 Shift+F10 打开同一项目菜单。
#[gpui::test]
fn nav_shift_f10_opens_project_menu(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    let view = super::nav::open_nav(&root, &mut window, cx);
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("down");
    draw_frame(&mut window);
    window.simulate_keystrokes("shift-f10");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-project-menu").is_some(),
        "导航项目行 Shift+F10 必须打开项目菜单"
    );
}

/// 历史行 Shift+F10 与生成菜单动作共用同一删除入口。
#[gpui::test]
fn nav_history_shift_f10_opens_row_menu(cx: &mut TestAppContext) {
    let (root, mut window, _temp, source, _recycle, _runtime) =
        super::nav::history_delete_fixture(cx);
    let view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现会话")
    });
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let row = window.debug_bounds(selector).expect("历史行必须渲染");
    window.simulate_click(row.center(), Modifiers::default());
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    draw_frame(&mut window);
    window.simulate_keystrokes("shift-f10");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-history-menu").is_some(),
        "历史行 Shift+F10 必须打开行菜单"
    );
}
