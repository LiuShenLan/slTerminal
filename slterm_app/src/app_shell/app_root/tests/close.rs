//! 关闭协调与事件泵生命周期测试。

use super::*;
use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};
use crate::persistence::close::CloseCommitStatus;
use crate::persistence::workspace_writer::{WorkspaceWriterClient, WorkspaceWriterError};
use slterm_workspace::{ClosePhase, CloseScope, CloseStage};

pub(super) fn flush_when_ready(client: &WorkspaceWriterClient) {
    // 负载裕度，非断言/语义放宽：等待真实 Flush 结果，故障前置条件不变。
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match client.flush() {
            Ok(response) => {
                response
                    .recv_timeout(Duration::from_secs(5))
                    .expect("writer flush did not respond before the deadline");
                return;
            }
            Err(WorkspaceWriterError::QueueFull) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("flush failed: {error}"),
        }
    }
    panic!("writer did not drain before the deadline");
}

pub(super) fn wait_for_close_status(
    paths: &AppPaths,
    close_id: &str,
    expected: CloseCommitStatus,
) -> crate::persistence::close::PersistedCloseIntent {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut store = WorkspaceDatabase::open(paths).unwrap();
        if let Some(loaded) = store.load_close_intent(close_id).unwrap()
            && loaded.commit_status == expected
        {
            return loaded;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "close intent did not reach {expected:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn wait_for_close_status_polls_until_writer_registers_intent() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(1);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let client = runtime.client();
    let registration = crate::persistence::close::PersistedCloseIntent {
        close_id: "close-delayed-registration".to_owned(),
        scope: slterm_workspace::CloseScope::ApplicationExit,
        store_epoch: runtime.metadata().store_epoch.clone(),
        intent: slterm_workspace::CloseIntent::new(Vec::new(), [9; 32]).unwrap(),
        commit_status: CloseCommitStatus::Collected,
    };

    let loaded = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let response = client
                .commit_close_intent(&ProjectSnapshot::default(), &registration)
                .unwrap();
            response
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
        });
        wait_for_close_status(
            &paths,
            "close-delayed-registration",
            CloseCommitStatus::StateCommitted,
        )
    });

    assert_eq!(loaded.commit_status, CloseCommitStatus::StateCommitted);
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
}

/// 调用方必须持有数据库写锁；强制写线程进入故障写入后确认普通队列已满。
fn fill_writer_queue(client: &WorkspaceWriterClient) {
    client
        .save_sidebar_state(&slterm_sidebar::SidebarState::default())
        .unwrap();
    let _writer_blocked = client.flush().unwrap();
    let mut queue_full = false;
    for _ in 0..=64 {
        match client.save_sidebar_state(&slterm_sidebar::SidebarState::default()) {
            Ok(()) => {}
            Err(WorkspaceWriterError::QueueFull) => {
                queue_full = true;
                break;
            }
            Err(error) => panic!("unexpected writer error: {error}"),
        }
    }
    assert!(queue_full, "故障前置条件必须填满普通写队列");
}

/// 以同一 ViewKey 的递增值填充队列，返回最后一个实际入队的状态。
fn fill_view_state_queue(
    client: &WorkspaceWriterClient,
    key: &ViewKey,
    registry: &slterm_workspace::ViewStateRegistry,
) -> slterm_workspace::ViewState {
    let state = |scroll: f64| {
        slterm_workspace::ViewState::new(
            key,
            serde_json::json!({"projects": [], "unassigned_expanded": true, "scroll": scroll}),
            registry,
        )
        .unwrap()
    };
    client.save_view_state(key, &state(0.0)).unwrap();
    let _writer_blocked = client.flush().unwrap();
    let mut queue_full = false;
    let mut last_accepted = None;
    for attempt in 1..=65 {
        let candidate = state(attempt as f64);
        match client.save_view_state(key, &candidate) {
            Ok(()) => last_accepted = Some(candidate),
            Err(WorkspaceWriterError::QueueFull) => {
                queue_full = true;
                break;
            }
            Err(error) => panic!("unexpected writer error: {error}"),
        }
    }
    assert!(queue_full, "故障前置条件必须填满普通写队列");
    last_accepted.expect("至少一个 ViewState 必须进入普通队列")
}

