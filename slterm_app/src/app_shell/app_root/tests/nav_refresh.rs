//! Agent 历史刷新：加载/失败/截断状态、手动刷新、目录监听与扫描代次。

use super::*;
use crate::app_shell::app_root::agent_history::HistoryScanState;
use std::path::Path;

fn session_home(temp: &Path) -> std::path::PathBuf {
    let home = temp.join("home");
    std::fs::create_dir_all(home.join(".claude").join("projects").join("D--x")).unwrap();
    std::fs::create_dir_all(home.join(".codex").join("sessions")).unwrap();
    home
}

fn write_session(home: &Path, name: &str, title: &str, cwd: Option<&Path>) {
    let mut body = serde_json::json!({"type": "summary", "summary": title});
    if let Some(cwd) = cwd {
        body["cwd"] = serde_json::json!(cwd.to_str().unwrap());
    }
    std::fs::write(
        home.join(".claude")
            .join("projects")
            .join("D--x")
            .join(name),
        body.to_string() + "\n",
    )
    .unwrap();
}

fn pump(window: &mut VisualTestContext, cx: &TestAppContext) {
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(window);
}

fn history_state(
    view: &Entity<super::super::side_view::SideView>,
    cx: &TestAppContext,
) -> HistoryScanState {
    view.read_with(cx, |view, _| view.agent_history_scan_state_for_test())
}

/// 首次加载、失败重试与截断提示必须是三种独立状态。
#[gpui::test]
fn history_renders_loading_failure_retry_and_truncation_states(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    let view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    assert_eq!(history_state(&view, cx), HistoryScanState::Ready);
    assert!(window.debug_bounds("agent-history-empty").is_some());

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_begin_scan(cx));
    });
    draw_frame(&mut window);
    assert_eq!(history_state(&view, cx), HistoryScanState::Loading);
    assert!(
        window.debug_bounds("agent-history-loading").is_some(),
        "加载中必须显示加载态"
    );
    assert!(
        window.debug_bounds("agent-history-empty").is_none(),
        "加载中不得显示「没有历史会话」"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_history_fail_scan(cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-history-load-failed").is_some(),
        "扫描失败必须显示失败态"
    );
    assert!(
        window.debug_bounds("agent-history-retry").is_some(),
        "失败态必须提供显式重试"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_history_set_scan_result(Vec::new(), Vec::new(), true, cx)
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-history-truncated").is_some(),
        "截断必须显示提示"
    );
}

/// 真实扫描源不可读时必须进入失败态，而不是渲染「没有历史会话」空态。
#[gpui::test]
fn history_unreadable_source_enters_failed_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(home.join(".claude").join("projects"), b"not a directory").unwrap();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    let view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    assert_eq!(history_state(&view, cx), HistoryScanState::Failed);
    assert!(window.debug_bounds("agent-history-load-failed").is_some());
    assert!(window.debug_bounds("agent-history-retry").is_some());
    assert!(
        window.debug_bounds("agent-history-empty").is_none(),
        "扫描失败不得伪装为空历史"
    );
}

/// 头部刷新按钮与 F5 命令都开启新扫描代次。
#[gpui::test]
fn history_refresh_button_and_command_start_a_new_scan(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let unowned = temp.path().join("unowned");
    std::fs::create_dir_all(&unowned).unwrap();
    write_session(&home, "refresh.jsonl", "刷新目标", Some(&unowned));
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    let before = root.read_with(cx, |root, _| root.nav_history_generation);
    click_selector(&mut window, "agent-history-refresh");
    pump(&mut window, cx);
    let after_button = root.read_with(cx, |root, _| root.nav_history_generation);
    assert!(
        after_button > before,
        "刷新按钮必须开启新扫描: {before} -> {after_button}"
    );

    click_selector(&mut window, "agent-history-panel");
    window.simulate_keystrokes("f5");
    pump(&mut window, cx);
    let after_key = root.read_with(cx, |root, _| root.nav_history_generation);
    assert!(
        after_key > after_button,
        "F5 必须开启新扫描: {after_button} -> {after_key}"
    );
}

