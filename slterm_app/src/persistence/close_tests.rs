use std::str::FromStr;
use std::time::{Duration, Instant};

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
use crate::persistence::test_support::{
    abort_trigger_sql, drop_trigger, inject_abort_trigger, project_snapshot_of,
};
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
fn close_id_conflict_preserves_original_header_and_objects() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = object_registration(CLOSE_ID);
    store.register_close_intent(&original).unwrap();
    let replacement = registration(
        CLOSE_ID,
        CloseScope::UpdateHandoff,
        vec![object("document:replacement", 99, CloseDecision::Discard)],
    );

    assert!(matches!(
        store.register_close_intent(&replacement),
        Err(CloseIdConflict)
    ));
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(original));
    assert_eq!(count(&store, "close_intents"), 1);
    assert_eq!(count(&store, "close_objects"), 1);
}

#[test]
fn unfinished_close_intents_are_ordered_and_exclude_only_completed() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    for close_id in ["close-c", "close-a", "close-b"] {
        let current = registration(
            close_id,
            CloseScope::ApplicationExit,
            vec![
                object("terminal:z", 1, CloseDecision::Discard),
                object("document:a", 2, CloseDecision::Save),
            ],
        );
        store.register_close_intent(&current).unwrap();
        if close_id == "close-c" {
            complete(&mut store, &current);
        }
    }

    let unfinished = store.unfinished_close_intents().unwrap();
    assert_eq!(
        unfinished
            .iter()
            .map(|intent| intent.close_id.as_str())
            .collect::<Vec<_>>(),
        ["close-a", "close-b"]
    );
    for intent in &unfinished {
        assert_eq!(
            intent
                .intent
                .objects()
                .map(|object| object.id)
                .collect::<Vec<_>>(),
            [target("terminal:z"), target("document:a")]
        );
    }
    assert_eq!(
        load_close(&mut store, "close-c").unwrap().commit_status,
        Completed
    );
    assert_eq!(count(&store, "close_intents"), 3);
}

#[test]
fn close_registration_preflight_precedes_write_lock() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut store = store(&temp);
    let lock = WorkspaceDatabase::open(&paths).unwrap();
    lock.database
        .connection
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();

    let started = Instant::now();
    let result = store.register_close_intent(&empty_registration(""));
    let elapsed = started.elapsed();

    lock.database.connection.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(result, Err(InvalidRegistration)));
    assert_preflight_did_not_wait(elapsed);
}

#[test]
fn invalid_registrations_write_no_partial_records() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let mut invalid = Vec::new();
    invalid.push(empty_registration(""));
    let mut empty_epoch = empty_registration(CLOSE_ID);
    empty_epoch.store_epoch.clear();
    invalid.push(empty_epoch);
    invalid.push(registration(
        CLOSE_ID,
        CloseScope::ApplicationExit,
        vec![object("terminal:a", u64::MAX, CloseDecision::Save)],
    ));
    let mut non_initial = empty_registration(CLOSE_ID);
    non_initial.commit_status = StateCommitted;
    invalid.push(non_initial);

    for candidate in invalid {
        assert!(matches!(
            store.register_close_intent(&candidate),
            Err(InvalidRegistration)
        ));
    }
    assert_eq!(count(&store, "close_intents"), 0);
    assert_eq!(count(&store, "close_objects"), 0);

    let stale = PersistedCloseIntent {
        store_epoch: OTHER_EPOCH.to_owned(),
        ..empty_registration(CLOSE_ID)
    };
    assert!(matches!(
        store.register_close_intent(&stale),
        Err(StoreEpochConflict)
    ));
    assert_eq!(count(&store, "close_intents"), 0);
}

#[test]
fn close_object_failure_rolls_back_header_and_prior_objects() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    inject_abort_trigger(
        &store.database.connection,
        "reject_close_object",
        "INSERT",
        "close_objects",
        Some(&format!(
            "NEW.object_key = '{}'",
            encode_close_target(target("terminal:b"))
        )),
        "injected close object failure",
    );
    let candidate = registration(
        CLOSE_ID,
        CloseScope::ApplicationExit,
        vec![
            object("terminal:a", 1, CloseDecision::Save),
            object("terminal:b", 2, CloseDecision::Discard),
        ],
    );

    assert!(matches!(
        store.register_close_intent(&candidate),
        Err(Database(_))
    ));
    assert_eq!(count(&store, "close_intents"), 0);
    assert_eq!(count(&store, "close_objects"), 0);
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
fn close_commit_registration_preflight_precedes_write_lock() {
    let temp = tempfile::tempdir().unwrap();
    let paths = fixture(&temp);
    let mut store = store(&temp);
    let lock = WorkspaceDatabase::open(&paths).unwrap();
    lock.database
        .connection
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();

    let started = Instant::now();
    let result = store.commit_close_intent(&close_snapshot("valid"), &empty_registration(""));
    let elapsed = started.elapsed();

    lock.database.connection.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(
        result,
        Err(CloseCommitError::Close(InvalidRegistration))
    ));
    assert_preflight_did_not_wait(elapsed);
}

