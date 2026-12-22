use std::str::FromStr;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use slterm_document::DocumentId;
use slterm_path::{AppPaths, CanonicalPath, ResolvedPath};
use slterm_sidebar::side_view_state_schema;
use slterm_workspace::{
    CloseDecision, CloseObject, CloseScope, PanelGroup, ProjectId, ProjectRegistry,
    ProjectSnapshot, RunIntent, SideViewId, TerminalId, TerminalMetadata, TerminalRecord, ViewKey,
    ViewKeyKind, ViewState, ViewStateRegistry, ViewStateSchema,
};
use tempfile::TempDir;

use super::*;
use crate::persistence::metadata::RunMarker;
use crate::persistence::project::ProjectStoreError;
use crate::persistence::test_support::{drop_trigger, inject_abort_trigger, project_snapshot_of};
use CloseCommitStatus::*;
use CloseStoreError::*;

#[path = "close_tests_startup.rs"]
mod close_tests_startup;

const EPOCH: &str = "epoch-close";
const OTHER_EPOCH: &str = "epoch-other";
const CLOSE_ID: &str = "close-a";
const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const GROUP_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2b";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";
const TERMINAL_A_SECOND: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2b";
const TERMINAL_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2c";
const TERMINAL_B_SECOND: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2d";
const DOCUMENT_SHARED: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
const DOCUMENT_EXCLUSIVE: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2b";

