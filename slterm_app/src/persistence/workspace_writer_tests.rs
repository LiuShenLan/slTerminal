use std::{str::FromStr, time::Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slterm_workspace::{
    CloseIntent, CloseScope, PanelGroup, PanelGroupId, ProjectId, ProjectSnapshot, RunIntent,
    SideViewId, TerminalId, TerminalMetadata, TerminalRecord, ViewKeyKind, ViewStateRegistry,
    ViewStateSchema,
};
use tempfile::TempDir;

use super::*;
use crate::persistence::close::{
    CloseCommitError, CloseCommitStatus, CloseStoreError, PersistedCloseIntent,
};
use crate::persistence::metadata::RunMarker;
use crate::persistence::workspace::WorkspaceDatabase;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistentState {
    position: u64,
}

fn decode_persistent_state(
    _key: &ViewKey,
    text: &str,
) -> Result<Value, slterm_workspace::ViewStateDecodeError> {
    use slterm_workspace::ViewStateDecodeError::Invalid;

    let state: PersistentState = serde_json::from_str(text).map_err(|_| Invalid)?;
    serde_json::to_value(state).map_err(|_| Invalid)
}

fn registry() -> ViewStateRegistry {
    ViewStateRegistry::new(
        &[ViewKeyKind::SideView, ViewKeyKind::AppSettingsOverlay]
            .map(|kind| ViewStateSchema::new(kind, decode_persistent_state)),
    )
    .unwrap()
}

pub(super) fn fixture(temp: &TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

fn key_for(side_view_id: SideViewId) -> ViewKey {
    ViewKey::SideView { side_view_id }
}

pub(super) fn key() -> ViewKey {
    key_for(SideViewId::Nav)
}

fn state_for(key: &ViewKey, position: u64) -> ViewState {
    ViewState::new(key, json!({"position": position}), &registry()).unwrap()
}

pub(super) fn state(position: u64) -> ViewState {
    state_for(&key(), position)
}

pub(super) fn project_snapshot(name: &str) -> ProjectSnapshot {
    let project_id = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = slterm_workspace::ProjectRegistry::new();
    registry
        .add_project(
            project_id,
            slterm_path::CanonicalPath::new("D:/work/a").unwrap(),
        )
        .unwrap();
    registry.rename_project(project_id, name).unwrap();
    ProjectSnapshot::restore(registry, Vec::new()).unwrap()
}

pub(super) fn close_registration(close_id: &str) -> PersistedCloseIntent {
    PersistedCloseIntent {
        save_completed: false,
        close_id: close_id.to_owned(),
        scope: CloseScope::ApplicationExit,
        store_epoch: "epoch-writer-close".to_owned(),
        intent: CloseIntent::new(Vec::new(), [9; 32]).unwrap(),
        commit_status: CloseCommitStatus::Collected,
    }
}

pub(super) fn begin_close_run(store: &mut WorkspaceDatabase) {
    store
        .begin_run(
            "epoch-writer-close",
            RunMarker {
                run_id: "run-writer-close".to_owned(),
                process_id: 23,
                process_created_at_ms: 789,
            },
        )
        .unwrap();
}

fn terminal_project_snapshot() -> ProjectSnapshot {
    let project_id = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let terminal_id = TerminalId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a").unwrap();
    let mut registry = project_snapshot("terminal").registry().clone();
    let view = ViewKey::Terminal {
        project_id,
        terminal_id,
    };
    registry
        .edit_layout(project_id, |layout| {
            layout.open_first_group(
                PanelGroupId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a").unwrap(),
                PanelGroup::new(vec![view.clone()], view).unwrap(),
            )
        })
        .unwrap();
    let record = TerminalRecord::new(
        terminal_id,
        project_id,
        slterm_path::CanonicalPath::new("D:/work/terminal").unwrap(),
        slterm_path::CanonicalPath::new("C:/shell/pwsh.exe").unwrap(),
        TerminalMetadata::new(Some("构建".to_owned()), None),
        RunIntent::Exited,
    )
    .unwrap();
    ProjectSnapshot::restore(registry, vec![record]).unwrap()
}

fn wait_for_project_name(store: &mut WorkspaceDatabase, name: &str) -> Option<ProjectSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(snapshot) = store.load_project_snapshot()
            && snapshot
                .registry()
                .projects()
                .first()
                .is_some_and(|project| project.display_name() == name)
        {
            return Some(snapshot);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_position_for(store: &WorkspaceDatabase, key: &ViewKey) -> Option<(u64, u64)> {
    store.view_state(key, &registry()).unwrap().map(|stored| {
        let position = stored.state.state()["position"].as_u64().unwrap();
        (position, stored.revision)
    })
}

fn read_position(store: &WorkspaceDatabase) -> Option<(u64, u64)> {
    read_position_for(store, &key())
}

fn wait_for_position_for(store: &WorkspaceDatabase, key: &ViewKey) -> Option<(u64, u64)> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = read_position_for(store, key);
        if current.is_some() || Instant::now() >= deadline {
            return current;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_position(store: &WorkspaceDatabase) -> Option<(u64, u64)> {
    wait_for_position_for(store, &key())
}

fn wait_for_position_value(store: &WorkspaceDatabase, position: u64) -> Option<(u64, u64)> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = read_position(store);
        if current.is_some_and(|(current, _)| current == position) {
            return current;
        }
        if Instant::now() >= deadline {
            return current;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_sidebar_state(store: &WorkspaceDatabase) -> Option<SidebarState> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = store
            .sidebar_state()
            .unwrap()
            .map(|recovery| recovery.state);
        if current.is_some() || Instant::now() >= deadline {
            return current;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_failure(writer: &WorkspaceWriter) -> Option<ViewStateWriteFailure> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match writer.try_recv_failure() {
            Some(WorkspaceWriteFailure::ViewState(failure)) => return Some(failure),
            Some(WorkspaceWriteFailure::ProjectSnapshot(_)) => {
                panic!("ViewState 测试不得收到项目聚合失败")
            }
            Some(WorkspaceWriteFailure::SidebarState(_)) => {
                panic!("ViewState 测试不得收到侧栏组织状态失败")
            }
            Some(WorkspaceWriteFailure::WindowGeometry(_)) => {
                panic!("ViewState 测试不得收到窗口几何失败")
            }
            None if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            None => return None,
        }
    }
}

/// 最终冲刷诊断同时覆盖 ViewState 与项目聚合，不误报为单一状态类型。
#[test]
fn workspace_writer_flush_failure_display_covers_workspace_state() {
    assert_eq!(
        WorkspaceWriterError::FlushFailed.to_string(),
        "工作区状态最终冲刷失败"
    );
}

/// 每个 ViewKey 只写最新状态，且在 500 毫秒去抖到期前不落盘。
#[test]
fn workspace_writer_debounces_view_state_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();

    assert_eq!(VIEW_STATE_DEBOUNCE, Duration::from_millis(500));
    for position in 1..=3 {
        writer.save_view_state(&key(), &state(position)).unwrap();
    }
    assert_eq!(read_position(&observer), None, "去抖到期前不得写盘");

    assert_eq!(wait_for_position(&observer), Some((3, 0)));
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    writer.shutdown().unwrap();
}

/// 侧栏组织状态只写最新版本，且在 500 毫秒去抖到期前不落盘。
#[test]
fn workspace_writer_debounces_sidebar_state_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    assert_eq!(SIDEBAR_STATE_DEBOUNCE, Duration::from_millis(500));
    for width in [260, 300, 333] {
        let mut state = SidebarState::default();
        state.set_width(width);
        client.save_sidebar_state(&state).unwrap();
    }
    assert!(
        observer.sidebar_state().unwrap().is_none(),
        "侧栏组织状态去抖到期前不得写盘"
    );

    let restored = wait_for_sidebar_state(&observer).expect("去抖到期后必须写盘");
    assert_eq!(restored.width(), 333);
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    writer.shutdown().unwrap();
}

/// 侧栏写失败保留最新副本，后续编辑与 shutdown 均可重试。
#[test]
fn sidebar_state_save_failure_retains_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_sidebar_state(&SidebarState::default())
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_sidebar_write BEFORE UPDATE ON app_state \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();

    let mut changed = SidebarState::default();
    changed.set_width(333);
    client.save_sidebar_state(&changed).unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    assert!(matches!(
        writer.try_recv_failure(),
        Some(WorkspaceWriteFailure::SidebarState(
            SidebarStateStoreError::Database(_)
        ))
    ));
    assert_eq!(
        observer.sidebar_state().unwrap().unwrap().state.width(),
        250
    );

    let mut latest = SidebarState::default();
    latest.set_width(344);
    client.save_sidebar_state(&latest).unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_sidebar_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(
        observer.sidebar_state().unwrap().unwrap().state.width(),
        344
    );
}

/// UI client 与外部生命周期 owner 共用同一有界命令队列。
#[test]
fn workspace_writer_client_shares_command_channel() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    client.save_view_state(&key(), &state(7)).unwrap();

    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((7, 0)));
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_close_commit_returns_committed_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    let snapshot = project_snapshot("close-committed");
    let collected = close_registration("close-writer");

    let response = client.commit_close_intent(&snapshot, &collected).unwrap();
    let committed = response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();

    assert_eq!(committed.commit_status, CloseCommitStatus::StateCommitted);
    assert_eq!(observer.load_project_snapshot().unwrap(), snapshot);
    assert_eq!(
        observer.load_close_intent("close-writer").unwrap(),
        Some(committed)
    );
    writer.shutdown().unwrap();
}

