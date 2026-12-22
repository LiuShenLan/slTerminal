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
use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};
use crate::persistence::metadata::RunMarker;
use crate::persistence::test_support::{drop_trigger, inject_update_failure, project_snapshot_of};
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

const WRITTEN: WorkspaceFlushReport = WorkspaceFlushReport {
    written: 1,
    failed: 0,
};
const FAILED: WorkspaceFlushReport = WorkspaceFlushReport {
    written: 0,
    failed: 1,
};
const MIXED: WorkspaceFlushReport = WorkspaceFlushReport {
    written: 1,
    failed: 1,
};

fn open_writer(temp: &TempDir) -> (AppPaths, WorkspaceDatabase, WorkspaceWriter) {
    let paths = fixture(temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    (paths, observer, writer)
}

fn open_closed_writer(temp: &TempDir) -> (AppPaths, WorkspaceDatabase, WorkspaceWriter) {
    let paths = fixture(temp);
    let mut observer = WorkspaceDatabase::open(&paths).unwrap();
    begin_close_run(&mut observer);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    (paths, observer, writer)
}

fn observer_fixture(temp: &TempDir) -> (AppPaths, WorkspaceDatabase) {
    let paths = fixture(temp);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    (paths, observer)
}

fn start_writer(paths: AppPaths) -> (WorkspaceWriter, WorkspaceWriterClient) {
    let writer = WorkspaceWriter::start(paths).unwrap();
    let client = writer.client();
    (writer, client)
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

fn wait_until<T>(
    timeout: Duration,
    mut read: impl FnMut() -> Option<T>,
    ready: impl Fn(&T) -> bool,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        let current = read();
        if current.as_ref().is_some_and(&ready) || Instant::now() >= deadline {
            return current;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_project_name(store: &mut WorkspaceDatabase, name: &str) -> Option<ProjectSnapshot> {
    wait_until(
        Duration::from_secs(4),
        || store.load_project_snapshot().ok(),
        |snapshot| {
            snapshot
                .registry()
                .projects()
                .first()
                .is_some_and(|project| project.display_name() == name)
        },
    )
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
    wait_until(
        Duration::from_secs(3),
        || read_position_for(store, key),
        |_| true,
    )
}

fn wait_for_position(store: &WorkspaceDatabase) -> Option<(u64, u64)> {
    wait_for_position_for(store, &key())
}

fn wait_for_position_value(store: &WorkspaceDatabase, position: u64) -> Option<(u64, u64)> {
    wait_until(
        Duration::from_secs(3),
        || read_position(store),
        |(current, _)| *current == position,
    )
}

fn wait_for_sidebar_state(store: &WorkspaceDatabase) -> Option<SidebarState> {
    wait_until(
        Duration::from_secs(3),
        || {
            store
                .sidebar_state()
                .unwrap()
                .map(|recovery| recovery.state)
        },
        |_| true,
    )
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
    let (_paths, observer, writer) = open_writer(&temp);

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
    let (_paths, observer, writer) = open_writer(&temp);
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

/// UI client 与外部生命周期 owner 共用同一有界命令队列。
#[test]
fn workspace_writer_close_commit_returns_committed_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let (_paths, mut observer, writer) = open_closed_writer(&temp);
    let client = writer.client();
    let snapshot = project_snapshot("close-committed");
    let collected = close_registration("close-writer");

    let response = client.commit_close_intent(&snapshot, &collected).unwrap();
    let committed = response
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();

    assert_eq!(committed.commit_status, CloseCommitStatus::StateCommitted);
    assert_eq!(project_snapshot_of(&mut observer), snapshot);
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
    let (paths, mut observer) = observer_fixture(&temp);
    begin_close_run(&mut observer);
    let (writer, client) = start_writer(paths.clone());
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
    let (writer, client) = start_writer(paths.clone());
    let expected = project_snapshot("disaster-copy-latest");
    client.save_project_snapshot(&expected).unwrap();
    writer.shutdown().unwrap();

    let mut copy = WorkspaceDatabase::open_path(&paths.workspace_disaster_copy_path()).unwrap();
    assert_eq!(project_snapshot_of(&mut copy), expected);
}

#[test]
fn workspace_writer_close_commit_supersedes_queued_project_snapshot() {
    for (final_snapshot, queued, close_id, closed_name) in [
        (
            false,
            "old-pending",
            "close-pending",
            "closed-after-pending",
        ),
        (true, "old-final", "close-final", "closed-after-final"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (_paths, mut observer, writer) = open_closed_writer(&temp);
        let client = writer.client();
        let closed = project_snapshot(closed_name);
        if final_snapshot {
            client
                .save_final_project_snapshot(&project_snapshot(queued))
                .unwrap();
        } else {
            client
                .save_project_snapshot(&project_snapshot(queued))
                .unwrap();
        }
        let response = client
            .commit_close_intent(&closed, &close_registration(close_id))
            .unwrap();
        response
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();

        writer.flush().unwrap();

        assert_eq!(project_snapshot_of(&mut observer), closed);
        writer.shutdown().unwrap();
    }
}

#[test]
fn workspace_writer_close_commit_queue_full_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let (_paths, observer, writer) = open_closed_writer(&temp);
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
    let (_paths, _observer, writer) = open_closed_writer(&temp);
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
fn workspace_writer_debounces_project_snapshot_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let (_paths, mut observer, writer) = open_writer(&temp);
    let client = writer.client();

    assert_eq!(PROJECT_SNAPSHOT_DEBOUNCE, Duration::from_secs(2));
    for name in ["first", "second", "third"] {
        client
            .save_project_snapshot(&project_snapshot(name))
            .unwrap();
    }
    assert_eq!(
        project_snapshot_of(&mut observer),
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
    let (paths, mut observer) = observer_fixture(&temp);
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let writer = WorkspaceWriter::start(paths).unwrap();
    inject_update_failure(
        &observer.database.connection,
        "reject_project_write",
        "projects",
    );

    writer
        .save_project_snapshot(&project_snapshot("changed"))
        .unwrap();
    assert_eq!(writer.flush().unwrap(), FAILED);
    assert!(matches!(
        writer.try_recv_failure(),
        Some(WorkspaceWriteFailure::ProjectSnapshot(
            ProjectStoreError::Database(_)
        ))
    ));
    assert_eq!(
        project_snapshot_of(&mut observer),
        project_snapshot("original")
    );

    writer
        .save_project_snapshot(&project_snapshot("latest"))
        .unwrap();
    assert_eq!(writer.flush().unwrap(), FAILED);
    assert_eq!(
        project_snapshot_of(&mut observer),
        project_snapshot("original")
    );

    drop_trigger(&observer.database.connection, "reject_project_write");
    assert_eq!(writer.shutdown().unwrap(), WRITTEN);
    assert_eq!(
        project_snapshot_of(&mut observer),
        project_snapshot("latest")
    );
}

/// 普通队列未接收的项目终态仍经独立通道在退出时提交。
#[test]
fn final_project_snapshot_is_submitted_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut observer) = observer_fixture(&temp);
    observer
        .save_project_snapshot(&project_snapshot("original"))
        .unwrap();
    let (writer, client) = start_writer(paths);

    client
        .save_final_project_snapshot(&project_snapshot("final"))
        .unwrap();
    writer.shutdown().unwrap();

    assert_eq!(
        project_snapshot_of(&mut observer),
        project_snapshot("final")
    );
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
    wait_until(
        Duration::from_secs(3),
        || store.window_geometry(machine_key).unwrap(),
        |_| true,
    )
}

/// 窗口几何只写最新版本，且在 500 毫秒去抖到期前不落盘。
#[test]
fn workspace_writer_debounces_window_geometry_to_latest() {
    let temp = tempfile::tempdir().unwrap();
    let (_paths, observer, writer) = open_writer(&temp);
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

#[test]
fn workspace_writer_keys_window_geometry_by_machine() {
    let temp = tempfile::tempdir().unwrap();
    let (_paths, observer, writer) = open_writer(&temp);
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
    let (paths, mut observer) = observer_fixture(&temp);
    observer.save_view_state(&key(), &state(7)).unwrap();
    let (writer, client) = start_writer(paths);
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
    drop_trigger(&observer.database.connection, "reject_view_delete");
    writer.flush().unwrap();
    assert_eq!(
        read_position(&observer),
        Some((8, 1)),
        "删除失败不得丢失待写副本"
    );
    writer.shutdown().unwrap();

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut observer) = observer_fixture(&temp);
    observer.save_view_state(&key(), &state(7)).unwrap();
    let (writer, client) = start_writer(paths);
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
