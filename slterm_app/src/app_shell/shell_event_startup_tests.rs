//! 启动与写线程组合的自动化证据。

use super::*;

/// 正常启动维护只对账 Journal，并保留上一运行事实供下次恢复读取。
#[test]
fn workspace_startup_runs_journal_only_maintenance() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .begin_run(
            "startup-clean-run",
            RunMarker {
                run_id: "run-startup-clean".into(),
                process_id: 1,
                process_created_at_ms: 1,
            },
        )
        .unwrap();
    store
        .save_project_snapshot(&project_snapshot("work"))
        .unwrap();
    store.mark_clean_shutdown("run-startup-clean").unwrap();
    drop(store);
    let (events, _event_rx) = mpsc::sync_channel(64);

    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();

    assert_eq!(
        runtime.previous_run().map(|run| run.clean_shutdown),
        Some(true)
    );
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

/// 静默托盘等待与环境快照预热都必须在进入 GPUI 前台前完成。
#[test]
fn startup_prepares_blocking_platform_inputs_before_gpui() {
    let source = include_str!("mod.rs");
    let run_start = source
        .find("application.run(move |cx|")
        .expect("启动链必须存在 application.run 闭包");
    let before = &source[..run_start];
    assert!(
        before.contains("let start_hidden = starts_hidden("),
        "静默判定必须在进入 GPUI 前完成"
    );
    assert!(
        before.contains("local_environment::warm_for_process_start();"),
        "环境快照必须在进入 GPUI 前预热"
    );
    let closure_end = source[run_start..]
        .find("// 窗口结束后先停管道服务")
        .map(|offset| run_start + offset)
        .expect("必须定位 application.run 闭包结束");
    let closure = &source[run_start..closure_end];
    assert!(
        !closure.contains("starts_hidden("),
        "GPUI 闭包内不得再做静默判定"
    );
    assert!(
        !closure.contains("wait_tray_available"),
        "GPUI 前台不得阻塞等待托盘"
    );
}
