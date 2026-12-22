//! 未完成关闭事实的决定面与结构化关窗结果测试。

use super::close::flush_when_ready;
use super::project_support::remove_project;
use super::*;
use crate::app_shell::app_root::close_failure::CloseFailureMode;
use std::time::Instant;

#[gpui::test]
fn failed_project_removal_opens_close_failure_modal_and_postpone_suppresses_it(
    cx: &mut TestAppContext,
) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, _state, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    new_terminal(&root, &mut window, PROJECT_B, GROUP_B, TERMINAL_B);
    flush_when_ready(&runtime.client());
    crate::persistence::workspace::test_faults::fail_next_close_commit();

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

/// 应用关闭提交失败保留窗口、进入唯一失败面，并可从同一行重试完成。
#[gpui::test]
fn application_close_commit_failure_stays_in_failure_surface_and_retries(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, _state, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    crate::persistence::workspace::test_faults::fail_next_close_commit();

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

/// 单终端关闭提交失败保留 Panel、PTY 与失败项；显式重试才提交并回收 worker。
#[gpui::test]
fn terminal_close_commit_failure_keeps_panel_and_pty_and_retries(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, state, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());
    let id = terminal_id(TERMINAL_A);
    crate::persistence::workspace::test_faults::fail_next_close_commit();
    root_update(&mut window, &root, |root, window, cx| {
        let _ = root.close_terminal(id, window, cx);
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.terminal_closes
                .get(&id)
                .is_some_and(|close| close.phase.failure_stage().is_some())
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "等待单终端关闭失败项超时");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    root.read_with(cx, |root, cx| {
        assert!(
            root.snapshot().terminal(id).is_some(),
            "失败不得发布候选快照"
        );
        assert!(
            root.projects[&project_id(PROJECT_A)]
                .read(cx)
                .panels
                .contains_key(&panel),
            "失败必须保留面板"
        );
    });
    assert_session_empty(&state, panel);
    assert!(state.borrow().sessions.contains_key(&panel.sequence()));

    root_update(&mut window, &root, |root, window, cx| {
        root.retry_close_failure_target(
            super::super::close_failure::CloseFailureTarget::Terminal(id),
            window,
            cx,
        );
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, cx| {
            !root.terminal_closes.contains_key(&id)
                && !root.projects[&project_id(PROJECT_A)]
                    .read(cx)
                    .panels
                    .contains_key(&panel)
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "等待单终端关闭重试收敛超时");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    root.read_with(cx, |root, _| {
        assert!(root.snapshot().terminal(id).is_none())
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Ok(Msg::Shutdown)
        ) {
            break;
        }
        assert!(Instant::now() < deadline, "提交成功后必须回收 PTY worker");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    flush_when_ready(&runtime.client());
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}
