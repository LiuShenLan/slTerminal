// 折叠、行号/当前行、跳转行、括号匹配、文档内补全、状态条、字号与缩进。
// 全部用例走真实视图绘制、键盘动作与共享 Document 编辑入口。

fn draw_capabilities_frame(visual: &mut gpui::VisualTestContext) {
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

fn capabilities_window(
    cx: &mut TestAppContext,
    text: &str,
    read_only: bool,
    language: Option<LanguageId>,
) -> (Entity<Host>, gpui::VisualTestContext) {
    init_editor_actions(cx);
    let mut slot = None;
    let window = cx.add_window(|window, cx| {
        let host = cx.new(|cx| Host::configured(text, read_only, language, cx));
        slot = Some(host.clone());
        gpui_component::Root::new(host, window, cx)
    });
    let host = slot.unwrap();
    let visual = gpui::VisualTestContext::from_window(window.into(), cx);
    (host, visual)
}

fn capabilities_view(host: &Entity<Host>, cx: &TestAppContext) -> Entity<DocumentTextView> {
    host.read_with(cx, |host, _| host.view.clone())
}

fn focus_capabilities_editor(host: &Entity<Host>, visual: &mut gpui::VisualTestContext) {
    let focus = visual.update(|_, cx| host.read(cx).view.read(cx).focus.clone());
    visual.update(|window, cx| window.focus(&focus, cx));
}

/// 等待真实语法树并把当前语言的 fold query 区域送进视图。
fn sync_fold_regions(
    host: &Entity<Host>,
    cx: &mut TestAppContext,
    visual: &mut gpui::VisualTestContext,
) {
    for _ in 0..200 {
        let ready = host.update(cx, |host, cx| {
            if let Some(syntax) = &host.syntax {
                syntax.borrow_mut().poll();
            }
            host.view.update(cx, |view, _| {
                view.refresh_folds_for_test();
                !view.fold_state_for_test().0.is_empty()
            })
        });
        if ready {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
    }
    panic!("等待 Rust fold query 区域超时");
}

/// 折叠只改显示：正文不变、隐藏行不绘制，编辑后区域立即展开。
#[gpui::test]
fn rust_fold_query_hides_the_body_and_editing_expands_the_region(cx: &mut TestAppContext) {
    let source = "fn main() {\n    let value = 1;\n    println!(value);\n}\n";
    let (host, mut visual) = capabilities_window(cx, source, false, Some(LanguageId::Rust));
    let view = capabilities_view(&host, cx);
    visual.run_until_parked();
    sync_fold_regions(&host, cx, &mut visual);
    draw_capabilities_frame(&mut visual);

    let (regions, folded) = view.read_with(cx, |view, _| view.fold_state_for_test());
    assert_eq!(regions, vec![(0, 3)], "fold query 必须给出函数块区域");
    assert!(folded.is_empty());
    view.update(cx, |view, cx| view.toggle_fold_for_test(0, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.fold_state_for_test().1),
        vec![0]
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.hidden_row_count_for_test()),
        3,
        "折叠隐藏区域内的三个逻辑行"
    );
    draw_capabilities_frame(&mut visual);
    let painted = view.read_with(cx, |view, _| view.painted_lines_for_test());
    assert_eq!(painted.first().map(String::as_str), Some("fn main() {"));
    assert!(
        !painted.iter().any(|line| line.contains("let value") || line == "}"),
        "折叠区域不得绘制: {painted:?}"
    );
    assert_eq!(host.read_with(cx, |host, _| host.text()), source);

    // 正文变化立即展开旧区域，不等待新语法树。
    visual.update(|window, cx| {
        host.update(cx, |host, cx| {
            host.view.update(cx, |view, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    view,
                    Some(0..0),
                    "x",
                    window,
                    cx,
                );
            });
        });
    });
    cx.run_until_parked();
    assert!(host.read_with(cx, |host, _| host.text()).starts_with('x'));
    assert!(view.read_with(cx, |view, _| view.fold_state_for_test().1.is_empty()));
    draw_capabilities_frame(&mut visual);
    let painted = view.read_with(cx, |view, _| view.painted_lines_for_test());
    assert!(
        painted.iter().any(|line| line.contains("let value = 1;")),
        "正文变化后折叠区域必须自动展开: {painted:?}"
    );
}









/// 超过 10,000,000 字节关闭文档内补全；只读也不产生候选。
#[gpui::test]
fn completion_is_disabled_over_ten_megabytes_and_in_read_only_views(cx: &mut TestAppContext) {
    let large = "a".repeat(slterm_document::NORMAL_EDIT_LIMIT_BYTES as usize + 1);
    let (host, _visual) = capabilities_window(cx, &large, false, None);
    let view = capabilities_view(&host, cx);
    view.update(cx, |view, cx| {
        view.selection = TextSelection { anchor: 1, head: 1 };
        view.trigger_completion(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.completion_candidates_for_test())
            .is_none(),
        "超限文档必须关闭文档内补全"
    );

    let (read_only, _visual) = capabilities_window(cx, "alpha beta\n", true, None);
    let read_only_view = capabilities_view(&read_only, cx);
    read_only_view.update(cx, |view, cx| {
        view.selection = TextSelection { anchor: 3, head: 3 };
        view.trigger_completion(cx);
    });
    assert!(
        read_only_view
            .read_with(cx, |view, _| view.completion_candidates_for_test())
            .is_none(),
        "只读视图不得提供编辑补全"
    );
}




/// 只读视图保留选择、复制、查找、换行与折叠，但不允许编辑。
#[gpui::test]
fn read_only_view_keeps_selection_copy_find_wrap_and_folding(cx: &mut TestAppContext) {
    let source = "fn main() {\n    let value = 1;\n    let other = 2;\n}\n";
    let (host, mut visual) = capabilities_window(cx, source, true, Some(LanguageId::Rust));
    let view = capabilities_view(&host, cx);
    visual.run_until_parked();
    sync_fold_regions(&host, cx, &mut visual);
    draw_capabilities_frame(&mut visual);

    view.update(cx, |view, cx| view.toggle_fold_for_test(0, cx));
    assert!(
        view.read_with(cx, |view, _| view.hidden_row_count_for_test()) > 0,
        "只读视图必须支持折叠"
    );

    focus_capabilities_editor(&host, &mut visual);
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.set_selected_text_range(0..2, window, cx);
        });
    });
    draw_capabilities_frame(&mut visual);
    visual.simulate_keystrokes("ctrl-shift-c");
    visual.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("fn".to_owned()),
            "只读选区必须可复制"
        );
    });

    visual.simulate_keystrokes("ctrl-f");
    visual.run_until_parked();
    visual.simulate_input("let");
    visual.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.search_matches_for_test())
            .is_some_and(|matches| !matches.is_empty()),
        "只读视图必须支持查找"
    );

    view.update(cx, |view, cx| view.set_wrap(true, cx));
    assert!(view.read_with(cx, |view, _| view.wrap_enabled_for_test()));

    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, Some(0..0), "x", window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(host.read_with(cx, |host, _| host.text()), source);
}