fn fixture(temp: &TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

fn store(temp: &TempDir) -> WorkspaceDatabase {
    let mut store = WorkspaceDatabase::open(&fixture(temp)).unwrap();
    store
        .begin_run(
            EPOCH,
            RunMarker {
                run_id: "run-close".to_owned(),
                process_id: 17,
                process_created_at_ms: 456,
            },
        )
        .unwrap();
    store
}

fn project_id(text: &str) -> ProjectId {
    text.parse().unwrap()
}

fn target(key: &str) -> CloseTarget {
    let (kind, name) = key.split_once(':').expect("测试对象必须带类型前缀");
    match kind {
        "terminal" => {
            let id = match name {
                "a" => TERMINAL_A,
                "b" => TERMINAL_A_SECOND,
                "z" => TERMINAL_B,
                "replacement" => TERMINAL_B_SECOND,
                _ => name,
            };
            CloseTarget::Terminal(terminal_id(id))
        }
        "document" => {
            let id = match name {
                "a" => DOCUMENT_SHARED,
                "replacement" => DOCUMENT_EXCLUSIVE,
                _ => name,
            };
            CloseTarget::Document(DocumentId::from_str(id).unwrap())
        }
        _ => panic!("未知测试关闭对象"),
    }
}

fn object(key: &str, generation: u64, decision: CloseDecision) -> CloseObject<CloseTarget> {
    CloseObject {
        id: target(key),
        generation,
        decision,
    }
}

fn registration(
    close_id: &str,
    scope: CloseScope,
    objects: Vec<CloseObject<CloseTarget>>,
) -> PersistedCloseIntent {
    let intent = CloseIntent::new(objects, [7; 32]).unwrap();
    let save_completed = intent
        .objects()
        .any(|object| object.decision == CloseDecision::Save);
    PersistedCloseIntent {
        save_completed,
        close_id: close_id.to_owned(),
        scope,
        store_epoch: EPOCH.to_owned(),
        intent,
        commit_status: Collected,
    }
}

fn empty_registration(close_id: &str) -> PersistedCloseIntent {
    registration(close_id, CloseScope::ApplicationExit, Vec::new())
}

fn object_registration(close_id: &str) -> PersistedCloseIntent {
    registration(
        close_id,
        CloseScope::Panels {
            project_id: project_id(PROJECT_A),
        },
        vec![object("terminal:a", 3, CloseDecision::Save)],
    )
}

fn close_snapshot(name: &str) -> ProjectSnapshot {
    let project_id = project_id(PROJECT_A);
    let mut registry = ProjectRegistry::new();
    registry
        .add_project(project_id, CanonicalPath::new("D:/work/close").unwrap())
        .unwrap();
    registry.rename_project(project_id, name).unwrap();
    ProjectSnapshot::restore(registry, Vec::new()).unwrap()
}

fn terminal_id(text: &str) -> TerminalId {
    text.parse().unwrap()
}

fn multi_project_snapshot(active: ProjectId) -> ProjectSnapshot {
    let mut registry = ProjectRegistry::new();
    let mut records = Vec::new();
    for (project, group, terminals) in [
        (PROJECT_A, GROUP_A, [TERMINAL_A, TERMINAL_A_SECOND]),
        (PROJECT_B, GROUP_B, [TERMINAL_B, TERMINAL_B_SECOND]),
    ] {
        let project_id = project_id(project);
        let root = CanonicalPath::new(format!("D:/work/{project}")).unwrap();
        registry.add_project(project_id, root.clone()).unwrap();
        registry.rename_project(project_id, project).unwrap();
        let views = terminals
            .map(|terminal| ViewKey::Terminal {
                project_id,
                terminal_id: terminal_id(terminal),
            })
            .to_vec();
        let active_view = views.first().cloned().unwrap();
        registry
            .edit_layout(project_id, |layout| {
                layout.open_first_group(
                    group.parse().unwrap(),
                    PanelGroup::new(views, active_view).unwrap(),
                )
            })
            .unwrap();
        for terminal in terminals {
            records.push(
                TerminalRecord::new(
                    terminal_id(terminal),
                    project_id,
                    root.clone(),
                    CanonicalPath::new("C:/shell/pwsh.exe").unwrap(),
                    TerminalMetadata::new(Some(format!("终端 {terminal}")), None),
                    RunIntent::Exited,
                )
                .unwrap(),
            );
        }
    }
    registry.activate_project(active).unwrap();
    ProjectSnapshot::restore(registry, records).unwrap()
}

fn project_registration(
    close_id: &str,
    project_id: ProjectId,
    snapshot: &ProjectSnapshot,
) -> PersistedCloseIntent {
    registration(
        close_id,
        CloseScope::Project { project_id },
        snapshot
            .terminals()
            .filter(|terminal| terminal.project_id() == project_id)
            .map(|terminal| {
                object(
                    &format!("terminal:{}", terminal.id()),
                    0,
                    CloseDecision::NotRequired,
                )
            })
            .collect(),
    )
}

fn document_project_snapshot() -> ProjectSnapshot {
    let original = multi_project_snapshot(project_id(PROJECT_A));
    let shared = DOCUMENT_SHARED.parse::<DocumentId>().unwrap();
    let exclusive = DOCUMENT_EXCLUSIVE.parse::<DocumentId>().unwrap();
    let shared_location =
        ResolvedPath::new(CanonicalPath::new("D:/work/shared.txt").unwrap(), None);
    let exclusive_location =
        ResolvedPath::new(CanonicalPath::new("D:/work/exclusive.txt").unwrap(), None);
    let (with_shared, _) = original
        .with_opened_document(
            project_id(PROJECT_A),
            GROUP_A.parse().unwrap(),
            shared,
            shared_location.clone(),
        )
        .unwrap();
    let (shared_across_projects, _) = with_shared
        .with_opened_document(
            project_id(PROJECT_B),
            GROUP_B.parse().unwrap(),
            shared,
            shared_location,
        )
        .unwrap();
    shared_across_projects
        .with_opened_document(
            project_id(PROJECT_A),
            GROUP_A.parse().unwrap(),
            exclusive,
            exclusive_location,
        )
        .unwrap()
        .0
}

fn decode_test_state(
    _key: &ViewKey,
    text: &str,
) -> Result<Value, slterm_workspace::ViewStateDecodeError> {
    use slterm_workspace::ViewStateDecodeError::Invalid;

    let state: Value = serde_json::from_str(text).map_err(|_| Invalid)?;
    if state["position"].as_u64().is_some() {
        Ok(state)
    } else {
        Err(Invalid)
    }
}

fn cleanup_view_registry() -> ViewStateRegistry {
    ViewStateRegistry::new(&[
        side_view_state_schema(),
        ViewStateSchema::new(ViewKeyKind::Settings, decode_test_state),
    ])
    .unwrap()
}

fn settings_key(project: &str) -> ViewKey {
    ViewKey::Settings {
        project_id: project_id(project),
    }
}

fn settings_state(project: &str, position: u64) -> ViewState {
    let key = settings_key(project);
    ViewState::new(
        &key,
        json!({"position": position}),
        &cleanup_view_registry(),
    )
    .unwrap()
}

fn side_view_state(side_view_id: SideViewId, value: Value) -> ViewState {
    ViewState::new(
        &ViewKey::SideView { side_view_id },
        value,
        &cleanup_view_registry(),
    )
    .unwrap()
}

fn nav_state() -> ViewState {
    side_view_state(
        SideViewId::Nav,
        json!({
            "projects": [
                {"project_id": PROJECT_A, "expanded": true},
                {"project_id": PROJECT_B, "expanded": false}
            ],
            "scroll": 12.0
        }),
    )
}

fn explorer_state() -> ViewState {
    side_view_state(
        SideViewId::Explorer,
        json!({
            "projects": [
                {
                    "project_id": PROJECT_A,
                    "expanded": ["src"],
                    "current_row": "src/main.rs",
                    "scroll": 24.0
                },
                {
                    "project_id": PROJECT_B,
                    "expanded": ["docs"],
                    "current_row": null,
                    "scroll": 48.0
                }
            ]
        }),
    )
}

fn commit_state() -> ViewState {
    side_view_state(
        SideViewId::Commit,
        json!({
            "changes_collapsed": false,
            "unversioned_collapsed": true,
            "ignored_collapsed": false,
            "show_ignored": true,
            "scroll": 8.0
        }),
    )
}

fn project_rows(store: &WorkspaceDatabase, table: &str, project: &str) -> i64 {
    store
        .database
        .connection
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE project_id = ?1"),
            [project],
            |row| row.get(0),
        )
        .unwrap()
}

