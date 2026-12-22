//! 关闭协调与事件泵生命周期测试。

use super::*;
use crate::persistence::close::CloseCommitStatus;
use crate::persistence::workspace_writer::{WorkspaceWriterClient, WorkspaceWriterError};
use slterm_workspace::{ClosePhase, CloseStage};

pub(super) fn open_local_close_root(
    cx: &mut TestAppContext,
    paths: &AppPaths,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    Rc<RefCell<LauncherState>>,
    WorkspaceWriterRuntime,
    PanelId,
) {
    let (root, mut window, state, runtime) = load_persistent_root(cx, paths);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());
    (root, window, state, runtime, panel)
}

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

#[gpui::test]
fn close_flush_success_closes_window_and_marks_clean_shutdown(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (root, mut window, _, runtime) = load_persistent_root(cx, &paths);
    let weak = root.downgrade();

    assert!(!window.simulate_close());
    root.read_with(cx, |root, _| assert!(root.close_in_progress));
    window.run_until_parked();
    drop(root);
    cx.update(|_| {});
    weak.assert_released();
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();

    let metadata = WorkspaceDatabase::open(&paths)
        .unwrap()
        .metadata()
        .unwrap()
        .unwrap();
    assert!(metadata.clean_shutdown);
}

pub(super) struct ApplicationMarkdownFixture {
    pub(super) _temp: tempfile::TempDir,
    pub(super) paths: AppPaths,
    pub(super) runtime: WorkspaceWriterRuntime,
    pub(super) root: Entity<AppRoot>,
    pub(super) window: VisualTestContext,
    pub(super) markdown: Entity<crate::app_shell::markdown::MarkdownView>,
    pub(super) document: slterm_document::DocumentId,
    pub(super) source: std::path::PathBuf,
}

impl ApplicationMarkdownFixture {
    pub(super) fn update_root<R>(
        &mut self,
        update: impl FnOnce(&mut AppRoot, &mut Window, &mut gpui::Context<'_, AppRoot>) -> R,
    ) -> R {
        root_update(&mut self.window, &self.root, update)
    }

    pub(super) fn shutdown(self, cx: &mut TestAppContext) {
        let ApplicationMarkdownFixture {
            _temp,
            paths,
            runtime,
            root,
            window,
            markdown,
            document,
            source,
        } = self;
        drop(root);
        cx.update(|_| {});
        runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
        drop((_temp, paths, window, markdown, document, source));
    }
}

pub(super) fn application_markdown_fixture(
    cx: &mut TestAppContext,
    autosave: bool,
) -> ApplicationMarkdownFixture {
    let temp = tempfile::tempdir().unwrap();
    let project = temp_project_dir(&temp, "project");
    let source = project.join("note.md");
    std::fs::write(&source, "old\n").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (root, mut window, _, runtime) = load_persistent_root(cx, &paths);
    add_project(&root, &mut window, PROJECT_A, &project);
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
    replace_markdown_source(&markdown, &mut window, Some(0..0), "local ");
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
fn application_global_close_commits_clean_shutdown_before_window_destroy(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let writer_client = runtime.client();
    let (control_started, started) = std::sync::mpsc::sync_channel(1);
    let (release_control, release) = std::sync::mpsc::sync_channel(1);
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_endpoint(
        runtime,
        move || {
            control_started.send(()).unwrap();
            release.recv().unwrap();
            SingleInstanceCleanup::Succeeded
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
        .expect("全局单实例端点必须收到关闭请求");
    root.read_with(cx, |root, _| {
        assert!(!root.close_completed, "全局回执前不得销毁窗口");
        assert_ne!(application_close_phase(root), ClosePhase::Completed);
    });
    // 已销毁窗口的 AnyWindowHandle 更新会失败，直接证明回执前窗口仍有效。
    window.update(|_, _| ());
    assert!(
        !stored_clean_shutdown(&paths),
        "放行全局段前不得提交正常退出"
    );

    release_control.send(()).unwrap();
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(application_close_phase(root), ClosePhase::Completed);
    });
    assert_session_shutdown(&state, panel);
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
    let (_temp, paths) = temp_paths();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let writer_client = runtime.client();
    let mut control_attempts = 0;
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_endpoint(
        runtime,
        move || {
            control_attempts += 1;
            if control_attempts == 1 {
                SingleInstanceCleanup::Failed
            } else {
                SingleInstanceCleanup::Succeeded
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
    assert!(!stored_clean_shutdown(&paths));

    assert!(!window.simulate_close());
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(application_close_phase(root), ClosePhase::Completed);
    });
    assert!(stored_clean_shutdown(&paths));
    assert_eq!(
        global.join().unwrap(),
        crate::app_shell::global_close::GlobalCloseSummary::Completed
    );
}

#[gpui::test]
fn application_global_abandon_closes_without_clean_shutdown(cx: &mut TestAppContext) {
    let (_temp, paths) = temp_paths();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let database = paths.workspace_db_path();
    let mut permissions = std::fs::metadata(&database).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&database, permissions.clone()).unwrap();
    let global = crate::app_shell::global_close::GlobalCloseRuntime::start_with_endpoint(
        runtime,
        || SingleInstanceCleanup::Succeeded,
        || crate::app_shell::FinalCommitDecision::Abandon,
    )
    .unwrap();
    let (root, mut window, _state) =
        open_root_with_persistence_and_global(cx, persistence, global.client());

    assert!(!window.simulate_close());
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        assert!(root.close_completed);
        assert_eq!(application_close_phase(root), ClosePhase::Completed);
    });
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&database, permissions).unwrap();
    assert!(!stored_clean_shutdown(&paths));
    assert_eq!(
        global.join().unwrap(),
        crate::app_shell::global_close::GlobalCloseSummary::Abandoned
    );
}