/// 最后入队值落盘即证明其后的普通命令也已排空，且未触碰独立终态通道。
fn wait_for_view_state(
    paths: &AppPaths,
    key: &ViewKey,
    registry: &slterm_workspace::ViewStateRegistry,
    expected: &slterm_workspace::ViewState,
) {
    // 负载裕度，非断言/语义放宽：以真实磁盘状态判定队列排水完成。
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let store = WorkspaceDatabase::open(paths).unwrap();
        let recovered = store.view_state(key, registry).unwrap();
        if recovered.is_some_and(|stored| stored.state.state() == expected.state()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "last queued ViewState was not persisted before the deadline"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn tray_quit_until_closed(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) {
    // 负载裕度，非断言/语义放宽：只通过真实重试等待写线程排水，不做外部 flush。
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        window.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
            });
        });
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_completed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("TrayQuit retries did not close without an external flush");
}

#[gpui::test]
fn shell_event_pump_releases_receiver_on_app_root_drop(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let (sender, receiver) = std::sync::mpsc::sync_channel(64);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_shell_event_pump(receiver, window.window_handle(), cx)
        })
    });
    let weak = root.downgrade();

    window.update(|window, _| window.remove_window());
    drop(root);
    window.executor().advance_clock(Duration::from_millis(121));
    window.run_until_parked();
    cx.update(|_| {});
    weak.assert_released();
    window.executor().advance_clock(Duration::from_millis(121));
    window.run_until_parked();

    assert!(
        sender.send(SltermShellEvent::TrayQuit).is_err(),
        "AppRoot 销毁后不得保留事件接收端"
    );
}

#[gpui::test]
fn close_flush_success_closes_window_and_marks_clean_shutdown(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let weak = root.downgrade();

    assert!(!window.simulate_close());
    root.read_with(cx, |root, _| assert!(root.close_in_progress));
    window.run_until_parked();
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let metadata = WorkspaceDatabase::open(&paths)
        .unwrap()
        .metadata()
        .unwrap()
        .unwrap();
    assert!(metadata.clean_shutdown);
}

struct ApplicationMarkdownFixture {
    _temp: tempfile::TempDir,
    paths: AppPaths,
    runtime: WorkspaceWriterRuntime,
    root: Entity<AppRoot>,
    window: VisualTestContext,
    markdown: Entity<crate::app_shell::markdown::MarkdownView>,
    document: slterm_document::DocumentId,
    source: std::path::PathBuf,
}

fn application_markdown_fixture(
    cx: &mut TestAppContext,
    autosave: bool,
) -> ApplicationMarkdownFixture {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let source = project.join("note.md");
    std::fs::write(&source, "old\n").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&source).unwrap(),
    );
    flush_when_ready(&runtime.client());
    cx.update(|cx| {
        cx.set_global(crate::app_shell::config::Settings {
            document_autosave: autosave,
            ..crate::app_shell::config::Settings::default()
        });
    });
    let markdown = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.markdown().cloned())
            .unwrap()
    });
    let document = root.read_with(cx, |root, _| {
        let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
        root.snapshot
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == &source).then_some(id))
            .unwrap()
    });
    window.update(|window, cx| {
        markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "local ",
                    window,
                    cx,
                );
            });
    });
    ApplicationMarkdownFixture {
        _temp: temp,
        paths,
        runtime,
        root,
        window,
        markdown,
        document,
        source,
    }
}

#[gpui::test]
fn application_close_autosaves_shared_markdown_before_completion(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, true);
    assert!(!fixture.window.simulate_close());
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&fixture.source).unwrap(),
        "local old\n"
    );
    assert!(fixture.root.read_with(cx, |root, _| root.close_completed));
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
    let metadata = WorkspaceDatabase::open(&fixture.paths)
        .unwrap()
        .metadata()
        .unwrap()
        .unwrap();
    assert!(metadata.clean_shutdown);
}