/// 强制退出准备经唯一写线程归档并清理未完成关闭事实。
#[test]
fn workspace_writer_prepares_force_exit_archive_and_clear() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let response = client
        .commit_close_intent(
            &project_snapshot("force-exit"),
            &close_registration("close-force"),
        )
        .unwrap();
    response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();

    let outcome = client
        .prepare_force_exit()
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    assert!(outcome.cleared);
    let archive = paths.local_root().join("recovery-abandon");
    assert!(std::fs::read_dir(archive).unwrap().next().is_some());
    assert!(observer.unfinished_close_intents().unwrap().is_empty());
    writer.shutdown_discard().unwrap();
}

/// 正常关闭在最终冲刷后刷新灾难副本，副本可独立打开且含最后快照。
#[test]
fn workspace_writer_shutdown_refreshes_the_disaster_copy() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let expected = project_snapshot("disaster-copy-latest");
    client.save_project_snapshot(&expected).unwrap();
    writer.shutdown().unwrap();

    let mut copy = WorkspaceDatabase::open_path(&paths.workspace_disaster_copy_path()).unwrap();
    assert_eq!(copy.load_project_snapshot().unwrap(), expected);
}

#[test]
fn workspace_writer_close_commit_supersedes_pending_project_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    let closed = project_snapshot("closed-after-pending");
    client
        .save_project_snapshot(&project_snapshot("old-pending"))
        .unwrap();
    let response = client
        .commit_close_intent(&closed, &close_registration("close-pending"))
        .unwrap();
    response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();

    writer.flush().unwrap();

    assert_eq!(observer.load_project_snapshot().unwrap(), closed);
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_close_commit_supersedes_final_project_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    let closed = project_snapshot("closed-after-final");
    client
        .save_final_project_snapshot(&project_snapshot("old-final"))
        .unwrap();
    let response = client
        .commit_close_intent(&closed, &close_registration("close-final"))
        .unwrap();
    response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();

    writer.flush().unwrap();

    assert_eq!(observer.load_project_snapshot().unwrap(), closed);
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_failed_close_commit_preserves_pending_project_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let conflicting = close_registration("close-conflict");
    observer.register_close_intent(&conflicting).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    let pending = project_snapshot("pending-after-conflict");
    client.save_project_snapshot(&pending).unwrap();
    let response = client
        .commit_close_intent(&project_snapshot("closed-conflict"), &conflicting)
        .unwrap();

    assert!(matches!(
        response.recv_timeout(Duration::from_secs(3)).unwrap(),
        Err(CloseCommitError::Close(CloseStoreError::CloseIdConflict))
    ));
    writer.flush().unwrap();
    assert_eq!(observer.load_project_snapshot().unwrap(), pending);
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_failed_close_commit_preserves_final_project_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let conflicting = close_registration("close-final-conflict");
    observer.register_close_intent(&conflicting).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    let final_snapshot = project_snapshot("final-after-conflict");
    client.save_final_project_snapshot(&final_snapshot).unwrap();
    let response = client
        .commit_close_intent(&project_snapshot("closed-final-conflict"), &conflicting)
        .unwrap();

    assert!(matches!(
        response.recv_timeout(Duration::from_secs(3)).unwrap(),
        Err(CloseCommitError::Close(CloseStoreError::CloseIdConflict))
    ));
    writer.flush().unwrap();
    assert_eq!(observer.load_project_snapshot().unwrap(), final_snapshot);
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_close_commit_queue_full_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();
    client.save_view_state(&key(), &state(1)).unwrap();
    std::thread::sleep(VIEW_STATE_DEBOUNCE + Duration::from_millis(100));
    let snapshot = project_snapshot("queued-close");
    let mut responses = Vec::new();
    for index in 0..COMMAND_CAPACITY {
        responses.push(
            client
                .commit_close_intent(
                    &snapshot,
                    &close_registration(&format!("close-queued-{index}")),
                )
                .unwrap(),
        );
    }

    assert!(matches!(
        client.commit_close_intent(&snapshot, &close_registration("close-overflow")),
        Err(WorkspaceWriterError::QueueFull)
    ));

    observer
        .database
        .connection
        .execute_batch("ROLLBACK")
        .unwrap();
    writer.shutdown().unwrap();
    for response in responses {
        assert_eq!(
            response.recv().unwrap().unwrap().commit_status,
            CloseCommitStatus::StateCommitted
        );
    }
}

