//! 导航过滤：只改展示与命中，活动行在激活与过滤变化后滚入可见。

use super::*;

fn nav_view(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::Nav).cloned().unwrap()
    })
}

fn set_nav_filter(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    query: &str,
) {
    let view = nav_view(root, cx);
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter(query.to_owned(), cx));
    });
    draw_frame(window);
}

fn assert_row_visible(window: &mut VisualTestContext, index: usize) {
    let list = window.debug_bounds("nav-list").expect("导航列表必须渲染");
    let row = window
        .debug_bounds(Box::leak(format!("nav-project-{index}").into_boxed_str()))
        .expect("目标行必须渲染");
    assert!(
        row.top() >= list.top() - gpui::px(1.0) && row.bottom() <= list.bottom() + gpui::px(1.0),
        "活动行必须滚入可见: row={row:?} list={list:?}"
    );
}

/// Escape 先清过滤，不关闭导航视图；无查询时才取消重命名。
#[gpui::test]
fn nav_escape_clears_query_without_closing_view(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    super::nav::open_nav(&root, &mut window, cx);
    let view = nav_view(&root, cx);
    set_nav_filter(&root, &mut window, cx, "bet");
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert_eq!(
        view.read_with(cx, |view, _| view.nav_filter_query().map(str::to_owned)),
        Some(String::new()),
        "Escape 必须清空过滤查询"
    );
    assert!(
        window.debug_bounds("nav-list").is_some(),
        "清空过滤不得关闭导航视图"
    );
}

/// 关闭检点写入滚动；下次构造从同一状态恢复偏移。
#[gpui::test]
fn nav_restores_persisted_scroll(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths =
        slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let writer =
        crate::persistence::workspace_writer::WorkspaceWriter::start(paths.clone()).unwrap();
    let registry = super::super::workspace_view_state_registry();
    let key = slterm_workspace::ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let state = slterm_workspace::ViewState::new(
        &key,
        serde_json::json!({"projects": [], "scroll": 42.0}),
        &registry,
    )
    .unwrap();
    writer.save_view_state(&key, &state).unwrap();
    writer.flush().unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));

    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    for index in 0..60 {
        let id = uuid::Uuid::now_v7().to_string();
        add_project(
            &root,
            &mut window,
            Box::leak(id.into_boxed_str()),
            Box::leak(format!("D:/work/P{index:02}").into_boxed_str()),
        );
    }
    super::nav::open_nav(&root, &mut window, cx);
    let view = nav_view(&root, cx);
    for _ in 0..6 {
        draw_frame(&mut window);
    }
    let offset = view.read_with(cx, |view, _| {
        view.nav_scroll_handle()
            .map(|handle| -f32::from(handle.offset().y))
    });
    assert!(
        offset.is_some_and(|offset| offset >= 30.0),
        "导航必须恢复持久滚动: {offset:?}"
    );
}

#[gpui::test]
fn nav_filter_hides_non_matching_rows_and_shows_a_typed_empty_state(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    add_project(&root, &mut window, PROJECT_C, "D:/work/Gamma");
    super::nav::open_nav(&root, &mut window, cx);
    let view = nav_view(&root, cx);
    assert!(
        view.read_with(cx, |view, _| view.nav_filter_input())
            .is_some(),
        "导航头部必须创建过滤输入"
    );
    assert!(window.debug_bounds("nav-filter").is_some());

    set_nav_filter(&root, &mut window, cx, "bet");
    let view = nav_view(&root, cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.nav_filter_query().map(str::to_owned)),
        Some("bet".to_owned())
    );
    assert!(window.debug_bounds("nav-filter").is_some());
    assert!(
        window.debug_bounds("nav-project-0").is_some(),
        "必须保留匹配行"
    );
    assert!(
        window.debug_bounds("nav-project-1").is_none(),
        "不得渲染被过滤行"
    );

    set_nav_filter(&root, &mut window, cx, "zzz");
    assert!(
        window.debug_bounds("nav-filter-empty").is_some(),
        "无结果必须显示 typed 空态"
    );
    assert!(window.debug_bounds("nav-project-0").is_none());
    assert!(
        window.debug_bounds("nav-filter-clear").is_some(),
        "无匹配必须提供清除动作"
    );
    let clear = window.debug_bounds("nav-filter-clear").unwrap();
    window.simulate_click(clear.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-filter-empty").is_none(),
        "清除过滤后行必须恢复"
    );

    set_nav_filter(&root, &mut window, cx, "");
    for index in 0..3 {
        assert!(
            window
                .debug_bounds(Box::leak(format!("nav-project-{index}").into_boxed_str()))
                .is_some(),
            "清空过滤必须恢复全部项目"
        );
    }
}

#[gpui::test]
fn activating_and_filtering_scroll_the_active_nav_row_into_view(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    let mut last = (String::new(), String::new());
    for index in 0..40 {
        let id = uuid::Uuid::now_v7().to_string();
        let path = format!("D:/work/Project{index:02}");
        add_project(&root, &mut window, &id, &path);
        last = (id, path);
    }
    super::nav::open_nav(&root, &mut window, cx);

    let last_id = slterm_workspace::ProjectId::from_str(&last.0).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.activate_project(last_id, window, cx).unwrap();
        });
    });
    draw_frame(&mut window);
    draw_frame(&mut window);
    assert_row_visible(&mut window, 39);

    let view = nav_view(&root, cx);
    let scroll = view
        .read_with(cx, |view, _| view.nav_scroll_handle())
        .unwrap();
    scroll.set_offset(gpui::point(gpui::px(0.0), gpui::px(0.0)));
    draw_frame(&mut window);

    set_nav_filter(&root, &mut window, cx, "project");
    draw_frame(&mut window);
    assert_row_visible(&mut window, 39);
}