#[test]
fn close_commit_close_id_conflict_rolls_back_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original_snapshot = close_snapshot("original");
    let original_intent = object_registration(CLOSE_ID);
    store.save_project_snapshot(&original_snapshot).unwrap();
    store.register_close_intent(&original_intent).unwrap();
    let replacement = registration(
        CLOSE_ID,
        CloseScope::ApplicationExit,
        vec![object("terminal:replacement", 8, CloseDecision::Discard)],
    );

    assert!(matches!(
        store.commit_close_intent(&close_snapshot("replacement"), &replacement),
        Err(CloseCommitError::Close(CloseIdConflict))
    ));
    assert_eq!(project_snapshot_of(&mut store), original_snapshot);
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(original_intent));
}

#[test]
fn close_commit_object_failure_rolls_back_snapshot_and_records() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    inject_abort_trigger(
        &store.database.connection,
        "reject_commit_close_object",
        "INSERT",
        "close_objects",
        Some(&format!(
            "NEW.object_key = '{}'",
            encode_close_target(target("terminal:b"))
        )),
        "injected close commit failure",
    );
    let collected = registration(
        CLOSE_ID,
        CloseScope::ApplicationExit,
        vec![
            object("terminal:a", 1, CloseDecision::Save),
            object("terminal:b", 2, CloseDecision::Discard),
        ],
    );

    assert!(matches!(
        store.commit_close_intent(&close_snapshot("rolled-back"), &collected),
        Err(CloseCommitError::Close(Database(_)))
    ));
    assert_eq!(project_snapshot_of(&mut store), ProjectSnapshot::default());
    assert_eq!(count(&store, "close_intents"), 0);
    assert_eq!(count(&store, "close_objects"), 0);
}

#[test]
fn close_commit_state_failure_rolls_back_snapshot_header_and_objects() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = close_snapshot("original");
    store.save_project_snapshot(&original).unwrap();
    inject_abort_trigger(
        &store.database.connection,
        "reject_state_commit",
        "UPDATE",
        "close_intents",
        Some("NEW.commit_status = 'state_committed'"),
        "injected state commit failure",
    );
    let collected = registration(
        CLOSE_ID,
        CloseScope::ApplicationExit,
        vec![
            object("terminal:a", 1, CloseDecision::Save),
            object("terminal:b", 2, CloseDecision::Discard),
        ],
    );

    assert!(matches!(
        store.commit_close_intent(&close_snapshot("rolled-back"), &collected),
        Err(CloseCommitError::Close(Database(_)))
    ));
    assert_eq!(project_snapshot_of(&mut store), original);
    assert_eq!(count(&store, "close_intents"), 0);
    assert_eq!(count(&store, "close_objects"), 0);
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

/// 普通项目快照保存不得删除未完成关闭项目的布局、终端与独占 Document。
#[test]
fn ordinary_snapshot_save_preserves_unfinished_project_close_facts() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = document_project_snapshot();
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(project_id(PROJECT_A)).unwrap();
    let collected = project_registration(CLOSE_ID, project_id(PROJECT_A), &original);
    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    let mut changed = candidate.clone();
    changed
        .edit_registry(|registry| registry.rename_project(project_id(PROJECT_B), "其他项目保存后"))
        .unwrap();

    store.save_project_snapshot(&changed).unwrap();

    for table in ["projects", "project_layouts", "panel_groups"] {
        assert_eq!(
            project_rows(&store, table, PROJECT_A),
            1,
            "{table} 必须保留未完成关闭项目"
        );
    }
    assert_eq!(project_rows(&store, "terminals", PROJECT_A), 2);
    assert_eq!(
        count(&store, "documents"),
        2,
        "目标项目独占与共享 Document 都不得被普通保存删除"
    );
    let live = project_snapshot_of(&mut store);
    assert!(live.registry().project(project_id(PROJECT_A)).is_none());
    assert_eq!(
        live.registry()
            .project(project_id(PROJECT_B))
            .unwrap()
            .display_name(),
        "其他项目保存后"
    );

    let stopped = advance(&mut store, &committed, PtyStopped);
    store
        .cleanup_project_close(&stopped, &cleanup_view_registry())
        .unwrap();
    for table in ["projects", "project_layouts", "panel_groups", "terminals"] {
        assert_eq!(project_rows(&store, table, PROJECT_A), 0);
    }
    assert_eq!(
        count(&store, "documents"),
        1,
        "目标项目独占 Document 随清理删除，共享正文保留"
    );
}