#[test]
fn workspace_writer_close_commit_disconnect_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    writer.shutdown().unwrap();

    assert!(matches!(
        client.commit_close_intent(
            &project_snapshot("disconnected-close"),
            &close_registration("close-disconnected"),
        ),
        Err(WorkspaceWriterError::Stopped)
    ));
}

#[test]
fn workspace_writer_flushes_terminal_metadata_with_project_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let expected = terminal_project_snapshot();

    writer.client().save_project_snapshot(&expected).unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(observer.load_project_snapshot().unwrap(), expected);
    writer.shutdown().unwrap();
}

/// 立即提交回执只在事务提交后返回，并覆盖同代去抖副本。
#[test]
fn immediate_project_snapshot_commit_acknowledges_after_the_transaction() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    let expected = project_snapshot("immediate");
    let receipt = client.commit_project_snapshot(&expected).unwrap();
    receipt
        .recv_timeout(Duration::from_secs(5))
        .expect("回执不得断连")
        .expect("回执必须携带真实事务结果");
    assert_eq!(observer.load_project_snapshot().unwrap(), expected);

    client
        .save_project_snapshot(&project_snapshot("debounced"))
        .unwrap();
    let newer = project_snapshot("newer");
    let receipt = client.commit_project_snapshot(&newer).unwrap();
    receipt
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        newer,
        "旧去抖副本不得在立即提交后反写"
    );
    writer.shutdown().unwrap();
}