#[gpui::test]
fn application_close_recollects_document_revision_before_save_retry(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, true);
    assert!(!fixture.window.simulate_close());
    fixture.window.update(|window, cx| {
        fixture
            .markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "again ",
                    window,
                    cx,
                );
            });
    });
    fixture.window.run_until_parked();
    assert!(fixture.root.read_with(cx, |root, _| {
        root.application_close
            .as_ref()
            .is_some_and(|close| close.coordinator.phase() == ClosePhase::Failed(CloseStage::Save))
    }));
    let expected = fixture
        .markdown
        .read_with(cx, |view, cx| view.input_text_for_test(cx));

    assert!(!fixture.window.simulate_close());
    fixture.window.run_until_parked();

    assert_eq!(std::fs::read_to_string(&fixture.source).unwrap(), expected);
    assert!(fixture.root.read_with(cx, |root, _| root.close_completed));
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
}

#[gpui::test]
fn application_close_waits_for_inflight_document_save(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, true);
    fixture.window.update(|_, cx| {
        fixture.root.update(cx, |root, cx| {
            root.save_document(fixture.document, cx);
        });
    });

    assert!(!fixture.window.simulate_close());
    fixture.window.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(&fixture.source).unwrap(),
        "local old\n"
    );
    assert!(fixture.root.read_with(cx, |root, _| root.close_completed));
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
}

#[gpui::test]
fn application_close_waits_for_inflight_external_refresh(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, true);
    let (_sender, receiver) = std::sync::mpsc::sync_channel(64);
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.start_shell_event_pump(receiver, window.window_handle(), cx);
            root.tasks
                .register(
                    TaskId::DocumentExternal(fixture.document),
                    CancellationToken::new(),
                    cx.spawn(async move |_, _| std::future::pending::<()>().await),
                )
                .unwrap();
        });
    });

    assert!(!fixture.window.simulate_close());
    assert!(fixture.root.read_with(cx, |root, _| {
        root.pending_application_close.is_some() && !root.close_completed
    }));
    fixture.root.update(cx, |root, _| {
        root.tasks
            .complete(TaskId::DocumentExternal(fixture.document));
    });
    fixture
        .window
        .executor()
        .advance_clock(Duration::from_millis(121));
    fixture.window.run_until_parked();

    assert!(fixture.root.read_with(cx, |root, _| root.close_completed));
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
}

#[gpui::test]
fn application_close_requires_decision_when_autosave_is_disabled(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, false);
    let document = fixture.document;

    assert!(!fixture.window.simulate_close());
    fixture.window.run_until_parked();

    assert!(!fixture.root.read_with(cx, |root, _| root.close_completed));
    assert!(fixture.root.read_with(cx, |root, _| {
        root.documents.session(document).unwrap().is_dirty()
    }));
    assert_eq!(std::fs::read_to_string(&fixture.source).unwrap(), "old\n");
    assert!(
        !WorkspaceDatabase::open(&fixture.paths)
            .unwrap()
            .metadata()
            .unwrap()
            .unwrap()
            .clean_shutdown
    );
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
}

/// 交互关闭经决定面取消或保存；两条路径都不绕过统一关闭链。
#[gpui::test]
fn application_close_saves_or_cancels_through_the_decision_surface(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;

    let mut fixture = application_markdown_fixture(cx, false);
    assert!(!fixture.window.simulate_close());
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    draw_frame(&mut fixture.window);
    for selector in [
        "close-decision-dialog",
        "close-decision-save",
        "close-decision-discard",
        "close-decision-cancel",
    ] {
        assert!(
            fixture.window.debug_bounds(selector).is_some(),
            "决定面必须渲染 {selector}"
        );
    }
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.cancel_close_decision(window, cx))
            .unwrap();
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_none())
    );
    assert!(!fixture.root.read_with(cx, |root, _| root.close_completed));
    assert_eq!(std::fs::read_to_string(&fixture.source).unwrap(), "old\n");
    assert!(fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }));

    assert!(!fixture.window.simulate_close());
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Save, window, cx)
            })
            .unwrap();
    });
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&fixture.source).unwrap(),
        "local old\n"
    );
    assert!(fixture.root.read_with(cx, |root, _| root.close_completed));
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(ControlPlaneCleanup::Succeeded)
        .unwrap();
}

