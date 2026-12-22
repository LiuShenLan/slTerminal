use std::str::FromStr;

use serde_json::json;
use slterm_agents::AgentSession;
use slterm_document::DocumentId;
use slterm_path::{CanonicalPath, FileIdentity, ResolvedPath};
use slterm_workspace::{
    PanelGroup, PanelGroupId, Project, ProjectId, ProjectLayout, ProjectRegistry,
    ProjectRootStatus, ProjectSnapshot, RunIntent, SideViewId, TerminalId, TerminalMetadata,
    TerminalRecord, ViewKey, ViewState,
};
use tempfile::TempDir;

use super::*;
use crate::persistence::test_support::app_paths;
use ProjectStoreError::*;

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const GROUP_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2b";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";
const TERMINAL_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2c";
const DOCUMENT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";

fn open_store(temp: &TempDir) -> WorkspaceDatabase {
    WorkspaceDatabase::open(&app_paths(temp)).unwrap()
}

fn project_id(text: &str) -> ProjectId {
    ProjectId::from_str(text).unwrap()
}

fn root(text: &str) -> CanonicalPath {
    CanonicalPath::new(text).unwrap()
}

fn terminal_view(project: &str, terminal: &str) -> ViewKey {
    ViewKey::Terminal {
        project_id: project_id(project),
        terminal_id: TerminalId::from_str(terminal).unwrap(),
    }
}

fn record(
    project: &str,
    terminal: &str,
    custom_title: Option<&str>,
    agent: Option<AgentSession>,
) -> TerminalRecord {
    TerminalRecord::new(
        TerminalId::from_str(terminal).unwrap(),
        project_id(project),
        root("D:/work/terminal"),
        root("C:/shell/pwsh.exe"),
        TerminalMetadata::new(custom_title.map(str::to_owned), agent),
        RunIntent::Exited,
    )
    .unwrap()
}

fn snapshot_with_everything() -> (ProjectSnapshot, DocumentId) {
    let view_a = terminal_view(PROJECT_A, TERMINAL_A);
    let layout_a = ProjectLayout::new(
        project_id(PROJECT_A),
        PanelGroupId::from_str(GROUP_A).unwrap(),
        PanelGroup::new(vec![view_a.clone()], view_a).unwrap(),
    )
    .unwrap();
    let project_a = Project::restore(
        project_id(PROJECT_A),
        root("D:/work/a"),
        "alpha".to_owned(),
        layout_a,
        ProjectRootStatus::Inaccessible,
    )
    .unwrap();
    let project_b = Project::restore(
        project_id(PROJECT_B),
        root("D:/work/b"),
        "beta".to_owned(),
        ProjectLayout::empty(project_id(PROJECT_B)),
        ProjectRootStatus::RelocationRequired,
    )
    .unwrap();
    let registry =
        ProjectRegistry::restore(vec![project_a, project_b], Some(project_id(PROJECT_B))).unwrap();
    let document = DocumentId::from_str(DOCUMENT_A).unwrap();
    let location = ResolvedPath::new(
        root("D:/work/shared.txt"),
        Some(FileIdentity {
            volume: 7,
            file: u128::MAX,
        }),
    );
    let base = ProjectSnapshot::restore_with_documents(
        registry,
        vec![record(
            PROJECT_A,
            TERMINAL_A,
            Some("build"),
            Some(AgentSession {
                source: "claude".into(),
                session_id: Some("session-1".into()),
                session_file: Some("D:/agents/session.json".into()),
            }),
        )],
        Vec::new(),
    )
    .unwrap();
    let (with_editor, _) = base
        .with_opened_document(
            project_id(PROJECT_A),
            PanelGroupId::from_str(GROUP_A).unwrap(),
            document,
            location,
        )
        .unwrap();
    (with_editor, document)
}

#[test]
fn project_snapshot_round_trips_all_records() {
    let temp = tempfile::tempdir().unwrap();
    let (snapshot, _) = snapshot_with_everything();
    let mut store = open_store(&temp);
    store.save_project_snapshot(&snapshot).unwrap();
    drop(store);

    let mut reopened = open_store(&temp);
    assert_eq!(reopened.load_project_snapshot().unwrap(), snapshot);
    assert_eq!(
        reopened
            .load_project_snapshot()
            .unwrap()
            .documents()
            .count(),
        1
    );
    assert_eq!(
        reopened
            .load_project_snapshot()
            .unwrap()
            .registry()
            .active(),
        Some(project_id(PROJECT_B))
    );
}

#[test]
fn project_snapshot_round_trips_empty_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    assert_eq!(
        store.load_project_snapshot().unwrap(),
        ProjectSnapshot::default()
    );
    store
        .save_project_snapshot(&ProjectSnapshot::default())
        .unwrap();
    assert_eq!(
        store.load_project_snapshot().unwrap(),
        ProjectSnapshot::default()
    );
}

