// 不变量回归：组合/拖拽选区、缩进重定位、ViewState 写盘、折叠互斥、Diff 投影、
// 语法着色布局键、括号缓存、元数据镜像、行号与长行可见窗口。

/// 原样 IME 组合开始也取消在途拖拽；组合期间系统选区回写被拒绝。
#[gpui::test]
fn unchanged_ime_mark_cancels_drag_and_composition_blocks_system_selection(
    cx: &mut TestAppContext,
) {
    let (host, mut visual) = capabilities_window(cx, "abc", false, None);
    visual.run_until_parked();
    draw_capabilities_frame(&mut visual);
    let view = capabilities_view(&host, cx);
    let metrics = view.read_with(cx, |view, _| view.metrics().unwrap());
    visual.simulate_mouse_down(
        gpui::point(
            metrics.bounds.origin.x + metrics.cell_width,
            metrics.bounds.origin.y,
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_move(
        gpui::point(
            metrics.bounds.origin.x + metrics.cell_width * 2.0,
            metrics.bounds.origin.y,
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.scroll_state_for_test().3),
        1..2
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.mouse_anchor_for_test()),
        Some(1)
    );

    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                view,
                None,
                "b",
                None,
                window,
                cx,
            );
            assert_eq!(view.mouse_anchor_for_test(), None, "原样 IME 也必须取消拖拽");
            assert_eq!(view.marked_text_range(window, cx), Some(1..2));
            assert_eq!(view.scroll_state_for_test().3, 2..2);
            view.set_selected_text_range(0..0, window, cx);
            assert_eq!(
                view.selected_text_range(false, window, cx).unwrap().range,
                2..2,
                "组合期间系统选区回写不得改变选区"
            );
            assert_eq!(view.marked_text_range(window, cx), Some(1..2));
        });
    });
    visual.simulate_mouse_move(
        gpui::point(
            metrics.bounds.origin.x + metrics.cell_width * 3.0,
            metrics.bounds.origin.y,
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.scroll_state_for_test().3),
        2..2,
        "旧拖拽锚点不得在 IME 后恢复拖选"
    );
}


/// 缩进/反缩进按真实文本编辑重定位光标与选区。
#[gpui::test]
fn indent_and_outdent_rebase_caret_and_selection(cx: &mut TestAppContext) {
    let (host, _visual) = capabilities_window(cx, "abc", false, None);
    let view = capabilities_view(&host, cx);
    view.update(cx, |view, cx| {
        view.selection = TextSelection { anchor: 3, head: 3 };
        view.indent(false, cx);
    });
    assert_eq!(host.read_with(cx, |host, _| host.text()), "    abc");
    assert_eq!(view.read_with(cx, |view, _| view.scroll_state_for_test().3), 7..7);
    view.update(cx, |view, cx| view.indent(true, cx));
    assert_eq!(host.read_with(cx, |host, _| host.text()), "abc");
    assert_eq!(view.read_with(cx, |view, _| view.scroll_state_for_test().3), 3..3);

    let (outdent, _visual) = capabilities_window(cx, "  abc def", false, None);
    let outdent_view = capabilities_view(&outdent, cx);
    outdent_view.update(cx, |view, cx| {
        view.selection = TextSelection { anchor: 2, head: 5 };
        view.indent(true, cx);
    });
    assert_eq!(outdent.read_with(cx, |host, _| host.text()), "abc def");
    assert_eq!(
        outdent_view.read_with(cx, |view, _| view.scroll_state_for_test().3),
        0..3,
        "选区必须随被删除的缩进整体位移"
    );
}




/// Diff 占位存在时语法折叠同时禁用隐藏、标记与切换入口。
#[gpui::test]
fn diff_placeholders_disable_syntax_fold_markers_and_toggles(cx: &mut TestAppContext) {
    let source = "fn main() {\n    let value = 1;\n    println!(value);\n}\n";
    let (host, mut visual) = capabilities_window(cx, source, false, Some(LanguageId::Rust));
    let view = capabilities_view(&host, cx);
    view.update(cx, |view, _| view.set_line_numbers_for_test(true));
    visual.run_until_parked();
    sync_fold_regions(&host, cx, &mut visual);
    draw_capabilities_frame(&mut visual);
    view.update(cx, |view, cx| view.toggle_fold_for_test(0, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.fold_state_for_test().1),
        vec![0]
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.hidden_row_count_for_test()),
        3
    );
    draw_capabilities_frame(&mut visual);
    assert!(
        view.read_with(cx, |view, _| view.painted_fold_markers_for_test())
            .contains(&(0, true)),
        "普通模式折叠必须有标记"
    );

    view.update(cx, |view, cx| view.set_diff_placeholders(vec![(0, 1)], cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.hidden_row_count_for_test()),
        0,
        "占位互斥时折叠不得隐藏正文行"
    );
    view.update(cx, |view, cx| view.toggle_fold_for_test(0, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.fold_state_for_test().1),
        vec![0],
        "占位互斥时切换入口必须禁用"
    );
    draw_capabilities_frame(&mut visual);
    assert!(
        view.read_with(cx, |view, _| view.painted_fold_markers_for_test())
            .is_empty(),
        "占位互斥时不得绘制折叠标记"
    );

    view.update(cx, |view, cx| view.set_diff_placeholders(Vec::new(), cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.hidden_row_count_for_test()),
        3,
        "占位移除后折叠恢复同一事实"
    );
    draw_capabilities_frame(&mut visual);
    assert!(
        view.read_with(cx, |view, _| view.painted_fold_markers_for_test())
            .contains(&(0, true))
    );
}