#[gpui::test]
fn application_exit_commits_intent_and_stops_pty_before_window_destroy(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());
    let weak = root.downgrade();

    assert!(!window.simulate_close());
    let close_id = root.read_with(cx, |root, _| {
        root.application_close
            .as_ref()
            .unwrap()
            .persisted
            .close_id
            .clone()
    });
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Running(CloseStage::StopServices)
        );
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let completed = store.load_close_intent(&close_id).unwrap().unwrap();
    assert_eq!(completed.commit_status, CloseCommitStatus::Completed);
    assert_eq!(completed.scope, CloseScope::ApplicationExit);
    assert_eq!(completed.intent.objects().count(), 1);
    assert!(store.metadata().unwrap().unwrap().clean_shutdown);
}

#[gpui::test]
fn application_global_close_commits_clean_shutdown_before_window_destroy(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let writer_client = runtime.client();
    let (control_started, started) = std::sync::mpsc::sync_channel(1);
    let (release_control, release) = std::sync::mpsc::sync_channel(1);
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_control(
        runtime,
        move || {
            control_started.send(()).unwrap();
            release.recv().unwrap();
            ControlPlaneCleanup::Succeeded
        },
        || crate::app_shell::FinalCommitDecision::Retry,
    )
    .unwrap();
    let (root, mut window, state) =
        open_root_with_persistence_and_global(cx, persistence, global.client());
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&writer_client);
    let weak = root.downgrade();

    assert!(!window.simulate_close());
    let close_id = root.read_with(cx, |root, _| {
        root.application_close
            .as_ref()
            .unwrap()
            .persisted
            .close_id
            .clone()
    });
    let committed = wait_for_close_status(&paths, &close_id, CloseCommitStatus::StateCommitted);
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            let attempt = root
                .application_close
                .as_ref()
                .unwrap()
                .coordinator
                .current_attempt()
                .unwrap();
            root.finish_application_commit(attempt, Ok(Ok(committed)), cx);
            let attempt = root
                .application_close
                .as_ref()
                .unwrap()
                .coordinator
                .current_attempt()
                .unwrap();
            root.finish_application_stop(
                attempt,
                super::super::terminal_close::PtyStopObservation::Stopped,
                cx,
            );
        });
    });
    for next in [
        CloseCommitStatus::PtyStopped,
        CloseCommitStatus::CleanupCommitted,
        CloseCommitStatus::Completed,
    ] {
        let updated = wait_for_close_status(&paths, &close_id, next);
        window.update(|_, cx| {
            root.update(cx, |root, cx| {
                let attempt = root
                    .application_close
                    .as_ref()
                    .unwrap()
                    .coordinator
                    .current_attempt()
                    .unwrap();
                root.finish_application_advance(attempt, next, Ok(Ok(updated)), cx);
            });
        });
    }
    flush_when_ready(&writer_client);
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.tasks
                .complete(super::super::task_service::TaskId::CloseFlush);
            root.start_application_global_close(cx);
        });
    });
    started
        .recv_timeout(Duration::from_secs(5))
        .expect("全局控制面必须收到关闭请求");
    root.read_with(cx, |root, _| {
        assert!(!root.close_completed, "全局回执前不得销毁窗口");
        assert_ne!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Completed
        );
    });
    // 已销毁窗口的 AnyWindowHandle 更新会失败，直接证明回执前窗口仍有效。
    window.update(|_, _| ());
    assert!(
        !WorkspaceDatabase::open(&paths)
            .unwrap()
            .metadata()
            .unwrap()
            .unwrap()
            .clean_shutdown,
        "放行全局段前不得提交正常退出"
    );

    release_control.send(()).unwrap();
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Completed
        );
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert!(store.metadata().unwrap().unwrap().clean_shutdown);
    assert_eq!(
        store
            .load_close_intent(&close_id)
            .unwrap()
            .unwrap()
            .commit_status,
        CloseCommitStatus::Completed
    );
    drop(store);
    assert_eq!(
        global.join().unwrap(),
        crate::app_shell::global_close::GlobalCloseSummary::Completed
    );
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
}

