//! 历史选中收敛：过滤隐藏即清空，键盘只在当前可见行间移动。

use super::*;
use crate::app_shell::app_root::agent_history::{AgentHistoryEntry, HistoryEntryGroup};

fn history_entry(index: usize, title: &str, cwd: &str) -> AgentHistoryEntry {
    AgentHistoryEntry {
        row: crate::app_shell::app_root::agent_history::AgentHistoryRow {
            title: title.to_owned(),
            kind: crate::ai_agents::AgentKind::Claude,
            session_id: format!("session-{index}"),
            cwd: Some(CanonicalPath::new(cwd).unwrap()),
            group_root: Some(CanonicalPath::new("D:/work/a").unwrap()),
            resume: Some(format!("claude --resume session-{index}")),
            modified: std::time::SystemTime::UNIX_EPOCH,
            source_path: std::path::PathBuf::from(format!("C:/sessions/{index}.jsonl")),
        },
        group: HistoryEntryGroup::Project {
            id: project_id(PROJECT_A),
            name: "A".to_owned(),
            root: CanonicalPath::new("D:/work/a").unwrap(),
        },
    }
}

fn set_history_rows(
    view: &Entity<super::super::side_view::SideView>,
    rows: Vec<AgentHistoryEntry>,
    window: &mut VisualTestContext,
) {
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_history_set_scan_result(rows, vec![project_id(PROJECT_A)], false, cx);
        });
    });
    draw_frame(window);
}

fn selected(
    view: &Entity<super::super::side_view::SideView>,
    cx: &TestAppContext,
) -> Option<String> {
    view.read_with(cx, |view, _| {
        view.agent_history_selected_for_test()
            .map(|path| path.to_string_lossy().into_owned())
    })
}

#[gpui::test]
fn filtering_out_the_selected_row_clears_selection_and_enter_is_inert(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    set_history_rows(
        &view,
        vec![
            history_entry(0, "Alpha", "D:/work/a"),
            history_entry(1, "Beta", "D:/work/a"),
        ],
        &mut window,
    );
    let first = window
        .debug_bounds("agent-history-row-0")
        .expect("历史行必须渲染");
    window.simulate_click(first.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        selected(&view, cx).is_some_and(|path| path.ends_with("0.jsonl")),
        "单击必须选中目标行"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_set_filter("beta", cx));
    });
    draw_frame(&mut window);
    assert_eq!(selected(&view, cx), None, "过滤隐藏选中行后必须清空选中");
    let terminals_before = root.read_with(cx, |root, _| root.snapshot().terminals().count());
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        terminals_before,
        "Enter 不得恢复已隐藏的旧选中项"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_set_filter("", cx));
    });
    draw_frame(&mut window);
    assert_eq!(selected(&view, cx), None, "过滤恢复后选中不得回指旧隐藏行");
}