/// 项目清理共用修复器：可修复的侧栏记录保留其他项目分区并继续删除。
#[test]
fn project_cleanup_repairs_repairable_side_view_and_preserves_other_partitions() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    let nav_key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let raw = format!(
        r#"{{"key":{},"kind":"side_view","state":{{"projects":[{{"project_id":"{PROJECT_A}","expanded":true}},{{"project_id":"{PROJECT_A}","expanded":false}},{{"project_id":"{PROJECT_B}","expanded":true}}],"scroll":12.0,"future":1}},"version":1}}"#,
        nav_key.to_canonical_json().unwrap()
    );
    fixture
        .store
        .database
        .connection
        .execute(
            "UPDATE view_states SET state_json = ?2 WHERE view_key = ?1",
            params![nav_key.to_canonical_json().unwrap(), raw],
        )
        .unwrap();

    let cleaned = fixture
        .store
        .cleanup_project_close(&fixture.current, &fixture.registry)
        .unwrap();

    assert_eq!(cleaned.commit_status, CleanupCommitted);
    let nav = fixture
        .store
        .view_state(&nav_key, &fixture.registry)
        .unwrap()
        .unwrap();
    assert_eq!(nav.revision, 1);
    assert_eq!(
        nav.state.state()["projects"],
        json!([{"project_id": PROJECT_B, "expanded": true}])
    );
    assert_eq!(project_rows(&fixture.store, "projects", PROJECT_A), 0);
}

/// 无法修复的侧栏记录先尽力归档再删除，清理事务继续删除项目事实。
#[test]
fn project_cleanup_archives_unrepairable_side_view_and_continues() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    let nav_key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    fixture
        .store
        .database
        .connection
        .execute(
            "UPDATE view_states SET state_json = 'corrupt' WHERE view_key = ?1",
            [nav_key.to_canonical_json().unwrap()],
        )
        .unwrap();
    let archive = temp.path().join("recovery-abandon");

    let cleaned = fixture
        .store
        .cleanup_project_close_with_archive(&fixture.current, &fixture.registry, Some(&archive))
        .unwrap();

    assert_eq!(cleaned.commit_status, CleanupCommitted);
    assert_eq!(
        fixture
            .store
            .view_state(&nav_key, &fixture.registry)
            .unwrap(),
        None
    );
    assert_eq!(project_rows(&fixture.store, "projects", PROJECT_A), 0);
    let archived = std::fs::read_dir(&archive)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(archived.len(), 1, "损坏记录必须归档一份原始字节");
    let bytes = std::fs::read(&archived[0]).unwrap();
    assert!(
        String::from_utf8_lossy(&bytes).contains("corrupt"),
        "归档必须保留原始状态字节"
    );
}

/// 目标项目记录已不存在时按已删除事实收敛，不得因 DELETE 命中 0 行永久失败。
#[test]
fn project_cleanup_converges_when_target_project_is_already_deleted() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    fixture
        .store
        .database
        .connection
        .execute("DELETE FROM projects WHERE project_id = ?1", [PROJECT_A])
        .unwrap();

    let cleaned = fixture
        .store
        .cleanup_project_close(&fixture.current, &fixture.registry)
        .unwrap();

    assert_eq!(cleaned.commit_status, CleanupCommitted);
    assert_eq!(project_rows(&fixture.store, "projects", PROJECT_A), 0);
    assert_eq!(project_rows(&fixture.store, "projects", PROJECT_B), 1);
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
fn empty_project_close_commits_and_cleans_up_without_close_objects() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let project_id = project_id(PROJECT_A);
    let mut registry = ProjectRegistry::new();
    registry
        .add_project(
            project_id,
            CanonicalPath::new("D:/work/empty-project").unwrap(),
        )
        .unwrap();
    let original = ProjectSnapshot::restore(registry, Vec::new()).unwrap();
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(project_id).unwrap();
    let collected = registration(CLOSE_ID, CloseScope::Project { project_id }, Vec::new());

    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    assert_eq!(count(&store, "close_objects"), 0);
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 1);
    let stopped = advance(&mut store, &committed, PtyStopped);
    let cleaned = store
        .cleanup_project_close(&stopped, &cleanup_view_registry())
        .unwrap();
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 0);
    let completed = advance(&mut store, &cleaned, Completed);
    assert_eq!(completed.commit_status, Completed);
    assert!(store.unfinished_close_intents().unwrap().is_empty());
}