#[gpui::test]
fn application_control_cleanup_failure_keeps_window_and_retries_global_close(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let writer_client = runtime.client();
    let mut control_attempts = 0;
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_control(
        runtime,
        move || {
            control_attempts += 1;
            if control_attempts == 1 {
                ControlPlaneCleanup::Failed
            } else {
                ControlPlaneCleanup::Succeeded
            }
        },
        || crate::app_shell::FinalCommitDecision::Retry,
    )
    .unwrap();
    let (root, mut window, _state) =
        open_root_with_persistence_and_global(cx, persistence, global.client());
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&writer_client);

    assert!(!window.simulate_close());
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        let close = root.application_close.as_ref().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Failed(CloseStage::StopServices)
        );
        assert!(!close.outcome_unknown);
        assert!(!root.close_in_progress);
        assert!(!root.close_completed);
    });
    assert!(
        !WorkspaceDatabase::open(&paths)
            .unwrap()
            .metadata()
            .unwrap()
            .unwrap()
            .clean_shutdown
    );

    assert!(!window.simulate_close());
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Completed
        );
    });
    assert!(
        WorkspaceDatabase::open(&paths)
            .unwrap()
            .metadata()
            .unwrap()
            .unwrap()
            .clean_shutdown
    );
    assert_eq!(
        global.join().unwrap(),
        crate::app_shell::global_close::GlobalCloseSummary::Completed
    );
}

#[gpui::test]
fn application_global_abandon_closes_without_clean_shutdown(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_clean_shutdown BEFORE UPDATE ON workspace_meta \
             BEGIN SELECT RAISE(ABORT, 'injected metadata failure'); END;",
        )
        .unwrap();
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_control(
        runtime,
        || ControlPlaneCleanup::Succeeded,
        || crate::app_shell::FinalCommitDecision::Abandon,
    )
    .unwrap();
    let (root, mut window, _state) =
        open_root_with_persistence_and_global(cx, persistence, global.client());

    assert!(!window.simulate_close());
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Completed
        );
    });
    fault
        .execute_batch("DROP TRIGGER reject_clean_shutdown")
        .unwrap();
    assert!(
        !WorkspaceDatabase::open(&paths)
            .unwrap()
            .metadata()
            .unwrap()
            .unwrap()
            .clean_shutdown
    );
    assert_eq!(
        global.join().unwrap(),
        crate::app_shell::global_close::GlobalCloseSummary::Abandoned
    );
}

#[gpui::test]
fn application_join_panic_requires_explicit_retry_without_second_join(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());

    assert!(!window.simulate_close());
    let (close_id, commit_attempt) = root.read_with(cx, |root, _| {
        let close = root.application_close.as_ref().unwrap();
        (
            close.persisted.close_id.clone(),
            close.coordinator.current_attempt().unwrap(),
        )
    });
    let committed = wait_for_close_status(&paths, &close_id, CloseCommitStatus::StateCommitted);
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.finish_application_commit(commit_attempt, Ok(Ok(committed)), cx);
        });
    });
    let stop_attempt = root.read_with(cx, |root, cx| {
        let close = root.application_close.as_ref().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Running(CloseStage::StopPty)
        );
        assert!(
            root.projects.values().all(|project| {
                project.read(cx).panels.values().all(|panel| {
                    panel
                        .terminal()
                        .is_none_or(|terminal| terminal.read(cx).worker_is_retired())
                })
            }),
            "注入 join panic 前必须已移交全部原 session"
        );
        close.coordinator.current_attempt().unwrap()
    });
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.finish_application_stop(
                stop_attempt,
                super::super::terminal_close::PtyStopObservation::Panicked,
                cx,
            );
        });
    });
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        let close = root.application_close.as_ref().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Failed(CloseStage::StopPty)
        );
        assert_eq!(
            close.persisted.commit_status,
            CloseCommitStatus::StateCommitted
        );
        assert!(!close.outcome_unknown);
        assert!(!root.close_in_progress);
        assert!(!root.close_completed);
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));

    assert!(!window.simulate_close());
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(
            root.application_close.as_ref().unwrap().coordinator.phase(),
            ClosePhase::Running(CloseStage::StopServices)
        );
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Err(TryRecvError::Empty | TryRecvError::Disconnected)
    ));
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
    assert_eq!(
        WorkspaceDatabase::open(&paths)
            .unwrap()
            .load_close_intent(&close_id)
            .unwrap()
            .unwrap()
            .commit_status,
        CloseCommitStatus::Completed
    );
}

