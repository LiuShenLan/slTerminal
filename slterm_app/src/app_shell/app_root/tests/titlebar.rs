//! 自绘标题栏：项目级标题、拖拽区与三个原生窗口控制区。

use super::*;
use crate::app_shell::app_root::titlebar::titlebar_text;

#[test]
fn titlebar_text_uses_brand_and_active_project() {
    assert_eq!(titlebar_text(None), crate::brand::NAME);
    assert_eq!(
        titlebar_text(Some("alpha")),
        format!("{} — alpha", crate::brand::NAME)
    );
}

#[gpui::test]
fn titlebar_renders_project_title_and_window_controls(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("alpha");
    std::fs::create_dir_all(&project).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    draw_frame(&mut window);

    assert!(window.debug_bounds("titlebar").is_some());
    assert!(window.debug_bounds("titlebar-title").is_some());
    assert!(window.debug_bounds("titlebar-min").is_some());
    assert!(window.debug_bounds("titlebar-max").is_some());
    assert!(window.debug_bounds("titlebar-close").is_some());
}

/// 右键标题栏拖拽区请求原生系统菜单；虚拟窗口只记录请求。
#[gpui::test]
fn titlebar_right_click_requests_system_menu(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);
    let drag = window
        .debug_bounds("titlebar-drag")
        .expect("标题栏拖拽区必须渲染");
    window.simulate_mouse_down(drag.center(), MouseButton::Right, Modifiers::default());
    window.run_until_parked();

    assert_eq!(
        root.read_with(cx, |root, _| root.titlebar_system_menu_requests),
        1
    );
}

/// 虚拟窗口走显式分派；三个按钮各自产生一次封闭命令。
#[gpui::test]
fn titlebar_buttons_dispatch_window_commands(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);
    for selector in ["titlebar-min", "titlebar-max", "titlebar-close"] {
        let bounds = window
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("按钮必须渲染: {selector}"));
        window.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
        window.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
        window.run_until_parked();
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.titlebar_commands.clone()),
        vec![
            crate::app_shell::app_root::titlebar::TitleBarCommand::Minimize,
            crate::app_shell::app_root::titlebar::TitleBarCommand::MaximizeToggle,
            crate::app_shell::app_root::titlebar::TitleBarCommand::Close,
        ]
    );
}