#[test]
fn workspace_writer_debounces_project_snapshot_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    assert_eq!(PROJECT_SNAPSHOT_DEBOUNCE, Duration::from_secs(2));
    for name in ["first", "second", "third"] {
        client
            .save_project_snapshot(&project_snapshot(name))
            .unwrap();
    }
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        ProjectSnapshot::default(),
        "项目聚合去抖到期前不得写盘"
    );

    assert_eq!(
        wait_for_project_name(&mut observer, "third"),
        Some(project_snapshot("third"))
    );
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    writer.shutdown().unwrap();
}

/// 项目聚合写失败保留最新副本，后续提交重试，shutdown 最终冲刷。
#[test]
fn project_snapshot_save_failure_retains_latest_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_project_write BEFORE UPDATE ON projects \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();

    writer
        .save_project_snapshot(&project_snapshot("changed"))
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    assert!(matches!(
        writer.try_recv_failure(),
        Some(WorkspaceWriteFailure::ProjectSnapshot(
            ProjectStoreError::Database(_)
        ))
    ));
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("original")
    );

    writer
        .save_project_snapshot(&project_snapshot("latest"))
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("original")
    );

    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_project_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("latest")
    );
}

/// 项目快照提交遇到有界队列满时同步拒收，排水后可重试最新副本。
#[test]
fn project_snapshot_queue_full_allows_later_retry() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();
    client
        .save_project_snapshot(&project_snapshot("blocked"))
        .unwrap();
    std::thread::sleep(PROJECT_SNAPSHOT_DEBOUNCE + Duration::from_millis(100));

    for index in 0..COMMAND_CAPACITY {
        client
            .save_project_snapshot(&project_snapshot(&format!("queued-{index}")))
            .unwrap();
    }
    assert!(matches!(
        client.save_project_snapshot(&project_snapshot("overflow")),
        Err(WorkspaceWriterError::QueueFull)
    ));

    observer
        .database
        .connection
        .execute_batch("ROLLBACK")
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot(&format!("queued-{}", COMMAND_CAPACITY - 1))
    );

    client
        .save_project_snapshot(&project_snapshot("after-drain"))
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("after-drain")
    );
}

/// 普通队列未接收的项目终态仍经独立通道在退出时提交。
#[test]
fn final_project_snapshot_is_submitted_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    client
        .save_final_project_snapshot(&project_snapshot("final"))
        .unwrap();
    writer.shutdown().unwrap();

    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("final")
    );
}