#[gpui::test]
fn close_flush_failure_keeps_window_and_allows_retry(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_project_write BEFORE INSERT ON projects \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let weak = root.downgrade();
    let report = runtime.client().flush().unwrap().recv().unwrap();
    assert_eq!(report.failed, 1, "故障注入必须使项目写失败");

    assert!(!window.simulate_close());
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("app-root-content").is_some(),
        "flush 失败必须保留窗口"
    );
    root.read_with(cx, |root, _| assert!(!root.close_in_progress));
    fault
        .execute_batch("DROP TRIGGER reject_project_write")
        .unwrap();

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
    let metadata = WorkspaceDatabase::open(&paths)
        .unwrap()
        .metadata()
        .unwrap()
        .unwrap();
    assert!(metadata.clean_shutdown);
}

#[gpui::test]
fn closing_rejects_new_commands(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    root.update(cx, |root, _| root.close_in_progress = true);

    let result = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::NewTerminal,
                CommandSource::Keyboard,
                CommandTarget::Focused,
                None,
                window,
                cx,
            )
        })
    });

    assert!(matches!(result, Err(AppRootError::Closing)));
    assert_eq!(state.borrow().attempts, 0);
}

#[gpui::test]
fn close_flush_submits_rejected_final_snapshot(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let client = runtime.client();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(client.clone()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    fill_writer_queue(&client);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let expected = root.read_with(cx, |root, _| {
        assert!(root.pending_final_project_snapshot.is_some());
        root.snapshot().clone()
    });
    let weak = root.downgrade();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    root.read_with(cx, |root, _| assert!(!root.close_in_progress));
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-empty").is_some());

    fault.execute_batch("ROLLBACK").unwrap();
    flush_when_ready(&client);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(store.load_project_snapshot().unwrap(), expected);
    let registry = super::super::side_view::workspace_view_state_registry();
    assert!(
        store
            .view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &registry,
            )
            .unwrap()
            .is_some(),
        "SideView 私有终态必须随关窗 flush 提交"
    );
}

#[gpui::test]
fn close_queue_full_retries_without_external_flush(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let client = runtime.client();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(client.clone()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    fill_writer_queue(&client);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.adjust_sidebar_width(83.0, window, cx).unwrap();
        });
    });
    let expected = root.read_with(cx, |root, _| root.snapshot().clone());

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    root.read_with(cx, |root, _| assert!(!root.close_in_progress));
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-content").is_some());

    fault.execute_batch("ROLLBACK").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.adjust_sidebar_width(111.0, window, cx).unwrap();
        });
    });
    let expected_sidebar = root.read_with(cx, |root, _| root.side_views.state().clone());
    let registry = super::super::side_view::workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let updated = slterm_workspace::ViewState::new(
        &key,
        serde_json::json!({"projects": [], "unassigned_expanded": true, "scroll": 84.0}),
        &registry,
    )
    .unwrap();
    let updated = slterm_sidebar::SideViewState::from_view_state(SideViewId::Nav, updated).unwrap();
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.side_views
                .instance(SideViewId::Nav)
                .unwrap()
                .update(cx, |view, _| view.replace_state_for_test(updated.clone()));
        });
    });
    tray_quit_until_closed(&root, &mut window, cx);
    drop(root);
    cx.update(|_| {});
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(store.load_project_snapshot().unwrap(), expected);
    assert_eq!(
        store.sidebar_state().unwrap().unwrap().state,
        expected_sidebar,
        "重试不得让容量一通道中的旧侧栏终态覆盖新编辑"
    );
    let stored = store.view_state(&key, &registry).unwrap().unwrap();
    assert_eq!(
        stored.state.state()["scroll"],
        serde_json::json!(84.0),
        "重试不得让旧 SideView 终态覆盖关闭失败后的修改"
    );
}