fn active_project(store: &WorkspaceDatabase) -> Option<String> {
    store
        .database
        .connection
        .query_row(
            "SELECT active_project_id FROM app_state WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

struct ProjectCleanupFixture {
    store: WorkspaceDatabase,
    original: ProjectSnapshot,
    current: PersistedCloseIntent,
    registry: ViewStateRegistry,
}

fn project_cleanup_fixture(temp: &TempDir, close_id: &str) -> ProjectCleanupFixture {
    let mut store = store(temp);
    let original = multi_project_snapshot(project_id(PROJECT_A));
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(project_id(PROJECT_A)).unwrap();
    let collected = project_registration(close_id, project_id(PROJECT_A), &original);
    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    let current = advance(&mut store, &committed, PtyStopped);
    let registry = cleanup_view_registry();
    for (project, position) in [(PROJECT_A, 1), (PROJECT_B, 2)] {
        let key = settings_key(project);
        store
            .save_view_state(&key, &settings_state(project, position))
            .unwrap();
    }
    for (side_view_id, state) in [
        (SideViewId::Nav, nav_state()),
        (SideViewId::Explorer, explorer_state()),
        (SideViewId::Commit, commit_state()),
    ] {
        let key = ViewKey::SideView { side_view_id };
        store.save_view_state(&key, &state).unwrap();
    }
    ProjectCleanupFixture {
        store,
        original,
        current,
        registry,
    }
}

fn advance(
    store: &mut WorkspaceDatabase,
    current: &PersistedCloseIntent,
    next: CloseCommitStatus,
) -> PersistedCloseIntent {
    advance_result(
        store,
        &current.close_id,
        current.commit_status,
        next,
        current.intent.fingerprint(),
        EPOCH,
    )
    .unwrap()
}

fn complete(store: &mut WorkspaceDatabase, current: &PersistedCloseIntent) {
    let mut current = current.clone();
    for next in [StateCommitted, PtyStopped, CleanupCommitted, Completed] {
        current = advance(store, &current, next);
    }
}

fn count(store: &WorkspaceDatabase, table: &str) -> i64 {
    store
        .database
        .connection
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn assert_preflight_did_not_wait(elapsed: Duration) {
    assert!(
        elapsed < Duration::from_secs(1),
        "事务前纯校验不得等待 busy_timeout"
    );
}

fn advance_result(
    store: &mut WorkspaceDatabase,
    close_id: &str,
    from: CloseCommitStatus,
    to: CloseCommitStatus,
    fingerprint: &[u8; 32],
    epoch: &str,
) -> Result<PersistedCloseIntent, CloseStoreError> {
    store.advance_close_intent(close_id, from, to, fingerprint, epoch)
}

fn load_close(store: &mut WorkspaceDatabase, close_id: &str) -> Option<PersistedCloseIntent> {
    store.load_close_intent(close_id).unwrap()
}

fn sqlite_error_containing(marker: &str) -> DatabaseError {
    let connection = Connection::open_in_memory().unwrap();
    let error = connection
        .execute_batch(&format!("SELECT * FROM {marker}"))
        .unwrap_err();
    DatabaseError::from(error)
}

fn corrupt_close_store(
    temp: &TempDir,
    registration: &PersistedCloseIntent,
    corruption: &str,
) -> WorkspaceDatabase {
    let mut store = store(temp);
    store.register_close_intent(registration).unwrap();
    store
        .database
        .connection
        .pragma_update(None, "ignore_check_constraints", true)
        .unwrap();
    store.database.connection.execute_batch(corruption).unwrap();
    store
}

#[test]
fn close_intent_empty_and_multi_object_records_round_trip() {
    let empty_temp = tempfile::tempdir().unwrap();
    let paths = fixture(&empty_temp);
    let mut empty_store = store(&empty_temp);
    let empty = empty_registration(CLOSE_ID);
    empty_store.register_close_intent(&empty).unwrap();
    assert_eq!(count(&empty_store, "close_intents"), 1);
    assert_eq!(count(&empty_store, "close_objects"), 0);
    drop(empty_store);
    let mut reopened = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(load_close(&mut reopened, CLOSE_ID), Some(empty));
    assert_eq!(load_close(&mut reopened, "close-missing"), None);

    let object_temp = tempfile::tempdir().unwrap();
    let mut store = store(&object_temp);
    let expected = registration(
        CLOSE_ID,
        CloseScope::Project {
            project_id: project_id(PROJECT_A),
        },
        vec![
            object("terminal:z", 9, CloseDecision::NotRequired),
            object("document:a", 2, CloseDecision::Discard),
            object("terminal:a", 3, CloseDecision::Save),
        ],
    );
    store.register_close_intent(&expected).unwrap();
    let loaded = load_close(&mut store, CLOSE_ID).unwrap();
    assert_eq!(loaded, expected);
    assert_eq!(
        loaded
            .intent
            .objects()
            .map(|object| object.id)
            .collect::<Vec<_>>(),
        [
            target("terminal:a"),
            target("terminal:z"),
            target("document:a")
        ]
    );
}

#[test]
fn close_commit_saves_snapshot_and_advances_intent_atomically() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let snapshot = close_snapshot("committed");
    let collected = object_registration(CLOSE_ID);

    let committed = store.commit_close_intent(&snapshot, &collected).unwrap();

    assert_eq!(committed.commit_status, StateCommitted);
    assert_eq!(project_snapshot_of(&mut store), snapshot);
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(committed));
}

#[test]
fn project_close_commit_retains_target_until_cleanup_and_persists_next_active() {
    for (target, other) in [(PROJECT_A, PROJECT_B), (PROJECT_B, PROJECT_A)] {
        let temp = tempfile::tempdir().unwrap();
        let mut store = store(&temp);
        let target_id = project_id(target);
        let other_id = project_id(other);
        let original = multi_project_snapshot(target_id);
        store.save_project_snapshot(&original).unwrap();
        let (mut candidate, _) = original.without_project(target_id).unwrap();
        candidate
            .edit_registry(|registry| registry.rename_project(other_id, "其他项目已更新"))
            .unwrap();
        let collected = project_registration(CLOSE_ID, target_id, &original);

        let committed = store
            .commit_project_close_intent(&candidate, &collected)
            .unwrap();

        assert_eq!(committed.commit_status, StateCommitted);
        assert_eq!(committed.intent.objects().count(), 2);
        assert_eq!(count(&store, "close_objects"), 2);
        assert_eq!(load_close(&mut store, CLOSE_ID), Some(committed.clone()));
        for table in ["projects", "project_layouts", "panel_groups"] {
            assert_eq!(project_rows(&store, table, target), 1, "{table} 必须保留");
        }
        assert_eq!(project_rows(&store, "terminals", target), 2);
        assert_eq!(project_rows(&store, "terminals", other), 2);
        assert_eq!(active_project(&store).as_deref(), Some(other));
        let restored = project_snapshot_of(&mut store);
        assert!(
            restored.registry().project(target_id).is_none(),
            "未完成关闭项目不得进入启动快照"
        );
        assert_eq!(
            restored
                .registry()
                .project(other_id)
                .unwrap()
                .display_name(),
            "其他项目已更新"
        );

        let stopped = advance(&mut store, &committed, PtyStopped);
        let cleaned = store
            .cleanup_project_close(&stopped, &cleanup_view_registry())
            .unwrap();
        assert_eq!(cleaned.commit_status, CleanupCommitted);
        for table in ["projects", "project_layouts", "panel_groups", "terminals"] {
            assert_eq!(
                project_rows(&store, table, target),
                0,
                "{table} 必须级联删除"
            );
        }
        assert_eq!(project_rows(&store, "projects", other), 1);
        assert_eq!(project_rows(&store, "terminals", other), 2);
        let completed = advance(&mut store, &cleaned, Completed);
        assert_eq!(completed.commit_status, Completed);
    }
}

#[test]
fn project_cleanup_deletes_exclusive_documents_and_retains_shared_documents() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = document_project_snapshot();
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(project_id(PROJECT_A)).unwrap();
    let collected = project_registration(CLOSE_ID, project_id(PROJECT_A), &original);
    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    let current = advance(&mut store, &committed, PtyStopped);
    assert_eq!(count(&store, "documents"), 2);

    let cleaned = store
        .cleanup_project_close(&current, &cleanup_view_registry())
        .unwrap();

    assert_eq!(cleaned.commit_status, CleanupCommitted);
    assert_eq!(project_snapshot_of(&mut store), candidate);
    assert_eq!(count(&store, "documents"), 1);
    let remaining = project_snapshot_of(&mut store);
    assert!(
        remaining
            .document(DOCUMENT_SHARED.parse().unwrap())
            .is_some()
    );
    assert!(
        remaining
            .document(DOCUMENT_EXCLUSIVE.parse().unwrap())
            .is_none()
    );
}