/// 命令发送端全部断开时，写线程仍在退出前冲刷未到期项目快照。
#[test]
fn project_snapshot_disconnect_flushes_pending_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    let (commands, receiver) = mpsc::sync_channel(COMMAND_CAPACITY);
    let (failures, _failure_receiver) = mpsc::sync_channel(1);
    let (startup, started) = mpsc::sync_channel(1);
    let (_final_views, final_view_receiver) = mpsc::sync_channel(COMMAND_CAPACITY);
    let (_final_sidebar, final_sidebar_receiver) = mpsc::sync_channel(1);
    let (_final_project, final_project_receiver) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        run(
            paths,
            receiver,
            failures,
            startup,
            FinalStateReceivers {
                view_states: final_view_receiver,
                sidebar_state: final_sidebar_receiver,
                project_snapshot: final_project_receiver,
            },
        )
    });
    started.recv().unwrap().unwrap();
    commands
        .send(Command::SaveProjectSnapshot {
            snapshot: Box::new(project_snapshot("disconnected")),
        })
        .unwrap();

    drop(commands);
    worker.join().unwrap();

    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("disconnected")
    );
}

/// 项目失败不撤销 ViewState 的独立定时唤醒，混合冲刷分别计数。
#[test]
fn project_failure_preserves_view_state_schedule_and_mixed_report() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(7)).unwrap();
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_project_write BEFORE UPDATE ON projects \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    writer.save_view_state(&key(), &state(8)).unwrap();
    writer
        .save_project_snapshot(&project_snapshot("changed"))
        .unwrap();

    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 1,
        }
    );
    assert_eq!(read_position(&observer), Some((8, 1)));
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("original")
    );
    assert!(matches!(
        writer.try_recv_failure(),
        Some(WorkspaceWriteFailure::ProjectSnapshot(
            ProjectStoreError::Database(_)
        ))
    ));

    writer.save_view_state(&key(), &state(9)).unwrap();
    assert_eq!(wait_for_position_value(&observer, 9), Some((9, 2)));
    assert!(writer.try_recv_failure().is_none());
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("original")
    );

    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_project_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((9, 2)));
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("changed")
    );
}

/// 转发器逐条发出通知，并在失败通道关闭后退出。
#[test]
fn workspace_failure_forwarder_relays_and_stops() {
    let (failure_tx, failure_rx) = mpsc::sync_channel(2);
    let (event_tx, event_rx) = mpsc::channel();
    let forwarder = spawn_workspace_failure_forwarder(failure_rx, move || {
        let _ = event_tx.send(());
    })
    .unwrap();

    let failures = [
        WorkspaceWriteFailure::ViewState(ViewStateWriteFailure {
            key: key(),
            error: ViewStateStoreError::CorruptRecord,
        }),
        WorkspaceWriteFailure::ProjectSnapshot(ProjectStoreError::CorruptRecord),
    ];
    for failure in failures {
        failure_tx.send(failure).unwrap();
        event_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    drop(failure_tx);

    assert!(event_rx.try_recv().is_err());
    forwarder.join().unwrap();
}

/// 失败接收端可移交壳事件转发器，writer owner 仍负责退出冲刷。
#[test]
fn workspace_writer_failure_receiver_is_transferable() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(7)).unwrap();
    let mut writer = WorkspaceWriter::start(paths).unwrap();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_view_state_write BEFORE UPDATE ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    let failures = writer.take_failure_receiver().unwrap();
    assert!(writer.try_recv_failure().is_none());

    writer.save_view_state(&key(), &state(8)).unwrap();

    let failure = failures.recv_timeout(Duration::from_secs(3)).unwrap();
    let WorkspaceWriteFailure::ViewState(failure) = failure else {
        panic!("ViewState 测试不得收到项目聚合失败");
    };
    assert_eq!(failure.key(), &key());
    assert!(matches!(failure.error(), ViewStateStoreError::Database(_)));
    drop(failures);
    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_view_state_write")
        .unwrap();
    writer.shutdown().unwrap();
    assert_eq!(read_position(&observer), Some((8, 1)));
}

/// 写失败保留最新待写副本；后续修改重试，shutdown 在退出前再次冲刷。
#[test]
fn view_state_save_failure_retains_memory() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(7)).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_view_state_write BEFORE UPDATE ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();

    writer.save_view_state(&key(), &state(8)).unwrap();
    let failure = wait_for_failure(&writer);
    assert!(failure.is_some(), "后台写失败必须产生非阻塞通知");
    let failure = failure.unwrap();
    assert_eq!(failure.key(), &key());
    assert!(matches!(failure.error(), ViewStateStoreError::Database(_)));
    assert_eq!(read_position(&observer), Some((7, 0)));

    writer.save_view_state(&key(), &state(9)).unwrap();
    assert!(
        wait_for_failure(&writer).is_some(),
        "后续修改必须重试仍待写的最新状态"
    );
    assert_eq!(read_position(&observer), Some((7, 0)));
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    assert_eq!(read_position(&observer), Some((7, 0)));

    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_view_state_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((9, 1)));
}