#[test]
fn project_close_rejects_invalid_scope_candidate_and_cleanup_preconditions() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let target = project_id(PROJECT_A);
    let original = multi_project_snapshot(target);
    store.save_project_snapshot(&original).unwrap();
    let (candidate, _) = original.without_project(target).unwrap();

    assert!(matches!(
        store.commit_project_close_intent(
            &candidate,
            &registration(CLOSE_ID, CloseScope::ApplicationExit, Vec::new()),
        ),
        Err(CloseCommitError::Close(InvalidRegistration))
    ));
    assert!(matches!(
        store.commit_project_close_intent(
            &original,
            &project_registration(CLOSE_ID, target, &original),
        ),
        Err(CloseCommitError::Close(CloseConflict))
    ));
    assert!(
        matches!(
            store.commit_close_intent(
                &candidate,
                &project_registration("close-generic-project", target, &original),
            ),
            Err(CloseCommitError::Close(InvalidRegistration))
        ),
        "项目关闭不得经通用组合提交提前删除记录"
    );
    assert_eq!(count(&store, "close_intents"), 0);
    assert_eq!(project_snapshot_of(&mut store), original);

    let collected = project_registration(CLOSE_ID, target, &original);
    let committed = store
        .commit_project_close_intent(&candidate, &collected)
        .unwrap();
    let stopped = advance(&mut store, &committed, PtyStopped);
    let registry = cleanup_view_registry();
    assert!(
        matches!(
            advance_result(
                &mut store,
                CLOSE_ID,
                PtyStopped,
                CleanupCommitted,
                stopped.intent.fingerprint(),
                &stopped.store_epoch
            ),
            Err(InvalidTransition)
        ),
        "通用状态推进不得跳过项目清理"
    );
    let before = project_snapshot_of(&mut store);

    enum Wrong {
        Status,
        Id,
        Fingerprint,
        Epoch,
        Scope,
    }
    for wrong in [
        Wrong::Status,
        Wrong::Id,
        Wrong::Fingerprint,
        Wrong::Epoch,
        Wrong::Scope,
    ] {
        let mut current = stopped.clone();
        match wrong {
            Wrong::Status => current = committed.clone(),
            Wrong::Id => current.close_id = "close-missing".to_owned(),
            Wrong::Fingerprint => {
                current.intent =
                    CloseIntent::new(stopped.intent.objects().cloned().collect(), [8; 32]).unwrap();
            }
            Wrong::Epoch => current.store_epoch = OTHER_EPOCH.to_owned(),
            Wrong::Scope => current.scope = CloseScope::ApplicationExit,
        }
        let result = store.cleanup_project_close(&current, &registry);
        match wrong {
            Wrong::Status => assert!(
                matches!(&result, Err(ProjectCleanupError::Close(CloseConflict))),
                "错前序必须拒绝且不改写：{result:?}"
            ),
            Wrong::Id => assert!(matches!(
                result,
                Err(ProjectCleanupError::Close(UnknownCloseIntent))
            )),
            Wrong::Fingerprint => assert!(matches!(
                result,
                Err(ProjectCleanupError::Close(CloseConflict))
            )),
            Wrong::Epoch => assert!(matches!(
                result,
                Err(ProjectCleanupError::Close(StoreEpochConflict))
            )),
            Wrong::Scope => assert!(matches!(
                result,
                Err(ProjectCleanupError::Close(InvalidRegistration))
            )),
        }
    }
    assert_eq!(project_snapshot_of(&mut store), before);
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(stopped));
    assert_eq!(project_rows(&store, "terminals", PROJECT_A), 2);
}

#[test]
fn ordinary_snapshot_and_close_commit_keep_eager_project_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = multi_project_snapshot(project_id(PROJECT_A));
    let (candidate, _) = original.without_project(project_id(PROJECT_A)).unwrap();
    store.save_project_snapshot(&original).unwrap();
    store.save_project_snapshot(&candidate).unwrap();
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 0);
    assert_eq!(project_rows(&store, "terminals", PROJECT_A), 0);

    store.save_project_snapshot(&original).unwrap();
    store
        .commit_close_intent(&candidate, &empty_registration(CLOSE_ID))
        .unwrap();
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 0);
    assert_eq!(project_rows(&store, "terminals", PROJECT_A), 0);
}

