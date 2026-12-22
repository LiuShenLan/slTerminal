// Rope Editor 查找／替换栏：真实键盘与按钮路径、匹配计数、导航回绕、
// 替换确认与单次撤销、非法正则、只读、关闭清理与迟到回执丢弃。

fn draw_search_frame(visual: &mut gpui::VisualTestContext) {
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}

/// 窗口根必须是 gpui_component::Root，Input 组件才能解析焦点与文本选择。
fn search_window(
    cx: &mut TestAppContext,
    text: &str,
    read_only: bool,
) -> (Entity<Host>, gpui::VisualTestContext) {
    init_editor_actions(cx);
    let mut slot = None;
    let window = cx.add_window(|window, cx| {
        let host = cx.new(|cx| Host::new(text, read_only, cx));
        slot = Some(host.clone());
        gpui_component::Root::new(host, window, cx)
    });
    let host = slot.unwrap();
    let visual = gpui::VisualTestContext::from_window(window.into(), cx);
    (host, visual)
}

fn editor_view(host: &Entity<Host>, cx: &TestAppContext) -> Entity<DocumentTextView> {
    host.read_with(cx, |host, _| host.view.clone())
}

fn editor_text(host: &Entity<Host>, cx: &TestAppContext) -> String {
    host.read_with(cx, |host, _| host.text())
}

fn focus_editor(host: &Entity<Host>, visual: &mut gpui::VisualTestContext) {
    let focus = visual.update(|_, cx| host.read(cx).view.read(cx).focus.clone());
    visual.update(|window, cx| window.focus(&focus, cx));
}

fn open_find(host: &Entity<Host>, visual: &mut gpui::VisualTestContext) {
    focus_editor(host, visual);
    draw_search_frame(visual);
    visual.simulate_keystrokes("ctrl-f");
    visual.run_until_parked();
    draw_search_frame(visual);
}

fn click_search_selector(visual: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 debug selector: {selector}"));
    visual.simulate_click(bounds.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    draw_search_frame(visual);
}





/// 非法正则只显示行内错误，匹配与正文均不变。
#[gpui::test]
fn invalid_regex_shows_inline_error_without_touching_text(cx: &mut TestAppContext) {
    let (host, mut visual) = search_window(cx, "abc", false);
    visual.run_until_parked();
    open_find(&host, &mut visual);
    click_search_selector(&mut visual, "editor-find-regex");
    visual.simulate_keystrokes("ctrl-f");
    visual.simulate_input("(");
    visual.run_until_parked();
    draw_search_frame(&mut visual);

    let view = editor_view(&host, cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.search_error_for_test()),
        Some(true)
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.search_matches_for_test()),
        Some(Vec::new())
    );
    assert!(
        visual.debug_bounds("editor-find-error").is_some(),
        "非法正则必须显示行内错误"
    );
    assert_eq!(editor_text(&host, cx), "abc");
}

/// 只读可查找但不可替换：替换控件不渲染，替换命令零副作用。
#[gpui::test]
fn read_only_document_finds_but_cannot_replace(cx: &mut TestAppContext) {
    let (host, mut visual) = search_window(cx, "abc abc", true);
    visual.run_until_parked();
    open_find(&host, &mut visual);
    visual.simulate_input("abc");
    visual.run_until_parked();
    draw_search_frame(&mut visual);

    let view = editor_view(&host, cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.search_matches_for_test()),
        Some(vec![0..3, 4..7])
    );
    assert!(visual.debug_bounds("editor-replace-input").is_none());
    assert!(visual.debug_bounds("editor-replace-one").is_none());
    assert!(visual.debug_bounds("editor-replace-all").is_none());

    host.update(cx, |host, cx| {
        host.view.update(cx, |view, cx| {
            view.replace_search_current(cx);
            view.replace_search_all(cx);
            view.replace_search_all(cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(editor_text(&host, cx), "abc abc");
}



/// 正文 revision 变化后旧匹配立即失效，旧代次回执不得覆盖新结果。
#[gpui::test]
fn revision_change_discards_stale_search_replies(cx: &mut TestAppContext) {
    let (host, mut visual) = search_window(cx, "aa", false);
    visual.run_until_parked();
    open_find(&host, &mut visual);
    visual.simulate_input("a");
    visual.run_until_parked();
    let view = editor_view(&host, cx);
    let generation = view.read_with(cx, |view, _| view.search_generation_for_test().unwrap());
    let stale_revision =
        host.read_with(cx, |host, _| {
            host.registry
                .borrow()
                .session(host.id)
                .unwrap()
                .text_revision()
        });
    assert_eq!(
        view.read_with(cx, |view, _| view.search_matches_for_test()),
        Some(vec![0..1, 1..2])
    );

    host.update(cx, |host, cx| {
        let transaction = EditTransaction {
            expected_text: None,
            document_id: host.id,
            expected_text_revision: stale_revision,
            edits: vec![TextEdit::new(0..2, "b")],
            origin: EditOrigin::UserInput,
            merge_policy: MergePolicy::Disallowed,
        };
        host.registry
            .borrow_mut()
            .apply(
                transaction,
                TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                Instant::now(),
            )
            .unwrap();
        let session = host.registry.borrow().session(host.id).unwrap().clone();
        host.view.update(cx, |view, cx| {
            view.apply_snapshot(&session, cx);
            assert_eq!(
                view.search_matches_for_test(),
                Some(Vec::new()),
                "正文变化必须同步使旧结果失效"
            );
            let rejected = view.apply_stale_search_reply_for_test(
                generation,
                stale_revision,
                vec![0..1, 1..2],
                cx,
            );
            assert!(!rejected, "旧代次回执必须被丢弃");
            assert_eq!(view.search_matches_for_test(), Some(Vec::new()));
        });
    });
    visual.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.search_matches_for_test()),
        Some(Vec::new()),
        "新正文没有匹配，迟到结果不得复活旧匹配"
    );
}