/// 键与 DTO 类型不匹配时同步拒绝，不能进入后台待写队列。
#[test]
fn workspace_writer_rejects_mismatched_state_before_queueing() {
    let temp = tempfile::tempdir().unwrap();
    let writer = WorkspaceWriter::start(fixture(&temp)).unwrap();
    let mismatched = state_for(&ViewKey::AppSettingsOverlay, 1);

    assert!(matches!(
        writer.save_view_state(&key(), &mismatched),
        Err(WorkspaceWriterError::ViewState(ViewStateError::KeyMismatch))
    ));
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    writer.shutdown().unwrap();
}

/// 数据库在写线程内打开失败时，启动方收到分类错误且线程被回收。
#[test]
fn workspace_writer_start_reports_open_failure() {
    let temp = tempfile::tempdir().unwrap();
    let local = temp.path().join("local");
    std::fs::write(&local, "not a directory").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), local).unwrap();

    assert!(matches!(
        WorkspaceWriter::start(paths),
        Err(WorkspaceWriterError::Open(DatabaseError::Io(_)))
    ));
}

/// 有界队列满时非阻塞拒收；调用方可保留原状态并在排水后重试。
#[test]
fn workspace_writer_queue_full_allows_later_retry() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(1)).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    observer
        .database
        .connection
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();
    writer.save_view_state(&key(), &state(2)).unwrap();
    std::thread::sleep(VIEW_STATE_DEBOUNCE + Duration::from_millis(100));

    for position in 3..3 + COMMAND_CAPACITY as u64 {
        writer.save_view_state(&key(), &state(position)).unwrap();
    }
    assert!(matches!(
        writer.save_view_state(&key(), &state(999)),
        Err(WorkspaceWriterError::QueueFull)
    ));

    observer
        .database
        .connection
        .execute_batch("ROLLBACK")
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((66, 2)));
    assert!(writer.try_recv_failure().is_none());

    writer.save_view_state(&key(), &state(999)).unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((999, 3)));
}

/// 单键写失败保留自身待写副本，不阻塞或驱逐其他 ViewKey 的保存。
#[test]
fn workspace_writer_failure_isolated_to_one_view_key() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    let explorer = key_for(SideViewId::Explorer);
    observer.save_view_state(&key(), &state(7)).unwrap();
    observer
        .save_view_state(&explorer, &state_for(&explorer, 20))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let trigger = format!(
        "CREATE TRIGGER reject_nav_write BEFORE UPDATE ON view_states \
         WHEN OLD.view_key = '{}' \
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        key().to_canonical_json().unwrap()
    );
    observer
        .database
        .connection
        .execute_batch(&trigger)
        .unwrap();

    writer.save_view_state(&key(), &state(8)).unwrap();
    writer
        .save_view_state(&explorer, &state_for(&explorer, 21))
        .unwrap();
    let failure = wait_for_failure(&writer);
    assert!(failure.is_some(), "失败视图必须产生通知");
    assert_eq!(failure.unwrap().key(), &key());
    assert_eq!(wait_for_position_for(&observer, &explorer), Some((21, 1)));
    assert_eq!(read_position(&observer), Some((7, 0)));

    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_nav_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(read_position(&observer), Some((8, 1)));
    assert_eq!(read_position_for(&observer, &explorer), Some((21, 1)));
}

fn geometry_at(x: f32) -> crate::windowing::geometry::WindowGeometry {
    crate::windowing::geometry::WindowGeometry {
        x,
        y: 40.0,
        width: 1000.0,
        height: 700.0,
        maximized: false,
        display: None,
    }
}

fn wait_for_window_geometry(
    store: &WorkspaceDatabase,
    machine_key: &str,
) -> Option<crate::windowing::geometry::WindowGeometry> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current = store.window_geometry(machine_key).unwrap();
        if current.is_some() || Instant::now() >= deadline {
            return current;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 窗口几何只写最新版本，且在 500 毫秒去抖到期前不落盘。
#[test]
fn workspace_writer_debounces_window_geometry_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();

    assert_eq!(WINDOW_GEOMETRY_DEBOUNCE, Duration::from_millis(500));
    for x in [100.0, 200.0, 300.0] {
        client
            .save_window_geometry("machine-a", &geometry_at(x))
            .unwrap();
    }
    assert!(
        observer.window_geometry("machine-a").unwrap().is_none(),
        "窗口几何去抖到期前不得写盘"
    );

    let restored = wait_for_window_geometry(&observer, "machine-a").expect("去抖到期后必须写盘");
    assert_eq!(restored.x, 300.0);
    assert_eq!(writer.flush().unwrap(), WorkspaceFlushReport::default());
    writer.shutdown().unwrap();
}