#[test]
fn project_cleanup_faults_roll_back_every_fact_and_allow_same_current_retry() {
    let faults = [
        abort_trigger_sql(
            "reject_project_cleanup",
            "DELETE",
            "projects",
            Some(&format!("OLD.project_id = '{PROJECT_A}'")),
            "injected project delete failure",
        ),
        abort_trigger_sql(
            "reject_project_cleanup",
            "DELETE",
            "view_states",
            Some(&format!("OLD.scope = 'project:{PROJECT_A}'")),
            "injected view delete failure",
        ),
        abort_trigger_sql(
            "reject_project_cleanup",
            "UPDATE",
            "view_states",
            Some("OLD.view_key LIKE '%nav%'"),
            "injected nav update failure",
        ),
        abort_trigger_sql(
            "reject_project_cleanup",
            "UPDATE",
            "close_intents",
            Some("NEW.commit_status = 'cleanup_committed'"),
            "injected state advance failure",
        ),
    ];
    for fault in faults {
        let temp = tempfile::tempdir().unwrap();
        let fixture = &mut project_cleanup_fixture(&temp, CLOSE_ID);
        let current = fixture.current.clone();
        let before = project_snapshot_of(&mut fixture.store);
        let nav_key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let before_nav = fixture
            .store
            .view_state(&nav_key, &fixture.registry)
            .unwrap();
        fixture
            .store
            .database
            .connection
            .execute_batch(&fault)
            .unwrap();

        assert!(
            fixture
                .store
                .cleanup_project_close(&current, &fixture.registry)
                .is_err()
        );
        assert_eq!(project_snapshot_of(&mut fixture.store), before);
        assert_eq!(project_rows(&fixture.store, "terminals", PROJECT_A), 2);
        assert!(
            fixture
                .store
                .view_state(&settings_key(PROJECT_A), &fixture.registry)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            fixture
                .store
                .view_state(&nav_key, &fixture.registry)
                .unwrap(),
            before_nav
        );
        assert_eq!(
            load_close(&mut fixture.store, CLOSE_ID),
            Some(current.clone())
        );

        drop_trigger(&fixture.store.database.connection, "reject_project_cleanup");
        let cleaned = fixture
            .store
            .cleanup_project_close(&current, &fixture.registry)
            .unwrap();
        assert_eq!(cleaned.commit_status, CleanupCommitted);
        assert_eq!(project_rows(&fixture.store, "projects", PROJECT_A), 0);
        assert!(
            fixture
                .store
                .view_state(&settings_key(PROJECT_A), &fixture.registry)
                .unwrap()
                .is_none()
        );
    }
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
fn corrupt_close_objects_and_project_scopes_are_reported() {
    let object_cases = [
        (
            "unknown decision",
            "UPDATE close_objects SET decision = 'unknown'",
        ),
        (
            "negative generation",
            "UPDATE close_objects SET object_generation = -1",
        ),
        (
            "empty object key",
            "UPDATE close_objects SET object_key = ''",
        ),
        (
            "non-text decision",
            "UPDATE close_objects SET decision = x'ff'",
        ),
    ];
    for (name, corruption) in object_cases {
        let temp = tempfile::tempdir().unwrap();
        let mut store = corrupt_close_store(&temp, &object_registration(CLOSE_ID), corruption);
        assert!(
            matches!(store.load_close_intent(CLOSE_ID), Err(CorruptRecord)),
            "{name} 必须报告损坏"
        );
    }

    let project_cases = [
        ("missing project", None),
        ("invalid project", Some("not-a-project")),
    ];
    for (name, project) in project_cases {
        let temp = tempfile::tempdir().unwrap();
        let corruption = match project {
            None => "UPDATE close_intents SET project_id = NULL".to_owned(),
            Some(project) => format!("UPDATE close_intents SET project_id = '{project}'"),
        };
        let mut store = corrupt_close_store(
            &temp,
            &registration(
                CLOSE_ID,
                CloseScope::Project {
                    project_id: project_id(PROJECT_A),
                },
                Vec::new(),
            ),
            &corruption,
        );
        assert!(
            matches!(store.load_close_intent(CLOSE_ID), Err(CorruptRecord)),
            "{name} 必须报告损坏"
        );
    }
}

#[test]
fn empty_persisted_close_id_is_corrupt_and_input_id_is_validated() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    store
        .register_close_intent(&empty_registration(CLOSE_ID))
        .unwrap();
    store
        .database
        .connection
        .execute("UPDATE close_intents SET close_id = ''", [])
        .unwrap();

    assert!(matches!(
        store.unfinished_close_intents(),
        Err(CorruptRecord)
    ));
    assert!(matches!(
        store.load_close_intent(""),
        Err(InvalidRegistration)
    ));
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
fn rejected_close_transitions_never_modify_records() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = object_registration(CLOSE_ID);
    store.register_close_intent(&original).unwrap();
    let fingerprint = original.intent.fingerprint();

    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            Collected,
            PtyStopped,
            fingerprint,
            EPOCH
        ),
        Err(InvalidTransition)
    ));
    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            Collected,
            Collected,
            fingerprint,
            EPOCH
        ),
        Err(InvalidTransition)
    ));
    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            StateCommitted,
            PtyStopped,
            fingerprint,
            EPOCH
        ),
        Err(CloseConflict)
    ));
    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            Collected,
            StateCommitted,
            &[8; 32],
            EPOCH
        ),
        Err(CloseConflict)
    ));
    store
        .rotate_store_epoch("run-close", EPOCH, OTHER_EPOCH)
        .unwrap();
    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            Collected,
            StateCommitted,
            fingerprint,
            EPOCH
        ),
        Err(StoreEpochConflict)
    ));
    store
        .rotate_store_epoch("run-close", OTHER_EPOCH, EPOCH)
        .unwrap();
    assert!(matches!(
        advance_result(
            &mut store,
            "close-missing",
            Collected,
            StateCommitted,
            fingerprint,
            EPOCH
        ),
        Err(UnknownCloseIntent)
    ));
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(original.clone()));

    let committed = advance(&mut store, &original, StateCommitted);
    assert!(matches!(
        advance_result(
            &mut store,
            CLOSE_ID,
            StateCommitted,
            Collected,
            fingerprint,
            EPOCH
        ),
        Err(InvalidTransition)
    ));
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(committed));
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