#[test]
fn project_snapshot_rejects_corrupt_snapshot_and_document_dtos() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    for raw in [
        Some("{"),
        Some(r#"{"version":2,"active":null,"projects":[],"terminals":[],"documents":[]}"#),
    ] {
        store.test_set_snapshot_json(raw.map(str::to_owned));
        assert!(matches!(store.load_project_snapshot(), Err(CorruptRecord)));
    }
    store.test_set_snapshot_json(None);
    let (snapshot, _) = snapshot_with_everything();
    store.save_project_snapshot(&snapshot).unwrap();
    let valid = store.test_snapshot_json().unwrap();
    for (location, identity) in [
        ("{", None),
        (r#"{"path":"D:/work/shared.txt","version":2}"#, None),
        (
            r#"{"path":"D:/work/shared.txt","version":1,"extra":true}"#,
            None,
        ),
        (r#"{"path":"relative.txt","version":1}"#, None),
        (r#"{"path":"D:/work/shared.txt","version":1}"#, Some("{")),
        (
            r#"{"path":"D:/work/shared.txt","version":1}"#,
            Some(r#"{"file":"1","version":2,"volume":7}"#),
        ),
        (
            r#"{"path":"D:/work/shared.txt","version":1}"#,
            Some(r#"{"file":"01","version":1,"volume":7}"#),
        ),
    ] {
        let mut value: serde_json::Value = serde_json::from_str(&valid).unwrap();
        value["documents"][0]["location_json"] = serde_json::Value::String(location.into());
        value["documents"][0]["identity_json"] = identity
            .map(|identity| serde_json::Value::String(identity.into()))
            .unwrap_or(serde_json::Value::Null);
        store.test_set_snapshot_json(Some(value.to_string()));
        assert!(matches!(store.load_project_snapshot(), Err(CorruptRecord)));
    }
}

/// 非 Unicode 路径与非规范身份不得经替换字符进入持久存储。
#[test]
fn project_snapshot_rejects_non_unicode_path_without_writing() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let (snapshot, document) = snapshot_with_everything();
    store.save_project_snapshot(&snapshot).unwrap();
    let saved = store.test_snapshot_json().unwrap();

    let mut path = OsString::from("D:/");
    path.push(OsString::from_wide(&[0xd800]));
    let location = ResolvedPath::new(CanonicalPath::new(PathBuf::from(path)).unwrap(), None);
    let modified = snapshot
        .with_relocated_document(document, location)
        .unwrap();
    assert_ne!(modified, snapshot);
    assert!(matches!(
        store.save_project_snapshot(&modified),
        Err(CorruptRecord)
    ));
    assert_eq!(store.test_snapshot_json().unwrap(), saved);
}

/// 终端的项目归属保存时不得被改绑到其他项目。
#[test]
fn project_snapshot_rejects_terminal_project_rebinding() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let (snapshot, _) = snapshot_with_everything();
    store.save_project_snapshot(&snapshot).unwrap();
    let valid = store.test_snapshot_json().unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&valid).unwrap();
    value["terminals"][0]["project_id"] = serde_json::Value::String(PROJECT_B.into());
    store.test_set_snapshot_json(Some(value.to_string()));
    assert!(matches!(
        store.save_project_snapshot(&snapshot),
        Err(CorruptRecord)
    ));
}

#[test]
fn recover_project_snapshot_normalizes_missing_terminal_view() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let (snapshot, _) = snapshot_with_everything();
    store.save_project_snapshot(&snapshot).unwrap();
    let mut value: serde_json::Value =
        serde_json::from_str(&store.test_snapshot_json().unwrap()).unwrap();
    value["terminals"] = serde_json::Value::Array(Vec::new());
    store.test_set_snapshot_json(Some(value.to_string()));
    let recovered = store.recover_project_snapshot().unwrap();
    assert!(
        recovered
            .registry()
            .project(project_id(PROJECT_A))
            .is_some()
    );
    assert!(store.load_project_snapshot().is_err());
    assert!(!GROUP_B.is_empty());
}

fn removal_snapshots() -> (
    ProjectSnapshot,
    ProjectSnapshot,
    ProjectId,
    DocumentId,
    DocumentId,
) {
    let shared = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a").unwrap();
    let exclusive = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2b").unwrap();
    let shared_location = ResolvedPath::new(root("D:/work/shared.txt"), None);
    let exclusive_location = ResolvedPath::new(root("D:/work/exclusive.txt"), None);
    let view_a = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: shared,
    };
    let layout_a = ProjectLayout::new(
        project_id(PROJECT_A),
        PanelGroupId::from_str(GROUP_A).unwrap(),
        PanelGroup::new(vec![view_a.clone()], view_a).unwrap(),
    )
    .unwrap();
    let view_b_shared = ViewKey::Editor {
        project_id: project_id(PROJECT_B),
        document_id: shared,
    };
    let view_b_exclusive = ViewKey::Editor {
        project_id: project_id(PROJECT_B),
        document_id: exclusive,
    };
    let layout_b = ProjectLayout::new(
        project_id(PROJECT_B),
        PanelGroupId::from_str(GROUP_B).unwrap(),
        PanelGroup::new(vec![view_b_shared.clone(), view_b_exclusive], view_b_shared).unwrap(),
    )
    .unwrap();
    let project_a = Project::restore(
        project_id(PROJECT_A),
        root("D:/work/a"),
        "alpha".to_owned(),
        layout_a,
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let project_b = Project::restore(
        project_id(PROJECT_B),
        root("D:/work/b"),
        "beta".to_owned(),
        layout_b,
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let registry =
        ProjectRegistry::restore(vec![project_a, project_b], Some(project_id(PROJECT_B))).unwrap();
    let snapshot = ProjectSnapshot::restore_with_documents(
        registry,
        Vec::new(),
        vec![
            (shared, shared_location.clone()),
            (exclusive, exclusive_location.clone()),
        ],
    )
    .unwrap();
    let (candidate, _) = snapshot.without_project(project_id(PROJECT_B)).unwrap();
    (
        candidate,
        snapshot,
        project_id(PROJECT_B),
        shared,
        exclusive,
    )
}

/// 项目移除在同一事务保存候选快照并清理项目视图与侧栏分区；失败整体回滚。
#[test]
fn project_removal_commit_is_atomic_and_cleans_project_view_states() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let (candidate, snapshot, project_b, shared, exclusive) = removal_snapshots();
    let project_a = project_id(PROJECT_A);
    store.save_project_snapshot(&snapshot).unwrap();
    let registry = crate::app_shell::app_root::workspace_view_state_registry();
    let settings_key = |id: ProjectId| ViewKey::Settings { project_id: id };
    for id in [project_a, project_b] {
        let key = settings_key(id);
        let state =
            ViewState::new(&key, json!({"selected_page": "application"}), &registry).unwrap();
        store.save_view_state(&key, &state).unwrap();
    }
    let nav_key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let nav_state = ViewState::new(
        &nav_key,
        json!({
            "projects": [
                {"project_id": PROJECT_A, "expanded": true},
                {"project_id": PROJECT_B, "expanded": true}
            ],
            "scroll": 12.0
        }),
        &registry,
    )
    .unwrap();
    store.save_view_state(&nav_key, &nav_state).unwrap();
    for id in [SideViewId::Explorer, SideViewId::AgentHistory] {
        let mut state = slterm_sidebar::SideViewState::new(id);
        match &mut state {
            slterm_sidebar::SideViewState::Explorer(explorer) => {
                explorer.project_mut(project_a);
                explorer.project_mut(project_b);
            }
            slterm_sidebar::SideViewState::AgentHistory(history) => {
                history.project_mut(project_a);
                history.project_mut(project_b);
            }
            _ => unreachable!(),
        }
        let view_state = state.to_view_state(&registry).unwrap();
        store
            .save_view_state(&ViewKey::SideView { side_view_id: id }, &view_state)
            .unwrap();
    }

    crate::persistence::workspace::test_faults::fail_next_close_commit();
    assert!(
        store
            .commit_project_removal(&candidate, project_b, &registry, None)
            .is_err()
    );
    assert_eq!(store.load_project_snapshot().unwrap(), snapshot);
    assert!(
        store
            .view_state(&settings_key(project_b), &registry)
            .unwrap()
            .is_some()
    );

    store
        .commit_project_removal(&candidate, project_b, &registry, None)
        .unwrap();
    let stored = store.load_project_snapshot().unwrap();
    assert_eq!(stored, candidate);
    assert!(stored.documents().any(|(id, _)| id == shared));
    assert!(stored.documents().all(|(id, _)| id != exclusive));
    assert!(
        store
            .view_state(&settings_key(project_b), &registry)
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .view_state(&settings_key(project_a), &registry)
            .unwrap()
            .is_some()
    );
    for id in [
        SideViewId::Nav,
        SideViewId::Explorer,
        SideViewId::AgentHistory,
    ] {
        let key = ViewKey::SideView { side_view_id: id };
        let stored = store.view_state(&key, &registry).unwrap().unwrap();
        let text = stored.state.state().to_string();
        assert!(
            !text.contains(PROJECT_B),
            "{id:?} project partition survived removal: {text}"
        );
        assert!(
            text.contains(PROJECT_A),
            "{id:?} unrelated project partition was removed: {text}"
        );
    }
}
