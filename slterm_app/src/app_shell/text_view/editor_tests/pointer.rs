#[gpui::test]
fn click_below_last_line_moves_caret_to_document_end(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
    });
    let window = cx.add_window(|_, cx| Host::new("A\nB", false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();
    let below = gpui::point(
        metrics.bounds.origin.x + metrics.cell_width,
        metrics.bounds.origin.y + metrics.line_height * 4.0,
    );
    visual.simulate_click(below, gpui::Modifiers::default());
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).selection.head, 3);
        })
        .unwrap();
}

#[gpui::test]
fn drag_below_last_line_clamps_selection_to_document_end(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
    });
    let window = cx.add_window(|_, cx| Host::new("A\nB", false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();
    let start = gpui::point(metrics.bounds.origin.x, metrics.bounds.origin.y);
    let below = gpui::point(
        metrics.bounds.origin.x + metrics.cell_width,
        metrics.bounds.origin.y + metrics.line_height * 4.0,
    );
    visual.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    visual.simulate_mouse_move(below, gpui::MouseButton::Left, gpui::Modifiers::default());
    visual.simulate_mouse_up(below, gpui::MouseButton::Left, gpui::Modifiers::default());
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).selection.range(), 0..3);
        })
        .unwrap();
}

#[gpui::test]
fn status_bar_click_does_not_move_caret_or_focus_editor(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
    });
    let text = "line\n".repeat(100);
    let window = cx.add_window(|_, cx| Host::new(&text, false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();
    let status_bar = gpui::point(
        metrics.bounds.origin.x + px(2.0),
        metrics.bounds.origin.y + metrics.bounds.size.height + px(5.0),
    );
    visual.simulate_click(status_bar, gpui::Modifiers::default());
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).selection.head, 0);
        })
        .unwrap();
}