/// 窗口几何写失败保留最新副本，后续 flush 重试成功。
#[test]
fn window_geometry_save_failure_retains_latest() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_window_geometry("machine-a", &geometry_at(50.0))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_window_geometry_write BEFORE UPDATE ON window_geometry \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();

    client
        .save_window_geometry("machine-a", &geometry_at(400.0))
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 0,
            failed: 1,
        }
    );
    assert!(matches!(
        writer.try_recv_failure(),
        Some(WorkspaceWriteFailure::WindowGeometry(_))
    ));
    assert_eq!(
        observer.window_geometry("machine-a").unwrap().unwrap().x,
        50.0
    );

    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_window_geometry_write")
        .unwrap();
    assert_eq!(
        writer.shutdown().unwrap(),
        WorkspaceFlushReport {
            written: 1,
            failed: 0,
        }
    );
    assert_eq!(
        observer.window_geometry("machine-a").unwrap().unwrap().x,
        400.0
    );
}

/// 未显式 shutdown 时，Drop 仍先冲刷待写状态并回收线程。
#[test]
fn workspace_writer_drop_flushes_pending_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    writer.save_view_state(&key(), &state(11)).unwrap();

    drop(writer);

    assert_eq!(read_position(&observer), Some((11, 0)));
}

/// 运行期备份恢复登记经唯一写线程完成，材料与请求同批落定。
#[test]
fn writer_stages_backup_restore_request() {
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    {
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run(
                "epoch-backup-stage",
                RunMarker {
                    run_id: "run-backup-stage".to_owned(),
                    process_id: 9,
                    process_created_at_ms: 11,
                },
            )
            .unwrap();
    }
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let archive = crate::encrypted_backup::BackupArchive {
        manifest: crate::encrypted_backup::BackupManifest {
            version: 1,
            categories: vec![crate::encrypted_backup::BackupCategory::Settings],
        },
        entries: vec![crate::encrypted_backup::BackupEntry {
            category: crate::encrypted_backup::BackupCategory::Settings,
            name: "settings.json".to_owned(),
            bytes: br#"{"appearance":{"theme":"Nord"}}"#.to_vec().into(),
        }],
    };
    let selection = crate::encrypted_backup::BackupSelection::from_categories([
        crate::encrypted_backup::BackupCategory::Settings,
    ]);
    let request = client
        .stage_backup_restore(&archive, selection)
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(
        request.status,
        crate::persistence::maintenance_request::MaintenanceRequestStatus::Prepared
    );
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    assert!(
        observer
            .maintenance_request(&request.request_id)
            .unwrap()
            .is_some()
    );
    writer.shutdown().unwrap();
}

/// 工作区备份收集：统一从写线程读取持久事实，几何按机器匹配。
#[test]
fn workspace_backup_collection_reads_persisted_facts_on_the_writer() {
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    client
        .save_project_snapshot(&project_snapshot("collected"))
        .unwrap();
    client.save_view_state(&key(), &state(9)).unwrap();
    let sidebar = SidebarState::default();
    client.save_sidebar_state(&sidebar).unwrap();
    let geometry = WindowGeometry {
        x: 7.0,
        y: 8.0,
        width: 900.0,
        height: 600.0,
        maximized: false,
        display: None,
    };
    client.save_window_geometry("machine-a", &geometry).unwrap();
    let flushed = client.flush().unwrap().recv().unwrap();
    assert_eq!(flushed.failed, 0);

    let parts = client
        .collect_workspace_parts("machine-a")
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(
        parts.snapshot.registry().projects()[0].display_name(),
        "collected"
    );
    assert_eq!(parts.view_states.len(), 1);
    assert!(parts.view_states[0].0.contains("side_view"));
    assert!(parts.sidebar.is_some());
    assert_eq!(parts.window_geometry.unwrap().x, 7.0);

    let other = client
        .collect_workspace_parts("machine-b")
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(other.window_geometry.is_none(), "跨机几何不得收集");
    writer.shutdown().unwrap();
}

