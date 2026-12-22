//! 关闭链隐式不变量回归：快照引用、Hooks 丢弃时点、强制退出冻结与重试收敛。

use super::close::application_markdown_fixture;
use super::close::open_local_close_root;
use super::*;
use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
use crate::app_shell::app_root::close_failure::{CloseFailureMode, ForceExitPrompt};

fn wait_until(
    window: &mut VisualTestContext,
    cx: &mut TestAppContext,
    mut done: impl FnMut(&mut VisualTestContext, &mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        park_both(window, cx);
        if done(window, cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待条件超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// RC05：取消强制退出决定复位全部 force-exit 状态，下一次普通关闭走正常链。
#[gpui::test]
fn cancelling_force_exit_decision_resets_all_intent_state(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, false);
    fixture
        .update_root(|root, window, cx| {
            root.open_close_failure(CloseFailureMode::Application, window, cx)
        })
        .unwrap();
    entity_update(&mut fixture.window, &fixture.root, |root, window, cx| {
        root.request_force_exit(window, cx)
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.force_exit_after_decisions);
        assert!(root.force_exit_window.is_some());
        assert!(root.close_decision.is_some());
    });
    fixture
        .update_root(|root, window, cx| root.cancel_close_decision(window, cx))
        .unwrap();
    fixture.root.read_with(cx, |root, _| {
        assert!(!root.force_exit_after_decisions);
        assert!(root.force_exit_window.is_none());
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
    });

    assert!(!fixture.window.simulate_close());
    fixture.root.read_with(cx, |root, _| {
        assert!(root.close_decision.is_some());
        assert!(!root.force_exit_after_decisions);
    });
    entity_update(&mut fixture.window, &fixture.root, |root, window, cx| {
        root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            .unwrap();
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture.root.read_with(cx, |root, _| root.close_completed)
    });
    assert!(!fixture.paths.local_root().join("recovery-abandon").exists());
    fixture.shutdown(cx);
}

/// RC06：归档中取消必须中止退出卸载与 PTY 停止；窗口句柄缺失不得继续退出链。
#[gpui::test]
fn cancelling_force_exit_during_archiving_aborts_side_effects(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeExit {
        calls: Arc<AtomicUsize>,
    }
    impl crate::ai_hook::HookExitPort for FakeExit {
        fn shutdown_and_uninstall(&self) -> crate::ai_hook::HookExitReport {
            self.calls.fetch_add(1, Ordering::SeqCst);
            crate::ai_hook::HookExitReport::default()
        }
    }

    let (_temp, paths) = temp_paths();
    let (root, mut window, state, runtime, panel) = open_local_close_root(cx, &paths);
    let calls = Arc::new(AtomicUsize::new(0));
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.hooks_exit = Some(Arc::new(FakeExit {
                    calls: Arc::clone(&calls),
                }));
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    request_force_exit(&root, &mut window);
    root.update(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Archiving);
        assert!(
            root.tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExit)
        );
        root.cancel_force_exit();
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
        assert!(root.force_exit_window.is_none());
        assert!(!root.force_exit_after_hook_exit);
    });
    park_both(&mut window, cx);
    root.read_with(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
        assert!(
            !root
                .tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExit)
        );
        assert_session_empty(&state, panel);
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0, "取消后不得执行退出卸载");

    root.update(cx, |root, cx| {
        root.force_exit_prompt = ForceExitPrompt::Archiving;
        root.start_global_force_exit(cx);
    });
    root.read_with(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Archiving);
        assert_session_empty(&state, panel);
    });
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// RC14：关闭提交明确失败时更新安装预约必须写回撤销。
#[gpui::test]
fn update_install_guard_is_cancelled_when_close_commit_fails(cx: &mut TestAppContext) {
    use crate::update_check::{RELEASE_DOWNLOAD_PREFIX, UpdateAsset, UpdateCheckResult};
    use crate::update_download::handoff::UpdateInstallGuard;

    let mut fixture = application_markdown_fixture(cx, false);
    let updates = fixture._temp.path().join("updates");
    std::fs::create_dir_all(&updates).unwrap();
    let updates_root = fixture._temp.path().to_path_buf();
    fixture.root.update(cx, |root, _| {
        root.set_update_install_arm_for_test(std::sync::Arc::new(move |asset| {
            UpdateInstallGuard::arm_for_test(&updates_root, asset)
        }));
    });
    let version = "9.9.9".to_owned();
    let result = UpdateCheckResult {
        current: env!("CARGO_PKG_VERSION").to_owned(),
        latest: version.clone(),
        update_available: true,
        manual_reinstall: false,
        asset: Some(UpdateAsset {
            version: version.clone(),
            name: format!("slTerminal-{version}-x64.exe"),
            url: format!("{RELEASE_DOWNLOAD_PREFIX}v{version}/slTerminal-{version}-x64.exe"),
            size: Some(1024),
            digest: Some("a".repeat(64)),
        }),
    };
    let started = fixture
        .update_root(|root, window, cx| root.begin_update_install(result, window, cx))
        .unwrap();
    assert_eq!(
        started,
        crate::app_shell::app_root::update_install::UpdateInstallStart::NeedsDecision
    );
    assert!(updates.join("install-pending.json").exists());
    crate::persistence::workspace::test_faults::fail_next_close_commit();
    entity_update(&mut fixture.window, &fixture.root, |root, window, cx| {
        root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            .unwrap();
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture
            .root
            .read_with(cx, |root, _| root.close_failure_key().is_some())
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.update_install.is_none());
    });
    assert!(
        !updates.join("install-pending.json").exists(),
        "关闭失败必须撤销待定预约"
    );
    assert!(!updates.join("install-next.json").exists());
    fixture.shutdown(cx);
}

/// 强制退出归档整份工作区并保持未正常退出，随后停止 PTY 并拆窗。
#[gpui::test]
fn force_exit_archives_workspace_and_keeps_unclean_shutdown(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, state, runtime, panel) = open_local_close_root(cx, &paths);
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    request_force_exit(&root, &mut window);
    wait_until(&mut window, cx, |_, cx| {
        root.read_with(cx, |root, _| {
            root.force_exit_prompt == ForceExitPrompt::Exiting
        })
    });
    let archive_dir = paths.local_root().join("recovery-abandon");
    let archived: Vec<_> = std::fs::read_dir(&archive_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .collect();
    assert!(!archived.is_empty(), "强制退出必须先归档整份工作区");
    assert!(!stored_clean_shutdown(&paths), "强制退出不得写正常退出事实");
    wait_until(&mut window, cx, |_, _| {
        matches!(
            state
                .borrow_mut()
                .sessions
                .get_mut(&panel.sequence())
                .unwrap()
                .try_recv(),
            Ok(Msg::Shutdown)
        )
    });
    drop(root);
    window.run_until_parked();
    runtime.force_shutdown().unwrap();
}