#[test]
fn project_cleanup_document_delete_failure_rolls_back_and_allows_retry() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = document_project_snapshot();
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(project_id(PROJECT_A)).unwrap();
    let collected = project_registration(CLOSE_ID, project_id(PROJECT_A), &original);
    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    let current = advance(&mut store, &committed, PtyStopped);
    let before_cleanup = project_snapshot_of(&mut store);
    inject_abort_trigger(
        &store.database.connection,
        "reject_project_cleanup",
        "DELETE",
        "documents",
        Some(&format!("OLD.document_id = '{DOCUMENT_EXCLUSIVE}'")),
        "injected document delete failure",
    );

    assert!(
        store
            .cleanup_project_close(&current, &cleanup_view_registry())
            .is_err()
    );
    assert_eq!(project_snapshot_of(&mut store), before_cleanup);
    assert_eq!(count(&store, "documents"), 2);
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(current.clone()));

    drop_trigger(&store.database.connection, "reject_project_cleanup");
    store
        .cleanup_project_close(&current, &cleanup_view_registry())
        .unwrap();
    assert_eq!(project_snapshot_of(&mut store), candidate);
}

#[test]
fn project_cleanup_removes_only_target_view_states_and_side_view_partitions() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = &mut project_cleanup_fixture(&temp, CLOSE_ID);
    let original = fixture.original.clone();
    let current = fixture.current.clone();

    let cleaned = fixture
        .store
        .cleanup_project_close(&current, &fixture.registry)
        .unwrap();

    assert_eq!(cleaned.commit_status, CleanupCommitted);
    assert_eq!(
        fixture
            .store
            .view_state(&settings_key(PROJECT_A), &fixture.registry)
            .unwrap(),
        None
    );
    assert_eq!(
        fixture
            .store
            .view_state(&settings_key(PROJECT_B), &fixture.registry)
            .unwrap()
            .unwrap()
            .state
            .state()["position"],
        json!(2)
    );
    for side_view_id in [SideViewId::Nav, SideViewId::Explorer] {
        let key = ViewKey::SideView { side_view_id };
        let stored = fixture
            .store
            .view_state(&key, &fixture.registry)
            .unwrap()
            .unwrap();
        assert_eq!(stored.revision, 1);
        assert_eq!(
            stored.state.state()["projects"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            stored.state.state()["projects"][0]["project_id"],
            json!(PROJECT_B)
        );
    }
    let commit_key = ViewKey::SideView {
        side_view_id: SideViewId::Commit,
    };
    assert_eq!(
        fixture
            .store
            .view_state(&commit_key, &fixture.registry)
            .unwrap()
            .unwrap()
            .revision,
        0
    );
    assert_eq!(project_rows(&fixture.store, "terminals", PROJECT_B), 2);
    assert_eq!(
        project_snapshot_of(&mut fixture.store),
        original.without_project(project_id(PROJECT_A)).unwrap().0
    );
    let completed = advance(&mut fixture.store, &cleaned, Completed);
    assert_eq!(completed.commit_status, Completed);
}