/// 正文变化后 Diff 投影随行数与折叠区间重建，装饰立即清空。
#[gpui::test]
#[allow(clippy::single_range_in_vec_init)] // 单元素词级/折叠区间就是被测语义。
fn diff_projection_rebuilds_and_decorations_clear_after_edit(cx: &mut TestAppContext) {
    let (host, mut visual) = capabilities_window(cx, "a\nb", false, None);
    let view = capabilities_view(&host, cx);
    view.update(cx, |view, cx| {
        view.set_diff_placeholders(vec![(0, 1)], cx);
        view.set_diff_decorations(
            vec![super::super::DiffLineDecoration {
                line: 1,
                kind: super::super::DiffLineKind::Modified,
                inline: vec![2..3],
            }],
            cx,
        );
    });
    draw_capabilities_frame(&mut visual);
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_count_for_test()),
        Some(3)
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.painted_diff_quads_for_test()),
        (1, 1, 1),
        "前置：三层装饰真实提交"
    );

    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            let end = view.text.len();
            view.selection = TextSelection { anchor: end, head: end };
            gpui::EntityInputHandler::replace_text_in_range(view, None, "\nc", window, cx);
        });
    });
    assert_eq!(host.read_with(cx, |host, _| host.text()), "a\nb\nc");
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_count_for_test()),
        Some(4),
        "正文行数变化必须重建投影"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_of_raw_for_test(2)),
        Some(3)
    );
    assert!(
        view.read_with(cx, |view, _| view.diff_decorations_for_test())
            .is_empty(),
        "正文变化后装饰必须立即清空"
    );
    draw_capabilities_frame(&mut visual);
    assert_eq!(
        view.read_with(cx, |view, _| view.painted_diff_quads_for_test()),
        (0, 0, 0),
        "清空后旧装饰不得再提交绘制"
    );

    view.update(cx, |view, cx| view.set_diff_collapsed_ranges(vec![1..2], cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_count_for_test()),
        Some(3)
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_of_raw_for_test(1)),
        None
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.visual_row_of_raw_for_test(2)),
        Some(2)
    );
}

/// 同文本不同语法上下文的两行必须分别 shaping，不得复用错误颜色。
#[gpui::test]
fn same_text_with_different_syntax_context_shapes_distinct_colors(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let (muted, foreground) = cx.update(|cx| {
        (
            cx.theme().colors.muted_foreground,
            cx.theme().colors.foreground,
        )
    });
    let window = cx.add_window(|_, cx| Host::new_rust("/*\nabc\n*/\nabc\n", cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let view = window.update(cx, |host, _, _| host.view.clone()).unwrap();

    let mut ready = false;
    for _ in 0..120 {
        std::thread::sleep(Duration::from_millis(1));
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
        visual.refresh().unwrap();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        if view.read_with(cx, |view, _| view.syntax_is_current_for_test()) {
            ready = true;
            break;
        }
    }
    assert!(ready, "Rust 语法树必须就绪");
    window
        .update(cx, |host, _, cx| {
            host.view.update(cx, |view, _| {
                view.painted_syntax.borrow_mut().clear();
                *view.layout_cache.borrow_mut() = super::LayoutCache::default();
            });
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let painted = window
        .update(cx, |host, _, cx| host.view.read(cx).painted_syntax.clone())
        .unwrap();
    let has_line_color = |line: usize, color: gpui::Hsla| {
        painted.borrow().iter().any(|(index, runs)| {
            *index == line
                && runs
                    .iter()
                    .scan(0usize, |start, run| {
                        let actual = *start..*start + run.len;
                        *start += run.len;
                        Some((actual, run.color))
                    })
                    .any(|(actual, actual_color)| actual == (0..3) && actual_color == color)
        })
    };
    assert!(has_line_color(1, muted), "注释内 abc 必须着 muted: {:?}", painted.borrow().iter().map(|(l,r)| (*l, r.iter().map(|x| (x.len,x.color)).collect::<Vec<_>>())).collect::<Vec<_>>());
    assert!(
        has_line_color(3, foreground),
        "代码 abc 必须独立着前景色，不得复用注释行缓存"
    );
}



/// 非折行水平滚动时行号仍对首个（唯一）可见段发射。
#[gpui::test]
fn line_numbers_survive_horizontal_scroll(cx: &mut TestAppContext) {
    let (host, mut visual) = capabilities_window(cx, "abcdefghij", false, None);
    let view = capabilities_view(&host, cx);
    view.update(cx, |view, cx| {
        view.set_line_numbers_for_test(true);
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(28.0), px(20.0)),
        };
        *view.layout.borrow_mut() = Some(LayoutMetrics {
            bounds,
            cell_width: px(8.0),
            line_height: px(20.0),
        });
        view.move_line_boundary(true, false, cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.scroll_state_for_test().1) > 0,
        "前置：行尾必须产生水平滚动"
    );
    draw_capabilities_frame(&mut visual);
    assert_eq!(
        view.read_with(cx, |view, _| view.painted_line_numbers_for_test()),
        vec![(0, 1)],
        "水平滚动不得抑制行号"
    );
}

