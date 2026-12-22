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