#[test]
fn corrupt_close_headers_are_reported_without_repair() {
    let cases = [
        (
            "unknown scope",
            "UPDATE close_intents SET scope = 'unknown'",
        ),
        (
            "unknown status",
            "UPDATE close_intents SET commit_status = 'unknown'",
        ),
        (
            "short fingerprint",
            "UPDATE close_intents SET commit_fingerprint = zeroblob(31)",
        ),
        ("empty epoch", "UPDATE close_intents SET store_epoch = ''"),
        (
            "global project mismatch",
            "UPDATE close_intents SET project_id = 'project-unexpected'",
        ),
        ("non-text scope", "UPDATE close_intents SET scope = x'ff'"),
    ];
    for (name, corruption) in cases {
        let temp = tempfile::tempdir().unwrap();
        let mut store = corrupt_close_store(&temp, &empty_registration(CLOSE_ID), corruption);

        assert!(
            matches!(store.load_close_intent(CLOSE_ID), Err(CorruptRecord)),
            "{name} 必须报告损坏"
        );
        assert!(
            matches!(store.unfinished_close_intents(), Err(CorruptRecord)),
            "{name} 不得在未完成枚举中被跳过"
        );
        assert_eq!(count(&store, "close_intents"), 1);
    }
}

#[test]
fn close_status_advances_in_fixed_order_and_retains_history() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    assert_eq!(
        CloseCommitStatus::ALL,
        [
            Collected,
            StateCommitted,
            PtyStopped,
            CleanupCommitted,
            Completed,
        ]
    );
    let registered = object_registration(CLOSE_ID);
    store.register_close_intent(&registered).unwrap();
    let mut current = registered;
    for next in CloseCommitStatus::ALL.into_iter().skip(1) {
        let expected = current.commit_status;
        current = advance(&mut store, &current, next);
        assert_eq!(current.commit_status, next);
        assert_ne!(current.commit_status, expected);
        assert_eq!(load_close(&mut store, CLOSE_ID), Some(current.clone()));
    }
    assert!(store.unfinished_close_intents().unwrap().is_empty());
    assert_eq!(count(&store, "close_intents"), 1);
    assert_eq!(count(&store, "close_objects"), 1);
}