#[test]
fn commit_project_snapshot_failure_preserves_debounced_copy() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer
        .save_project_snapshot(&project_snapshot("seed"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_project_write BEFORE UPDATE ON projects \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    client
        .save_project_snapshot(&project_snapshot("old"))
        .unwrap();
    let error = client
        .commit_project_snapshot(&project_snapshot("new"))
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(error.is_err());
    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_project_write")
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(
        observer.load_project_snapshot().unwrap(),
        project_snapshot("old"),
        "立即提交失败必须保留旧去抖副本"
    );
    writer.shutdown().unwrap();
}

#[test]
fn flush_dependent_commands_propagate_failure() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_view_insert BEFORE INSERT ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
        )
        .unwrap();
    client.save_view_state(&key(), &state(8)).unwrap();
    let collected = client
        .collect_workspace_parts("machine-a")
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(collected.is_err(), "冲刷失败不得返回旧持久事实");
    let listed = client
        .list_recovery_points()
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(listed.is_err(), "冲刷失败不得列出恢复点");
    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_view_insert")
        .unwrap();
    writer.shutdown().unwrap();
}

#[test]
fn discard_prepared_request_keeps_request_when_staged_material_remains() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut store);
    let request = crate::persistence::maintenance_request::MaintenanceRequest {
        request_id: "request-discard".into(),
        kind: "backup.restore".into(),
        status: crate::persistence::maintenance_request::MaintenanceRequestStatus::Prepared,
        staged_fingerprint: [3; 32],
        store_epoch: "epoch-writer-close".into(),
        staged_path: "maintenance/staged.restore".into(),
    };
    store.register_maintenance_request(&request).unwrap();
    let staged = paths.local_root().join(&request.staged_path);
    std::fs::create_dir_all(&staged).unwrap();
    std::fs::write(staged.join("keep"), b"x").unwrap();
    assert!(discard_prepared_request(&mut store, &paths, "request-discard").is_err());
    assert!(
        store
            .maintenance_request("request-discard")
            .unwrap()
            .is_some(),
        "材料未删除时请求必须保留"
    );
    std::fs::remove_dir_all(&staged).unwrap();
    discard_prepared_request(&mut store, &paths, "request-discard").unwrap();
    assert!(
        store
            .maintenance_request("request-discard")
            .unwrap()
            .is_none()
    );
}

#[test]
fn workspace_writer_keys_window_geometry_by_machine() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    client
        .save_window_geometry("machine-a", &geometry_at(111.0))
        .unwrap();
    client
        .save_window_geometry("machine-b", &geometry_at(222.0))
        .unwrap();
    assert_eq!(
        writer.flush().unwrap(),
        WorkspaceFlushReport {
            written: 2,
            failed: 0
        }
    );
    assert_eq!(
        observer.window_geometry("machine-a").unwrap().unwrap().x,
        111.0
    );
    assert_eq!(
        observer.window_geometry("machine-b").unwrap().unwrap().x,
        222.0
    );
    writer.shutdown().unwrap();
}

#[test]
fn delete_side_view_state_failure_keeps_pending_and_drains_final_states() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(7)).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    observer
        .database
        .connection
        .execute_batch(
            "CREATE TRIGGER reject_view_delete BEFORE DELETE ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END;",
        )
        .unwrap();
    client.save_view_state(&key(), &state(8)).unwrap();
    let result = client
        .delete_side_view_state(SideViewId::Nav)
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    assert!(result.is_err());
    observer
        .database
        .connection
        .execute_batch("DROP TRIGGER reject_view_delete")
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(
        read_position(&observer),
        Some((8, 1)),
        "删除失败不得丢失待写副本"
    );
    writer.shutdown().unwrap();

    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    observer.save_view_state(&key(), &state(7)).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    client.save_final_view_state(&key(), &state(9)).unwrap();
    let deleted = client
        .delete_side_view_state(SideViewId::Nav)
        .unwrap()
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert!(deleted);
    writer.flush().unwrap();
    assert!(
        observer.view_state(&key(), &registry()).unwrap().is_none(),
        "已排队同键终态不得在删除后复活记录"
    );
    writer.shutdown().unwrap();
}

#[test]
fn shutdown_reports_disaster_copy_refresh_failure() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    std::fs::create_dir_all(paths.workspace_disaster_copy_path()).unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    let error = writer.shutdown().unwrap_err();
    assert!(
        matches!(error, WorkspaceWriterError::DisasterCopy(_)),
        "灾难副本刷新失败必须显式上抛: {error:?}"
    );
}
