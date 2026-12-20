//! 未完成关闭事实的决定面与结构化关窗结果测试。

use super::close::flush_when_ready;
use super::project_close::remove_project;
use super::*;
use crate::app_shell::app_root::CloseRejectReason;
use crate::app_shell::app_root::close_failure::{CloseFailureMode, ForceExitPrompt};
use std::time::Instant;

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
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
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
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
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
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

/// 强制退出在归档成功后执行退出卸载；归档失败转紧急退出时不卸载。
#[gpui::test]
fn force_exit_runs_hook_uninstall_after_archive(cx: &mut TestAppContext) {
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

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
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
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    window.run_until_parked();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "强制退出归档成功后必须执行一次退出卸载"
    );
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// 应用关闭提交失败保留窗口、进入唯一失败面，并可从同一行重试完成。
#[gpui::test]
fn application_close_commit_failure_stays_in_failure_surface_and_retries(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();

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
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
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
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.retry_close_failure_target(
                super::super::close_failure::CloseFailureTarget::Application,
                window,
                cx,
            );
        });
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

/// Deferred 应用关闭恢复遇到非决定错误必须显式可见，且不得静默停止关闭。
#[gpui::test]
fn deferred_application_close_resume_failure_is_visible(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    let orphan =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            // 布局外的脏 Document 携带决定：收集必须报 UnexpectedDecision。
            root.documents
                .open(
                    orphan,
                    slterm_path::ResolvedPath::new(
                        slterm_path::CanonicalPath::new("D:/work/orphan.txt".to_owned()).unwrap(),
                        None,
                    ),
                    ropey::Rope::from_str("text"),
                    slterm_document::TextStateId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f01")
                        .unwrap(),
                    std::sync::Arc::from(b"text".as_slice()),
                    slterm_document::DocumentMetadata::default(),
                )
                .unwrap();
            root.documents
                .apply(
                    slterm_document::EditTransaction {
                        expected_text: None,
                        document_id: orphan,
                        expected_text_revision: 0,
                        edits: vec![slterm_document::TextEdit::new(0..1, "T")],
                        origin: slterm_document::EditOrigin::UserInput,
                        merge_policy: slterm_document::MergePolicy::Disallowed,
                    },
                    slterm_document::TextStateId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f02")
                        .unwrap(),
                    std::time::Instant::now(),
                )
                .unwrap();
            let _ = crate::notify::drain_in_app_notices();
            root.pending_application_close = Some(window.window_handle());
            root.pending_application_close_decisions
                .insert(orphan, slterm_workspace::CloseDecision::Save);
            root.resume_pending_application_close(cx);
        });
    });
    root.read_with(cx, |root, _| {
        assert!(
            root.pending_application_close.is_none(),
            "恢复入口应先清除挂起退出"
        );
    });
    window.run_until_parked();
    let notices = crate::notify::drain_in_app_notices();
    assert_eq!(notices.len(), 1, "恢复失败必须产生一条可见提示");
    assert!(
        !notices[0].text.contains('0'),
        "非决定错误不得提示 0 个文件: {}",
        notices[0].text
    );
    root.read_with(cx, |root, _| {
        assert!(!root.close_in_progress);
        assert!(root.application_close.is_none());
    });
    let _ = _state;
}

/// 强制退出归档失败转紧急退出：不卸载 Hooks，且保留用户草稿。
#[gpui::test]
fn force_exit_archive_failure_keeps_hooks_drafts_and_skips_uninstall(cx: &mut TestAppContext) {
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

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    std::fs::create_dir_all(paths.local_root()).unwrap();
    // 归档目录位置被普通文件占用：整库归档必然失败。
    std::fs::write(paths.local_root().join("recovery-abandon"), b"blocked").unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    let calls = Arc::new(AtomicUsize::new(0));
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                use crate::ai_hook::draft_host::{
                    HooksDraft, HooksDraftKey, HooksDraftLayer, HooksDraftOwner,
                };
                let mut draft = HooksDraft::loaded(None, "{}".to_owned(), serde_json::json!({}));
                draft.set_text(r#"{"hooks":{}}"#);
                root.hook_drafts.insert(
                    HooksDraftKey {
                        owner: HooksDraftOwner::Overlay,
                        agent: slterm_agents::AgentKind::Claude,
                        layer: HooksDraftLayer::User,
                    },
                    draft,
                );
                root.hooks_exit = Some(Arc::new(FakeExit {
                    calls: Arc::clone(&calls),
                }));
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    root.read_with(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
        assert!(root.close_decision.is_some(), "脏 Hooks 草稿必须先取得决定");
    });
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.resolve_close_decision(
                crate::app_shell::app_root::close_decision::CloseDecisionChoice::Discard,
                window,
                cx,
            )
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.force_exit_prompt,
            ForceExitPrompt::EmergencyConfirm,
            "归档失败必须转入紧急退出确认"
        );
        assert!(
            root.hook_drafts.dirty_drafts().next().is_some(),
            "归档失败时不得清除 Hooks 草稿"
        );
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0, "归档失败不得执行退出卸载");
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.confirm_emergency_exit(window, cx));
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0, "紧急退出不执行退出卸载");
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
    let _ = _state;
}

/// 应用关闭失败后「稍后处理」不得锁死：保留可见失败入口，设置仍可进入。
#[gpui::test]
fn postponed_application_close_failure_keeps_review_entry_and_settings_access(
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
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    let _ = window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_failure_key().is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "等待应用关闭失败事实超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| root.postpone_close_failure(window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-failure-dialog").is_none(),
        "稍后处理后决定面应收起"
    );
    assert!(
        root.read_with(cx, |root, _| root.application_close.is_some()),
        "失败关闭事实必须保留"
    );
    assert!(
        window.debug_bounds("close-failure-entry").is_some(),
        "稍后处理必须保留可见失败入口"
    );

    // 设置入口在失败态仍可达，用于进入「未完成操作」重试。
    let opened = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                crate::app_shell::app_root::command_registry::CommandId::OpenSettings,
                crate::app_shell::app_root::command_registry::CommandSource::Application,
                crate::app_shell::app_root::command_registry::CommandTarget::Focused,
                None,
                window,
                cx,
            )
        })
    });
    assert!(opened.is_ok(), "失败态必须允许打开设置: {opened:?}");
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(root.settings_overlay.is_some(), "必须打开应用级设置浮层");
    });

    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// 失败决定面的「重试关闭」必须覆盖 Application 行。
#[gpui::test]
fn close_failure_modal_retries_the_application_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    let _ = window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_failure_key().is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "等待应用关闭失败事实超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    draw_frame(&mut window);
    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.retry_close_failures(window, cx));
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_completed) {
            break;
        }
        assert!(Instant::now() < deadline, "应用行重试必须完成关闭");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// 同一阶段再次失败必须重新打开失败决定面，而不是只留任务栏提示。
#[gpui::test]
fn repeated_application_close_failure_reopens_the_decision_surface(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    let _ = window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_failure_key().is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "等待首次应用关闭失败超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-failure-dialog").is_some());

    // 决定面重试；故障仍在，同阶段再次失败后决定面必须重新出现。
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.retry_close_failures(window, cx));
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        window.update(|window, cx| {
            root.update(cx, |root, cx| root.poll_close_failure(window, cx));
        });
        if root.read_with(cx, |root, _| root.close_failure.is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "二次失败必须重新打开决定面");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-failure-dialog").is_some());
    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}
