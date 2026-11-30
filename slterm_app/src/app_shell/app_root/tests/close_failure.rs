//! 未完成关闭事实的决定面与结构化关窗结果测试。

use super::close::flush_when_ready;
use super::project_close::remove_project;
use super::*;
use crate::app_shell::app_root::CloseRejectReason;
use crate::app_shell::app_root::close_failure::{CloseFailureMode, ForceExitPrompt};

#[gpui::test]
fn failed_project_cleanup_opens_close_failure_modal_and_postpone_suppresses_it(
    cx: &mut TestAppContext,
) {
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
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });

    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-failure-dialog").is_some(),
        "失败事实出现后必须打开决定面"
    );
    root.read_with(cx, |root, _| {
        assert!(root.close_failure.is_some());
        assert_eq!(root.close_failure_rows().len(), 1);
    });
    assert!(
        window.debug_bounds("close-failure-force").is_none(),
        "作用域关闭模式不得提供强制退出"
    );

    window
        .update(|window, cx| root.update(cx, |root, cx| root.postpone_close_failure(window, cx)))
        .unwrap();
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-failure-dialog").is_none());
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-failure-dialog").is_none(),
        "稍后处理对同一事实集合不得自动重开"
    );

    fault
        .execute_batch("DROP TRIGGER reject_project_cleanup")
        .unwrap();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
}

/// 进度遮罩可见时命令目录必须同步冻结，不能只挡指针。
#[gpui::test]
fn command_directory_freezes_while_close_progress_is_visible(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _cx| root.close_in_progress = true);
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-progress").is_some());

    let result = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                crate::app_shell::app_root::command_registry::CommandId::FocusNextPanel,
                crate::app_shell::app_root::command_registry::CommandSource::Keyboard,
                crate::app_shell::app_root::command_registry::CommandTarget::Focused,
                None,
                window,
                cx,
            )
        })
    });
    assert!(
        matches!(result, Err(AppRootError::Closing)),
        "关闭进度期间键盘命令必须被冻结"
    );

    // 失败决定面优先于进度；其重试/稍后入口直接走方法，不受命令目录冻结影响。
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-progress").is_none());
}

#[gpui::test]
fn close_progress_blocks_interaction_but_yields_to_the_failure_modal(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _cx| root.close_in_progress = true);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-progress").is_some(),
        "关闭在途时必须显示阻塞进度"
    );

    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-progress").is_none(),
        "失败决定面优先，不得叠加关闭进度"
    );
    assert!(window.debug_bounds("close-failure-dialog").is_some());
}

#[gpui::test]
fn close_rejections_dedupe_by_typed_reason_not_text(cx: &mut TestAppContext) {
    let (root, mut _window, _state) = open_root(cx);
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.notify_close_rejected(CloseRejectReason::InProgress, cx);
        root.notify_close_rejected(CloseRejectReason::InProgress, cx);
    });
    assert_eq!(
        crate::notify::drain_in_app_notices().len(),
        1,
        "同一 typed 原因 2 秒内只提示一次"
    );
    root.update(cx, |root, cx| {
        root.notify_close_rejected(CloseRejectReason::InFlightWork, cx);
    });
    assert_eq!(
        crate::notify::drain_in_app_notices().len(),
        1,
        "不同原因不得互相吞掉"
    );
}

#[gpui::test]
fn force_exit_archives_workspace_clears_close_facts_and_keeps_unclean_run(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    draw_frame(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.project_writer.is_some()),
        "强制退出测试必须使用真实写线程"
    );

    assert!(
        window.debug_bounds("close-failure-force").is_some(),
        "应用关闭模式必须提供显式强制退出入口"
    );
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    assert_eq!(
        root.read_with(cx, |root, _| root.force_exit_prompt),
        ForceExitPrompt::Archiving,
        "强制退出必须先进入归档阶段"
    );
    window.run_until_parked();

    let archive_dir = paths.local_root().join("recovery-abandon");
    assert!(
        std::fs::read_dir(&archive_dir).unwrap().next().is_some(),
        "强制退出必须留下整库归档"
    );
    let observer = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    let unfinished: i64 = observer
        .query_row(
            "SELECT COUNT(*) FROM close_intents WHERE commit_status != 'completed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unfinished, 0, "归档成功后必须清理未完成关闭事实");
    let clean: i64 = observer
        .query_row("SELECT clean_shutdown FROM workspace_meta", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(clean, 0, "强制退出不得提交正常退出事实");
    drop(observer);
    let _ = runtime.shutdown(ControlPlaneCleanup::Succeeded);
}

#[gpui::test]
fn application_close_with_unfinished_facts_returns_typed_rejection_and_application_modal(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_completed BEFORE UPDATE OF commit_status ON close_intents \
             WHEN NEW.commit_status = 'completed' \
             BEGIN SELECT RAISE(ABORT, 'injected completion failure'); END;",
        )
        .unwrap();
    let accepted = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.close_terminal(terminal_id(TERMINAL_A), window, cx)
        })
    });
    assert!(accepted.is_ok());
    window.run_until_parked();

    let result =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));

    assert_eq!(
        result,
        CloseRequestResult::Rejected(CloseRejectReason::UnfinishedCloseFacts)
    );
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.close_failure.as_ref().map(|modal| modal.mode),
            Some(super::super::close_failure::CloseFailureMode::Application)
        );
    });

    // 真实失败事实在场时复核分支顺序：挂起/进行中先于失败事实。
    use crate::app_shell::app_root::application_close::ApplicationCloseStart;
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let decisions = std::collections::BTreeMap::new();
            root.pending_application_close = Some(window.window_handle());
            assert_eq!(
                root.start_application_close_with_decisions(decisions.clone(), true, window, cx)
                    .unwrap(),
                ApplicationCloseStart::Deferred,
                "挂起退出必须先于失败事实返回延后"
            );
            assert_eq!(
                root.start_application_close_with_decisions(decisions.clone(), false, window, cx)
                    .unwrap(),
                ApplicationCloseStart::Rejected(CloseRejectReason::InProgress),
                "非交互路径遇到挂起退出必须明确拒绝"
            );
            root.pending_application_close = None;
            root.close_in_progress = true;
            assert_eq!(
                root.start_application_close_with_decisions(decisions.clone(), true, window, cx)
                    .unwrap(),
                ApplicationCloseStart::Rejected(CloseRejectReason::InProgress),
                "关闭进行中必须先于失败事实拒绝"
            );
            root.close_in_progress = false;
            assert_eq!(
                root.start_application_close_with_decisions(decisions, true, window, cx)
                    .unwrap(),
                ApplicationCloseStart::Rejected(CloseRejectReason::UnfinishedCloseFacts),
                "无在途状态时才由失败事实接管"
            );
        });
    });
    fault
        .execute_batch("DROP TRIGGER reject_close_completed")
        .unwrap();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
}