#[gpui::test]
fn arrow_keys_move_selection_across_rendered_rows_and_scroll_into_view(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    let rows = (0..30)
        .map(|index| history_entry(index, &format!("Session {index}"), "D:/work/a"))
        .collect::<Vec<_>>();
    set_history_rows(&view, rows, &mut window);

    let first = window
        .debug_bounds("agent-history-row-0")
        .expect("首行必须渲染");
    window.simulate_click(first.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(selected(&view, cx).is_some());

    window.simulate_keystrokes("down");
    draw_frame(&mut window);
    assert!(
        selected(&view, cx).is_some_and(|path| path.ends_with("1.jsonl")),
        "方向键必须移动到下一可见行"
    );

    window.simulate_keystrokes("end");
    draw_frame(&mut window);
    draw_frame(&mut window);
    assert!(
        selected(&view, cx).is_some_and(|path| path.ends_with("29.jsonl")),
        "End 必须选中最后可见行"
    );
    let list = window
        .debug_bounds("agent-history-list")
        .expect("历史列表必须渲染");
    let last = window
        .debug_bounds("agent-history-row-29")
        .expect("末行必须渲染");
    assert!(
        last.top() >= list.top() - gpui::px(1.0) && last.bottom() <= list.bottom() + gpui::px(1.0),
        "选中行必须滚入可见: row={last:?} list={list:?}"
    );

    window.simulate_keystrokes("home");
    draw_frame(&mut window);
    assert!(
        selected(&view, cx).is_some_and(|path| path.ends_with("0.jsonl")),
        "Home 必须回到首行"
    );

    window.simulate_keystrokes("pagedown");
    draw_frame(&mut window);
    assert!(
        selected(&view, cx).is_some_and(|path| !path.ends_with("0.jsonl")),
        "PageDown 必须按页移动选中"
    );
}

/// Agent History 分组标题使用 chevron 图标替代文本折叠箭头。
#[gpui::test]
fn history_group_headers_render_chevron_icons(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    set_history_rows(
        &view,
        vec![history_entry(0, "Alpha", "D:/work/a")],
        &mut window,
    );
    let selector = Box::leak(
        format!("agent-history-group-{}-chevron", project_id(PROJECT_A)).into_boxed_str(),
    );
    assert!(
        window.debug_bounds(selector).is_some(),
        "分组标题必须渲染 chevron 图标"
    );
    let label =
        Box::leak(format!("agent-history-group-{}-label", project_id(PROJECT_A)).into_boxed_str());
    assert!(window.debug_bounds(label).is_some());
}

/// 折叠分组隐藏选中行后立即清空选中，键盘动作不得作用于隐藏行。
#[gpui::test]
fn collapsing_selected_group_clears_selection_and_actions_are_inert(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    set_history_rows(
        &view,
        vec![
            history_entry(0, "Alpha", "D:/work/a"),
            history_entry(1, "Beta", "D:/work/a"),
        ],
        &mut window,
    );
    let first = window
        .debug_bounds("agent-history-row-0")
        .expect("历史行必须渲染");
    window.simulate_click(first.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(selected(&view, cx).is_some(), "单击必须选中行");

    let header_selector: &'static str =
        Box::leak(format!("agent-history-group-{}", project_id(PROJECT_A)).into_boxed_str());
    let header = window
        .debug_bounds(header_selector)
        .expect("项目分组标题必须渲染");
    window.simulate_click(header.center(), Modifiers::default());
    draw_frame(&mut window);
    assert_eq!(
        selected(&view, cx),
        None,
        "折叠分组隐藏选中行后必须清空选中"
    );
    assert!(
        window.debug_bounds("agent-history-row-0").is_none(),
        "折叠分组后行不得渲染"
    );
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    let terminals_before = root.read_with(cx, |root, _| root.snapshot().terminals().count());
    window.simulate_keystrokes("enter");
    window.simulate_keystrokes("delete");
    window.simulate_keystrokes("shift-f10");
    draw_frame(&mut window);
    window.run_until_parked();
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        terminals_before,
        "Enter 不得恢复折叠分组内的旧选中项"
    );
    assert!(
        window.debug_bounds("nav-history-delete-confirm").is_none(),
        "Delete 不得作用于隐藏选中项"
    );
    assert!(
        window.debug_bounds("nav-history-menu").is_none(),
        "Shift+F10 不得作用于隐藏选中项"
    );
}

/// 删除后的相邻重选按当前过滤可见行计数，陈旧行只按来源路径移除。
#[gpui::test]
fn delete_reselect_uses_visible_rows_under_filter(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    set_history_rows(
        &view,
        vec![
            history_entry(0, "Hidden", "D:/work/a"),
            history_entry(1, "Keep A", "D:/work/a"),
            history_entry(2, "Keep B", "D:/work/a"),
        ],
        &mut window,
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_set_filter("keep", cx));
    });
    draw_frame(&mut window);
    // 删除 Keep A（可见位置 0）后剩余可见行为 [Keep B]。
    set_history_rows(
        &view,
        vec![
            history_entry(0, "Hidden", "D:/work/a"),
            history_entry(2, "Keep B", "D:/work/a"),
        ],
        &mut window,
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_select_after_delete(0, cx));
    });
    draw_frame(&mut window);
    assert_eq!(
        selected(&view, cx).as_deref(),
        Some("C:/sessions/2.jsonl"),
        "重选必须取过滤后可见的相邻行而非原始行号"
    );
    // 剩余可见行不足时取末行。
    set_history_rows(
        &view,
        vec![
            history_entry(0, "Hidden", "D:/work/a"),
            history_entry(1, "Keep A", "D:/work/a"),
        ],
        &mut window,
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_select_after_delete(1, cx));
    });
    draw_frame(&mut window);
    assert_eq!(
        selected(&view, cx).as_deref(),
        Some("C:/sessions/1.jsonl"),
        "越界可见位置必须收敛到最后一可见行"
    );
    // 无可选可见行清空。
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_set_filter("zzz", cx));
    });
    draw_frame(&mut window);
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_select_after_delete(0, cx));
    });
    draw_frame(&mut window);
    assert_eq!(selected(&view, cx), None, "空可见行必须清空选中");
}