#[test]
fn persistence_errors_do_not_echo_persisted_details() {
    let cleanup_marker = "sensitive-project-cleanup-path-sql-state";
    let cleanup_errors = [
        ProjectCleanupError::ViewState(
            crate::persistence::view_state::ViewStateStoreError::CorruptRecord,
        ),
        ProjectCleanupError::Project(ProjectStoreError::CorruptRecord),
        ProjectCleanupError::Close(CloseConflict),
        ProjectCleanupError::Database(sqlite_error_containing(cleanup_marker)),
    ];
    for error in cleanup_errors {
        assert!(!error.to_string().contains(cleanup_marker));
    }

    let commit_marker = "sensitive-close-commit-path-sql-fingerprint";
    let commit_errors = [
        CloseCommitError::Project(ProjectStoreError::Database(sqlite_error_containing(
            commit_marker,
        ))),
        CloseCommitError::Close(CloseIdConflict),
    ];
    for error in commit_errors {
        assert!(!error.to_string().contains(commit_marker));
    }

    let store_marker = "sensitive-object-path-sql-fingerprint";
    let store_errors = [
        InvalidRegistration,
        CloseIdConflict,
        UnknownCloseIntent,
        CloseConflict,
        InvalidTransition,
        StoreEpochConflict,
        CorruptRecord,
        Database(sqlite_error_containing(store_marker)),
    ];
    for error in store_errors {
        assert!(!error.to_string().contains(store_marker));
    }
}

