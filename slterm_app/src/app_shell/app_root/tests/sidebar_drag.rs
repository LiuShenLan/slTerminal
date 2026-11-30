//! 活动栏拖拽反馈：插入线、跨槽收起提示与目标视图保持。

use super::*;

/// 拖动反馈必须同时暴露插入线与跨槽收起提示。
#[gpui::test]
fn side_button_drag_shows_insert_line_and_will_close_hint(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);

    // 先把 Explorer 拖到空的下槽，制造「目标槽非空但源视图打开」的前置。
    let explorer = window
        .debug_bounds("app-root-side-button-explorer")
        .expect("文件浏览器按钮必须渲染");
    let content = content_viewport(&mut window);
    let lower = gpui::point(
        explorer.center().x,
        gpui::px(super::super::titlebar::TITLE_BAR_HEIGHT + content.height * 0.75),
    );
    window.simulate_mouse_down(explorer.center(), MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(lower, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_up(lower, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("app-root-side-view-explorer").is_some(),
        "前置拖拽必须打开下槽视图"
    );

    // 同槽拖动 Commit 到 Nav 上半区：显示插入线。
    let commit = window
        .debug_bounds("app-root-side-button-commit")
        .expect("提交按钮必须渲染");
    let nav = window
        .debug_bounds("app-root-side-button-nav")
        .expect("导航按钮必须渲染");
    let inline_target = gpui::point(nav.center().x, nav.top() + gpui::px(2.0));
    window.simulate_mouse_down(commit.center(), MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(inline_target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        root.read_with(cx, |root, _| root
            .side_button_drag
            .as_ref()
            .is_some_and(|drag| drag.moved)),
        "超过阈值后必须进入拖动态"
    );
    assert!(
        window
            .debug_bounds("app-root-side-button-insert-line")
            .is_some(),
        "同槽拖动必须显示插入线"
    );
    window.simulate_mouse_up(inline_target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    // 已打开的 Nav 拖入已有 Explorer 的下槽：显示「将收起」提示。
    let nav = window
        .debug_bounds("app-root-side-button-nav")
        .expect("导航按钮必须渲染");
    let lower = gpui::point(
        nav.center().x,
        gpui::px(super::super::titlebar::TITLE_BAR_HEIGHT + content.height * 0.75),
    );
    window.simulate_mouse_down(nav.center(), MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(lower, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("app-root-side-button-drag-will-close")
            .is_some(),
        "跨槽收起源视图前必须显示提示"
    );
    window.simulate_mouse_up(lower, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.side_views
                .state()
                .open_view(slterm_sidebar::SideSlot::Lower),
            Some(SideViewId::Explorer),
            "跨槽落入非空槽时必须保持目标视图"
        );
        assert!(
            root.side_views.instance(SideViewId::Nav).is_none(),
            "目标槽视图保持时源视图必须收起"
        );
    });
}