#[test]
fn close_scope_round_trips_update_handoff_without_project() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let expected = registration(CLOSE_ID, CloseScope::UpdateHandoff, Vec::new());
    store.register_close_intent(&expected).unwrap();
    assert_eq!(load_close(&mut store, CLOSE_ID), Some(expected));
    assert_eq!(
        store
            .database
            .connection
            .query_row(
                "SELECT project_id FROM close_intents WHERE close_id = ?1",
                [CLOSE_ID],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap(),
        None
    );
}

#[test]
fn save_decision_requires_completion_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let mut unproven = object_registration("close-save-unproven");
    unproven.save_completed = false;
    assert!(matches!(
        store.register_close_intent(&unproven),
        Err(InvalidRegistration)
    ));
    assert_eq!(count(&store, "close_intents"), 0);
    let archive = tempfile::tempdir().unwrap();
    let current = PersistedCloseIntent {
        save_completed: false,
        close_id: "close-save-pending".to_owned(),
        scope: CloseScope::Project {
            project_id: project_id(PROJECT_A),
        },
        store_epoch: EPOCH.to_owned(),
        intent: CloseIntent::new(
            vec![object("document:replacement", 1, CloseDecision::Save)],
            [3; 32],
        )
        .unwrap(),
        commit_status: StateCommitted,
    };
    assert_eq!(
        store
            .advance_startup_close_fact(&current, archive.path(), &cleanup_view_registry())
            .unwrap(),
        StartupCloseStep::Pending
    );
}

#[test]
fn persisted_scope_mismatch_is_corrupt_on_load() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let snapshot = multi_project_snapshot(project_id(PROJECT_A));
    store.save_project_snapshot(&snapshot).unwrap();
    let mismatched = registration(
        CLOSE_ID,
        CloseScope::Panels {
            project_id: project_id(PROJECT_A),
        },
        vec![object("terminal:z", 0, CloseDecision::NotRequired)],
    );
    store.register_close_intent(&mismatched).unwrap();
    assert!(matches!(
        store.load_close_intent(CLOSE_ID),
        Err(CorruptRecord)
    ));
}

#[test]
fn ordinary_snapshot_save_rejects_retained_unfinished_close_project() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    let current = fixture.store;
    let mut store = current;
    assert!(matches!(
        store.save_project_snapshot(&fixture.original),
        Err(ProjectStoreError::CorruptRecord)
    ));
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 1);
}
