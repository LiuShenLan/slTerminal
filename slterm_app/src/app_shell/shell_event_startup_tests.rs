//! 启动关闭事实的报告与写线程推进测试。

use super::*;

/// 启动报告经过唯一写线程推进已提交项目关闭，不等待前台。
#[test]
fn workspace_startup_advances_committed_project_close_through_writer() {
    const PROJECT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .begin_run(
            "startup-close-run",
            RunMarker {
                run_id: "run-startup-close".into(),
                process_id: 1,
                process_created_at_ms: 1,
            },
        )
        .unwrap();
    store
        .save_project_snapshot(&project_snapshot("work"))
        .unwrap();
    let epoch = store.metadata().unwrap().unwrap().store_epoch;
    drop(store);
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "INSERT INTO close_intents \
             (close_id, scope, project_id, store_epoch, commit_fingerprint, commit_status) \
             VALUES ('startup-close', 'project', ?1, ?2, zeroblob(32), 'pty_stopped')",
            rusqlite::params![PROJECT, epoch],
        )
        .unwrap();
    let (events, _event_rx) = mpsc::sync_channel(64);

    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();

    assert_eq!(
        runtime.startup_close_report(),
        CloseIntentReport {
            discard_before_commit: 0,
            auto_advance: 1,
            pending: 0,
        }
    );
    let receipt = runtime
        .client()
        .advance_startup_close_facts(crate::app_shell::app_root::workspace_view_state_registry())
        .unwrap();
    let outcome = receipt
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(outcome.advanced, 1, "{outcome:?}");
    assert_eq!(outcome.pending, 0, "{outcome:?}");
    let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    assert_eq!(
        raw.query_row(
            "SELECT commit_status FROM close_intents WHERE close_id = 'startup-close'",
            [],
            |row| row.get::<_, String>(0),
        )
        .unwrap(),
        "completed"
    );
    assert_eq!(
        raw.query_row(
            "SELECT COUNT(*) FROM projects WHERE project_id = ?1",
            [PROJECT],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}
