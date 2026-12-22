//! 未完成关闭事实的决定面与结构化关窗结果测试。

use super::close::flush_when_ready;
use super::project_support::remove_project;
use super::*;
use crate::app_shell::app_root::CloseRejectReason;
use crate::app_shell::app_root::close_failure::CloseFailureMode;
use std::time::Instant;

#[gpui::test]
fn failed_project_cleanup_opens_close_failure_modal_and_postpone_suppresses_it(
    cx: &mut TestAppContext,
) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, _state, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    new_terminal(&root, &mut window, PROJECT_B, GROUP_B, TERMINAL_B);
    flush_when_ready(&runtime.client());
    let fault = workspace_sql(
        paths.workspace_db_path(),
        &format!(
            "CREATE TRIGGER reject_project_cleanup BEFORE DELETE ON projects \
             WHEN OLD.project_id = '{PROJECT_B}' \
             BEGIN SELECT RAISE(ABORT, 'injected project cleanup failure'); END;"
        ),
    );

    assert!(remove_project(&root, &mut window, PROJECT_B).is_ok());
    window.run_until_parked();
    flush_when_ready(&runtime.client());
    poll_close_failure(&root, &mut window);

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
    poll_close_failure(&root, &mut window);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-failure-dialog").is_none(),
        "稍后处理对同一事实集合不得自动重开"
    );

    fault
        .execute_batch("DROP TRIGGER reject_project_cleanup")
        .unwrap();
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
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

    open_close_failure_surface(&root, &mut window, CloseFailureMode::Application).unwrap();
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

/// 应用关闭提交失败保留窗口、进入唯一失败面，并可从同一行重试完成。
#[gpui::test]
fn application_close_commit_failure_stays_in_failure_surface_and_retries(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, _state, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    let fault = workspace_sql(
        paths.workspace_db_path(),
        "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
    );

    let closed =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    assert!(!matches!(closed, CloseRequestResult::Completed));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.close_failure_rows().iter().any(|row| {
                matches!(
                    row.target,
                    super::super::close_failure::CloseFailureTarget::Application
                )
            })
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "等待应用关闭失败事实超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(!root.read_with(cx, |root, _| root.close_completed));
    poll_close_failure(&root, &mut window);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-failure-dialog").is_some(),
        "应用关闭失败必须打开唯一决定面"
    );
    assert!(
        window.debug_bounds("close-failure-force").is_some(),
        "应用关闭失败必须提供强制退出"
    );

    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    root_update(&mut window, &root, |root, window, cx| {
        root.retry_close_failure_target(
            super::super::close_failure::CloseFailureTarget::Application,
            window,
            cx,
        );
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_completed) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "等待应用关闭重试完成超时: {:?}",
            root.read_with(cx, |root, _| root.close_failure_rows())
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    // 完成后退出的阶段推进不再属于失败事实；只允许仍在途的进度行。
    assert!(
        root.read_with(cx, |root, _| !root.close_failure_rows().iter().any(|row| {
            !row.running
                && matches!(
                    row.target,
                    super::super::close_failure::CloseFailureTarget::Application
                )
        })),
        "{:?}",
        root.read_with(cx, |root, _| root.close_failure_rows())
    );
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}
