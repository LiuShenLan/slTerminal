#[gpui::test]
fn clipboard_shortcuts_copy_and_paste_unicode_text(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| Host::new("a😀b", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
            host.view.update(cx, |view, cx| {
                view.set_selected_text_range(1..3, window, cx);
            });
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.simulate_keystrokes("ctrl-shift-c");
    window
        .update(cx, |_, _, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("😀".to_owned())
            );
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("中\r\nx".to_owned()));
        })
        .unwrap();
    visual.simulate_keystrokes("ctrl-shift-v");
    window
        .update(cx, |host, _, _| assert_eq!(host.text(), "a中\nxb"))
        .unwrap();
}


#[gpui::test]
fn enter_preserves_indent_and_adds_a_level_after_open_bracket(cx: &mut TestAppContext) {
    fn newline_case(cx: &mut TestAppContext, input: &str, expected: &str) {
        init_editor_actions(cx);
        let window = cx.add_window(|_, cx| Host::new(input, false, cx));
        let len = input.len();
        window
            .update(cx, |host, window, cx| {
                let focus = host.view.read(cx).focus.clone();
                window.focus(&focus, cx);
                host.view.update(cx, |view, cx| {
                    view.set_selected_text_range(len..len, window, cx);
                });
            })
            .unwrap();
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.simulate_keystrokes("enter");
        window
            .update(cx, |host, _, _| assert_eq!(host.text(), expected))
            .unwrap();
        if input.contains('{') {
            let original = input.to_owned();
            visual.simulate_keystrokes("ctrl-z");
            window
                .update(cx, |host, _, _| assert_eq!(host.text(), original))
                .unwrap();
        }
    }

    newline_case(
        cx,
        "    foo",
        "    foo
    ",
    );
    newline_case(
        cx,
        "fn f() {",
        "fn f() {
    ",
    );
    newline_case(
        cx, "abc", "abc
",
    );
    newline_case(
        cx, "", "
",
    );
}

#[gpui::test]
fn double_click_selects_word_and_triple_click_selects_line(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| {
        Host::new(
            "foo bar
baz",
            false,
            cx,
        )
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();

    let word = gpui::point(
        metrics.bounds.origin.x + metrics.cell_width * 5.0,
        metrics.bounds.origin.y,
    );
    visual.simulate_event(gpui::MouseDownEvent {
        position: word,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    4..7,
                    "双击必须选中整词"
                );
            });
        })
        .unwrap();

    let line = gpui::point(
        metrics.bounds.origin.x + metrics.cell_width,
        metrics.bounds.origin.y,
    );
    visual.simulate_event(gpui::MouseDownEvent {
        position: line,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    0..7,
                    "三击必须选中整行且不含换行"
                );
            });
        })
        .unwrap();
}


