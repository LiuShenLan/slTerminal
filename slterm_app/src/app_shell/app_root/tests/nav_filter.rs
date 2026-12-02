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
