#[gpui::test]
fn destroying_editor_cancels_pending_wrap_build(cx: &mut TestAppContext) {
    let host = cx.update(|cx| cx.new(|cx| Host::new("abc", false, cx)));
    let probe = Rc::new(());
    let captured = probe.clone();
    host.update(cx, |host, cx| {
        host.view.update(cx, |view, cx| {
            let task = gpui::App::spawn(cx, async move |_| {
                let _captured = captured;
                std::future::pending::<()>().await;
            });
            *view.wrap_build.borrow_mut() = Some((view.text_state, 1, task));
        });
    });
    assert_eq!(Rc::strong_count(&probe), 2);
    let (view, slot) = host.read_with(cx, |host, app| {
        let view = host.view.clone();
        let slot = view.read(app).wrap_build.clone();
        (view, slot)
    });

    drop(host);
    drop(view);
    cx.update(|_| {});
    cx.run_until_parked();

    assert!(slot.borrow().is_none(), "视图 Drop 必须先清空任务槽");
    assert_eq!(Rc::strong_count(&probe), 1, "Drop 必须打破任务槽自持环");
}


#[gpui::test]
fn soft_wrap_moves_by_unicode_display_row(cx: &mut TestAppContext) {
    init_editor_wrap(cx);
    let states = super::super::view_state::EditorViewStateStore::transient();
    let key = ViewKey::Editor {
        project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
        document_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap(),
    };
    states.restore(
        key,
        super::super::view_state::EditorViewState::new(0, 0).with_wrap(true),
    );
    let window = cx.open_window(gpui::size(px(26.0), px(60.0)), |_, cx| {
        Host::configured_with_store("A中B😀C", false, None, states, cx)
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let view = window.update(cx, |host, _, _| host.view.clone()).unwrap();
    let (wrap, rows, width, cell) = view.read_with(cx, |view, _| {
        let metrics = view.metrics().unwrap();
        (
            view.wrap,
            view.display_row_count(),
            metrics.bounds.size.width,
            metrics.cell_width,
        )
    });
    assert!(wrap);
    assert_eq!(rows, Some(3), "视口宽度 {width:?}，单元格 {cell:?}");
    visual.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });

    visual.simulate_keystrokes("home down down");
    let moved = view.read_with(cx, |view, _| view.scroll_state_for_test());
    assert_eq!(moved.3, 9..9, "两次 Down 应到第二个折行段的 C 起点");

    visual.simulate_keystrokes("home end");
    let boundary = view.read_with(cx, |view, _| view.scroll_state_for_test());
    assert_eq!(boundary.3, 10..10, "Home/End 必须作用于当前显示段");
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.scroll_line = 1;
            let metrics = view.metrics().unwrap();
            let bounds =
                gpui::EntityInputHandler::bounds_for_range(view, 5..5, metrics.bounds, window, cx)
                    .unwrap();
            assert_eq!(
                bounds.origin.y,
                metrics.bounds.origin.y + metrics.line_height,
                "显示滚动后 IME 不得混算逻辑行"
            );
        });
    });
}






/// 非折行长行绘制与命中从稀疏检查点续扫，只物化可视窗口。
#[gpui::test]
fn long_line_paints_and_hits_via_bounded_display_checkpoints(cx: &mut TestAppContext) {
    init_editor_wrap(cx);
    let text = format!("{}END", "a".repeat(5_000));
    let window = cx.open_window(gpui::size(px(100.0), px(80.0)), |_, cx| {
        Host::new(&text, false, cx)
    });
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let view = window.update(cx, |host, _, _| host.view.clone()).unwrap();
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    view.update(cx, |view, cx| {
        view.move_line_boundary(true, false, cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.scroll_state_for_test().1) > 4_000,
        "前置：光标到行尾必须横向滚动到长行末段"
    );

    super::super::metrics::reset_grapheme_scan_steps();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let steps = super::super::metrics::grapheme_scan_steps();
    let painted = view.read_with(cx, |view, _| view.painted_lines_for_test());
    assert_eq!(painted.len(), 1);
    assert!(painted[0].ends_with("END"), "可见窗口必须覆盖行尾: {:?}", painted);
    assert!(painted[0].len() < 96, "不得物化不可见前缀: {} 字节", painted[0].len());
    assert!(steps <= 256, "单帧只允许扫描一个检查点窗口，实际 {steps}");

    super::super::metrics::reset_grapheme_scan_steps();
    let mut hit = None;
    view.update(cx, |view, _| {
        let metrics = view.metrics().unwrap();
        hit = view.byte_for_point(gpui::point(
            metrics.bounds.origin.x + metrics.cell_width * 0.5,
            metrics.bounds.origin.y + metrics.line_height * 0.5,
        ));
    });
    let hit = hit.expect("可见窗口内点击必须命中");
    assert!(hit > 4_000, "命中必须落在可视末段而非行首: {hit}");
    let hit_steps = super::super::metrics::grapheme_scan_steps();
    assert!(hit_steps <= 256, "命中测试不得超过检查点窗口: {hit_steps}");
}