#[gpui::test]
fn close_retry_reconciles_side_view_with_project_recovery_barrier(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut original = ProjectSnapshot::default();
    original
        .registry_mut()
        .add_project(project_id(PROJECT_A), path("D:/work/a"))
        .unwrap();
    save_terminal_recovery_snapshot(&paths, &original);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute(
            "UPDATE project_layouts SET layout_json = 'not-json' WHERE project_id = ?1",
            [PROJECT_A],
        )
        .unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let client = runtime.client();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(client.clone()), None);
    assert!(persistence.project_snapshot_recovery_failed());
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);

    let registry = super::super::side_view::workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let queued = fill_view_state_queue(&client, &key, &registry);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(!root.close_in_progress);
        assert!(!root.close_completed);
    });
    fault.execute_batch("ROLLBACK").unwrap();
    wait_for_view_state(&paths, &key, &registry, &queued);

    let updated = slterm_workspace::ViewState::new(
        &key,
        serde_json::json!({"projects": [], "unassigned_expanded": true, "scroll": 84.0}),
        &registry,
    )
    .unwrap();
    let updated = slterm_sidebar::SideViewState::from_view_state(SideViewId::Nav, updated).unwrap();
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.side_views
                .instance(SideViewId::Nav)
                .unwrap()
                .update(cx, |view, _| view.replace_state_for_test(updated.clone()));
        });
    });
    tray_quit_until_closed(&root, &mut window, cx);
    drop(root);
    cx.update(|_| {});
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let store = WorkspaceDatabase::open(&paths).unwrap();
    let stored = store.view_state(&key, &registry).unwrap().unwrap();
    assert_eq!(
        stored.state.state()["scroll"],
        serde_json::json!(84.0),
        "普通入队成功不得让终态通道中的旧 SideView 状态覆盖新状态"
    );
}

#[gpui::test]
fn close_retry_persists_side_view_changes_after_failure(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_view_state_write BEFORE INSERT ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(!root.close_in_progress);
        assert!(!root.close_completed);
    });
    fault
        .execute_batch("DROP TRIGGER reject_view_state_write")
        .unwrap();

    let registry = super::super::side_view::workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let updated = slterm_workspace::ViewState::new(
        &key,
        serde_json::json!({"projects": [], "unassigned_expanded": true, "scroll": 84.0}),
        &registry,
    )
    .unwrap();
    let updated = slterm_sidebar::SideViewState::from_view_state(SideViewId::Nav, updated).unwrap();
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.side_views
                .instance(SideViewId::Nav)
                .unwrap()
                .update(cx, |view, _| view.replace_state_for_test(updated.clone()));
        });
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| assert!(root.close_completed));
    drop(root);
    cx.update(|_| {});
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let store = WorkspaceDatabase::open(&paths).unwrap();
    let stored = store.view_state(&key, &registry).unwrap().unwrap();
    assert_eq!(stored.state.state()["scroll"], serde_json::json!(84.0));
}

#[gpui::test]
fn close_without_sidebar_edit_preserves_recovery_barrier(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_sidebar_state(&slterm_sidebar::SidebarState::default())
        .unwrap();
    drop(store);
    let raw_store = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    raw_store
        .execute(
            "UPDATE app_state SET sidebar_json = 'not-json' WHERE singleton = 1",
            [],
        )
        .unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| assert!(root.close_completed));
    drop(root);
    cx.update(|_| {});
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let preserved = raw_store
        .query_row(
            "SELECT sidebar_json FROM app_state WHERE singleton = 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .unwrap();
    assert_eq!(preserved, "not-json", "未编辑时不得回写恢复失败的默认态");
}

#[gpui::test]
fn close_without_sidebar_record_or_edit_preserves_absence(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(SltermShellEvent::TrayQuit, window, cx)
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| assert!(root.close_completed));
    drop(root);
    cx.update(|_| {});
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();

    let store = WorkspaceDatabase::open(&paths).unwrap();
    assert!(
        store.sidebar_state().unwrap().is_none(),
        "无记录且未编辑时关闭不得创建默认侧栏记录"
    );
}

#[gpui::test]
fn close_without_writer_stops_remaining_shell_events(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let (sender, receiver) = std::sync::mpsc::sync_channel(64);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_shell_event_pump(receiver, window.window_handle(), cx)
        })
    });

    let _ = sender.send(SltermShellEvent::TrayQuit);
    let _ = sender.send(SltermShellEvent::OpenDirectories(vec![
        "D:/work/after-close".to_owned(),
    ]));
    window.executor().advance_clock(Duration::from_millis(121));
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        assert!(root.snapshot().registry().projects().is_empty());
        assert!(root.close_completed);
    });
}