#[test]
fn close_schema_enforces_foreign_keys_nulls_and_value_constraints() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(&temp);
    let connection = &store.database.connection;
    let object_insert = |close_id: &str, object_key: &str, generation: i64, decision: &str| {
        format!(
            "INSERT INTO close_objects \
             (close_id, object_key, object_generation, decision) \
             VALUES ('{close_id}', '{object_key}', {generation}, '{decision}')"
        )
    };
    assert!(
        connection
            .execute_batch(&object_insert("close-missing", "terminal:a", 0, "save"))
            .is_err()
    );
    connection
        .execute(
            "INSERT INTO close_intents \
             (close_id, scope, project_id, store_epoch, commit_fingerprint, commit_status) \
             VALUES (?1, 'application_exit', NULL, ?2, zeroblob(32), 'collected')",
            params![CLOSE_ID, EPOCH],
        )
        .unwrap();
    let invalid = [
        format!(
            "INSERT INTO close_objects \
             (close_id, object_key, object_generation, decision) \
             VALUES ('{CLOSE_ID}', NULL, 0, 'save')"
        ),
        "INSERT INTO close_objects \
         (close_id, object_key, object_generation, decision) \
         VALUES (NULL, 'terminal:a', 0, 'save')"
            .to_owned(),
        object_insert(CLOSE_ID, "terminal:a", -1, "save"),
        format!(
            "INSERT INTO close_intents \
             (close_id, scope, store_epoch, commit_fingerprint, commit_status) \
             VALUES ('close-short', 'application_exit', '{EPOCH}', zeroblob(31), 'collected')"
        ),
        format!(
            "INSERT INTO close_intents \
             (close_id, scope, store_epoch, commit_fingerprint, commit_status) \
             VALUES (NULL, 'application_exit', '{EPOCH}', zeroblob(32), 'collected')"
        ),
    ];
    for sql in invalid {
        assert!(connection.execute_batch(&sql).is_err(), "{sql}");
    }
    connection
        .execute_batch(&object_insert(CLOSE_ID, "terminal:a", 0, "save"))
        .unwrap();
    assert!(
        connection
            .execute_batch(&object_insert(CLOSE_ID, "terminal:a", 1, "discard"))
            .is_err()
    );
}
