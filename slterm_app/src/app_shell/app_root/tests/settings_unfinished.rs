//! 设置「未完成操作」区：失败关闭事实与损坏侧栏状态的重置。

use super::close::flush_when_ready;
use super::project_close::remove_project;
use super::settings_pages::{focus_workspace, open_settings};
use super::*;
use slterm_workspace::{ViewKey, ViewState};

fn click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window.debug_bounds(selector).unwrap();
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

fn scroll_application_to_bottom(window: &mut VisualTestContext) {
    let page = window.debug_bounds("settings-page-content").unwrap();
    window.simulate_event(gpui::ScrollWheelEvent {
        position: page.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-4000.0))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    draw_frame(window);
}

#[gpui::test]
fn settings_unfinished_lists_failed_project_close_and_retry_clears_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    new_terminal(&root, &mut window, PROJECT_B, GROUP_B, TERMINAL_B);
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER reject_project_cleanup BEFORE DELETE ON projects \
             WHEN OLD.project_id = '{PROJECT_B}' \
             BEGIN SELECT RAISE(ABORT, 'injected project cleanup failure'); END;"
        ))
        .unwrap();
    assert!(remove_project(&root, &mut window, PROJECT_B).is_ok());
    window.run_until_parked();
    flush_when_ready(&runtime.client());
    assert!(root.read_with(cx, |root, _| root.close_failure_rows().len()) == 1);

    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    click(&mut window, "settings-page-application");
    scroll_application_to_bottom(&mut window);
    assert!(
        window.debug_bounds("settings-unfinished-row-0").is_some(),
        "未完成关闭事实必须常驻设置区"
    );
    assert!(
        window.debug_bounds("settings-unfinished-retry-0").is_some(),
        "失败行必须提供显式重试"
    );

    fault
        .execute_batch("DROP TRIGGER reject_project_cleanup")
        .unwrap();
    click(&mut window, "settings-unfinished-retry-0");
    window.run_until_parked();
    flush_when_ready(&runtime.client());
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| root.close_failure_rows().is_empty()));
    assert!(
        window.debug_bounds("settings-unfinished").is_none(),
        "全部成功后区域必须隐藏"
    );
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

#[gpui::test]
fn settings_unfinished_damaged_side_view_reset_requires_confirmation_and_deletes_record(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let registry = super::super::side_view::workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    {
        let mut store = crate::persistence::workspace::WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &key,
                &ViewState::new(
                    &key,
                    serde_json::json!({"projects": [], "scroll": 0.0}),
                    &registry,
                )
                .unwrap(),
            )
            .unwrap();
    }
    let corrupt = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    corrupt
        .execute("UPDATE view_states SET state_json = 'corrupt'", [])
        .unwrap();
    drop(corrupt);

    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    click(&mut window, "settings-page-application");
    scroll_application_to_bottom(&mut window);
    assert!(
        window
            .debug_bounds("settings-unfinished-damaged-nav")
            .is_some(),
        "损坏侧栏记录必须进入未完成操作区"
    );

    click(&mut window, "settings-unfinished-reset-nav");
    assert!(
        window
            .debug_bounds("settings-unfinished-reset-confirm-nav")
            .is_some(),
        "第一次点击只进入确认态"
    );
    assert!(query_view_state_count(&paths) == 1);
    click(&mut window, "settings-unfinished-reset-confirm-nav");
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(query_view_state_count(&paths) == 0);
    assert!(
        root.read_with(cx, |root, _| root.damaged_side_view_ids().is_empty()),
        "删除回执成功后写屏障与损坏列表必须同时清理"
    );
    assert!(
        window
            .debug_bounds("settings-unfinished-damaged-nav")
            .is_none()
    );
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

fn query_view_state_count(paths: &AppPaths) -> i64 {
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .query_row("SELECT COUNT(*) FROM view_states", [], |row| row.get(0))
        .unwrap()
}