#[gpui::test]
fn close_without_writer_and_with_recovery_failure_uses_memory_path(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut original = ProjectSnapshot::default();
    original
        .registry_mut()
        .add_project(project_id(PROJECT_A), path("D:/work/a"))
        .unwrap();
    save_terminal_recovery_snapshot(&paths, &original);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute(
            "UPDATE project_layouts SET layout_json = 'not-json' WHERE project_id = ?1",
            [PROJECT_A],
        )
        .unwrap();
    let persistence = AppRootPersistence::load_with_previous_run(&paths, None, None);
    assert!(persistence.project_snapshot_recovery_failed());
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);

    let closed =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));

    assert!(closed);
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert!(root.application_close.is_none());
    });
}

#[gpui::test]
fn closing_rejects_mouse_terminal_activation(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    root.update(cx, |root, _| root.close_in_progress = true);

    let result = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.activate_terminal(terminal_id(TERMINAL_B), window, cx)
        })
    });

    assert!(matches!(result, Err(AppRootError::Closing)));
    root.read_with(cx, |root, _| {
        let active = root
            .snapshot
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .layout()
            .group(group_id(GROUP_A))
            .unwrap()
            .active();
        assert_eq!(
            active,
            &ViewKey::Terminal {
                project_id: project_id(PROJECT_A),
                terminal_id: terminal_id(TERMINAL_A),
            }
        );
    });
}

#[gpui::test]
fn closing_cancels_and_rejects_sidebar_drag(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    let divider = window
        .debug_bounds("app-root-sidebar-width-divider")
        .unwrap();
    let start = divider.center();
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(
        gpui::point(start.x + gpui::px(40.0), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    root.read_with(cx, |root, _| assert!(root.sidebar_drag.is_some()));
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();

    window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    window.simulate_mouse_move(
        gpui::point(start.x + gpui::px(80.0), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );

    root.read_with(cx, |root, _| {
        assert!(root.sidebar_drag.is_none());
        assert_eq!(root.side_views.state().width(), 290);
    });
    fault.execute_batch("ROLLBACK").unwrap();
    window.run_until_parked();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
}

#[gpui::test]
fn closing_cancels_and_rejects_split_drag(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    draw_frame(&mut window);
    let divider = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    let start = divider.center();
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(
        gpui::point(start.x + gpui::px(40.0), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    root.read_with(cx, |root, _| assert!(root.split_drag.is_some()));
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();

    window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    window.simulate_mouse_move(
        gpui::point(start.x + gpui::px(80.0), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );

    root.read_with(cx, |root, _| {
        assert!(root.split_drag.is_none());
        let project = root
            .snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .expect("测试项目必须存在");
        assert!(matches!(
            project.layout().tree(),
            Some(SplitTree::Split { ratio, .. }) if (*ratio - 0.5).abs() <= f32::EPSILON
        ));
    });
    fault.execute_batch("ROLLBACK").unwrap();
    window.run_until_parked();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
}

#[gpui::test]
fn close_stopped_writer_keeps_window(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
    draw_frame(&mut window);

    let closed =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));

    assert!(!closed);
    root.read_with(cx, |root, _| assert!(!root.close_in_progress));
    draw_frame(&mut window);
    assert!(window.debug_bounds("app-root-empty").is_some());
}

#[gpui::test]
fn close_flush_reconciles_exited_generation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let weak = root.downgrade();
    window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    window.update(|_, cx| {
        let terminal = root.read_with(cx, |root, cx| {
            root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                .unwrap()
                .1
        });
        terminal.update(cx, |_, cx| cx.emit(TerminalViewEvent::Exited));
    });
    fault.execute_batch("ROLLBACK").unwrap();

    window.run_until_parked();
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(ControlPlaneCleanup::Succeeded).unwrap();
    let snapshot = WorkspaceDatabase::open(&paths)
        .unwrap()
        .load_project_snapshot()
        .unwrap();
    assert_eq!(
        snapshot
            .terminal(terminal_id(TERMINAL_A))
            .unwrap()
            .run_intent(),
        RunIntent::Exited,
        "旧代次 flush 成功后必须重新提交 Exited 快照"
    );
}

/// 系统关机/注销事件与托盘退出复用同一条统一关闭链。
#[gpui::test]
fn session_end_uses_the_same_close_chain_as_tray_quit(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        window.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.handle_shell_event(SltermShellEvent::SessionEndRequested, window, cx)
            });
        });
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_completed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("SessionEndRequested 必须走统一关闭链");
}