/// 历史视图可见时监听 CLI 会话目录，事件合并后触发后台重扫。
#[gpui::test]
fn history_watcher_refreshes_on_session_directory_events(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);

    let claude_projects =
        CanonicalPath::new(dunce::canonicalize(home.join(".claude").join("projects")).unwrap())
            .unwrap();
    let codex_sessions =
        CanonicalPath::new(dunce::canonicalize(home.join(".codex").join("sessions")).unwrap())
            .unwrap();
    root.read_with(cx, |root, _| {
        let visible = root.watcher_service.visible_roots();
        assert!(
            visible.iter().any(|path| path == &claude_projects),
            "Claude 会话目录必须登记监听: {visible:?}"
        );
        assert!(
            visible.iter().any(|path| path == &codex_sessions),
            "Codex 会话目录必须登记监听: {visible:?}"
        );
    });

    let before = root.read_with(cx, |root, _| root.nav_history_generation);
    root.read_with(cx, |root, _| {
        let watch = root.fs_watch.as_ref().expect("文件监听必须存在");
        watch.inject_dir_event_for_test(claude_projects.as_path().to_path_buf());
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_fs_watch(window, cx));
    });
    std::thread::sleep(std::time::Duration::from_millis(210));
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_fs_watch(window, cx));
    });
    pump(&mut window, cx);
    let after = root.read_with(cx, |root, _| root.nav_history_generation);
    assert!(
        after > before,
        "会话目录事件必须触发重扫: {before} -> {after}"
    );
}

/// 侧栏隐藏时暂停历史目录监听，重新可见恢复登记。
#[gpui::test]
fn history_watch_roots_follow_sidebar_visibility(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);

    let claude_projects =
        CanonicalPath::new(dunce::canonicalize(home.join(".claude").join("projects")).unwrap())
            .unwrap();
    assert!(
        root.read_with(cx, |root, _| {
            root.watcher_service
                .visible_roots()
                .contains(&claude_projects)
        }),
        "可见历史视图必须监听会话目录"
    );

    window.simulate_keystrokes("ctrl-shift-b");
    pump(&mut window, cx);
    assert!(
        !root.read_with(cx, |root, _| {
            root.watcher_service
                .visible_roots()
                .contains(&claude_projects)
        }),
        "侧栏隐藏必须暂停历史目录监听"
    );

    window.simulate_keystrokes("ctrl-shift-b");
    pump(&mut window, cx);
    assert!(
        root.read_with(cx, |root, _| {
            root.watcher_service
                .visible_roots()
                .contains(&claude_projects)
        }),
        "侧栏重新可见必须恢复历史目录监听"
    );
}

/// 项目快照变化只重建归属投影，不触发重扫。
#[gpui::test]
fn history_project_changes_rebuild_projection_without_rescan(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let project_a = temp.path().join("project-a");
    std::fs::create_dir_all(&project_a).unwrap();
    write_session(&home, "a.jsonl", "项目甲", Some(&project_a));
    let project_b = temp.path().join("project-b");
    std::fs::create_dir_all(&project_b).unwrap();

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    let before = root.read_with(cx, |root, _| root.nav_history_generation);

    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    pump(&mut window, cx);
    let after = root.read_with(cx, |root, _| root.nav_history_generation);
    assert_eq!(
        before, after,
        "项目快照变化不得触发历史重扫，只重建归属投影"
    );
    root.read_with(cx, |root, _| {
        assert!(
            root.agent_history.iter().any(|row| row.title == "项目甲"),
            "重扫不得丢失既有扫描事实"
        );
    });
}

/// 历史过滤无结果必须显示 typed 无匹配与清除动作，不复用「没有历史」。
#[gpui::test]
fn history_filter_no_match_shows_typed_empty_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    write_session(&home, "filter.jsonl", "过滤目标", None);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    let view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    assert!(
        window.debug_bounds("agent-history-row-0").is_some(),
        "扫描必须产生可见行"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_history_set_filter("zzz-no-match", cx)
        });
    });
    draw_frame(&mut window);
    assert!(
        view.read_with(cx, |view, _| view.agent_history_filter_input_for_test())
            .is_some(),
        "过滤输入必须存在"
    );
    assert!(
        window.debug_bounds("agent-history-filter-empty").is_some(),
        "过滤无结果必须显示 typed 无匹配"
    );
    assert!(
        window.debug_bounds("agent-history-filter-clear").is_some(),
        "无匹配必须提供清除动作"
    );
    assert!(
        window.debug_bounds("agent-history-empty").is_none(),
        "过滤无结果不得显示「没有历史会话」"
    );

    let clear = window.debug_bounds("agent-history-filter-clear").unwrap();
    window.simulate_click(clear.center(), Modifiers::default());
    pump(&mut window, cx);
    assert!(
        window.debug_bounds("agent-history-filter-empty").is_none(),
        "清除过滤后无匹配态消失"
    );
    assert!(
        window.debug_bounds("agent-history-row-0").is_some(),
        "清除过滤后行恢复"
    );
}

/// 相对时间节拍只在历史视图真实可见时生效。
#[gpui::test]
fn history_relative_time_tick_follows_visibility(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    assert!(
        root.read_with(cx, |root, _| root.agent_history_tick_visible()),
        "历史可见时节拍必须生效"
    );

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.toggle_sidebar(window, cx).unwrap();
        });
    });
    draw_frame(&mut window);
    assert!(
        !root.read_with(cx, |root, _| root.agent_history_tick_visible()),
        "侧栏隐藏时不得为历史视图重绘"
    );
}
