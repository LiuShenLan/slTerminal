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
    let project_id = slterm_workspace::ProjectId::from_str(PROJECT).unwrap();
    let intent = crate::persistence::close::PersistedCloseIntent {
        save_completed: false,
        close_id: "startup-close".into(),
        scope: slterm_workspace::CloseScope::Project { project_id },
        store_epoch: epoch.clone(),
        intent: slterm_workspace::CloseIntent::new(Vec::new(), [0; 32]).unwrap(),
        commit_status: crate::persistence::close::CloseCommitStatus::Collected,
    };
    store.register_close_intent(&intent).unwrap();
    let fingerprint = *intent.intent.fingerprint();
    store
        .advance_close_intent(
            "startup-close",
            crate::persistence::close::CloseCommitStatus::Collected,
            crate::persistence::close::CloseCommitStatus::StateCommitted,
            &fingerprint,
            &epoch,
        )
        .unwrap();
    store
        .advance_close_intent(
            "startup-close",
            crate::persistence::close::CloseCommitStatus::StateCommitted,
            crate::persistence::close::CloseCommitStatus::PtyStopped,
            &fingerprint,
            &epoch,
        )
        .unwrap();
    drop(store);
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
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(
        store
            .load_close_intent("startup-close")
            .unwrap()
            .unwrap()
            .commit_status,
        crate::persistence::close::CloseCommitStatus::Completed
    );
    assert!(
        store
            .load_project_snapshot()
            .unwrap()
            .registry()
            .project(project_id)
            .is_none()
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
