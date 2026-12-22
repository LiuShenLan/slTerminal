use std::str::FromStr;

use rusqlite::params;
use slterm_path::CanonicalPath;
use slterm_workspace::{
    PROJECT_LAYOUT_DTO_VERSION, PanelGroup, PanelGroupId, Project, ProjectId, ProjectLayout,
    ProjectRegistry, ProjectRootStatus, ProjectSnapshot, RunIntent, TerminalId, TerminalRecord,
    ViewKey,
};
use tempfile::TempDir;

use super::*;
use crate::persistence::test_support::{app_paths, project_snapshot_of};
use ProjectStoreError::*;

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const GROUP_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2b";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";
const TERMINAL_A_SECOND: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2b";
const TERMINAL_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2c";

fn open_store(temp: &TempDir) -> WorkspaceDatabase {
    WorkspaceDatabase::open(&app_paths(temp)).unwrap()
}

fn query_one<T: rusqlite::types::FromSql>(
    store: &WorkspaceDatabase,
    sql: &str,
    params: impl rusqlite::Params,
) -> T {
    store
        .database
        .connection
        .query_row(sql, params, |row| row.get(0))
        .unwrap()
}

fn project_name(store: &WorkspaceDatabase, project_id: &str) -> String {
    query_one(
        store,
        "SELECT display_name FROM projects WHERE project_id = ?1",
        [project_id],
    )
}

fn terminal_count(store: &WorkspaceDatabase, terminal_id: &str) -> i64 {
    query_one(
        store,
        "SELECT COUNT(*) FROM terminals WHERE terminal_id = ?1",
        [terminal_id],
    )
}

fn non_unicode_path() -> CanonicalPath {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    let mut path = OsString::from("D:/");
    path.push(OsString::from_wide(&[0xd800]));
    CanonicalPath::new(PathBuf::from(path)).unwrap()
}

fn populated_store(temp: &TempDir) -> WorkspaceDatabase {
    let mut store = WorkspaceDatabase::open(&app_paths(temp)).unwrap();
    save_registry(&mut store, &sample_registry()).unwrap();
    store
}

fn id(text: &str) -> ProjectId {
    ProjectId::from_str(text).unwrap()
}

fn root(text: &str) -> CanonicalPath {
    CanonicalPath::new(text).unwrap()
}

fn terminal(project_id: ProjectId, text: &str) -> ViewKey {
    ViewKey::Terminal {
        project_id,
        terminal_id: TerminalId::from_str(text).unwrap(),
    }
}

fn nonempty_layout() -> ProjectLayout {
    let project_id = id(PROJECT_A);
    let view = terminal(project_id, TERMINAL_A);
    ProjectLayout::new(
        project_id,
        PanelGroupId::from_str(GROUP_A).unwrap(),
        PanelGroup::new(vec![view.clone()], view).unwrap(),
    )
    .unwrap()
}

fn sample_registry() -> ProjectRegistry {
    let project_a = Project::restore(
        id(PROJECT_A),
        root("D:/work/a"),
        "same".to_owned(),
        nonempty_layout(),
        ProjectRootStatus::Inaccessible,
    )
    .unwrap();
    let project_b = Project::restore(
        id(PROJECT_B),
        root("D:/work/b"),
        "same-b".to_owned(),
        ProjectLayout::empty(id(PROJECT_B)),
        ProjectRootStatus::RelocationRequired,
    )
    .unwrap();
    ProjectRegistry::restore(vec![project_a, project_b], Some(id(PROJECT_B))).unwrap()
}

fn registry_with_two_terminals() -> ProjectRegistry {
    let mut registry = sample_registry();
    let view = terminal(id(PROJECT_B), TERMINAL_B);
    registry
        .edit_layout(id(PROJECT_B), |layout| {
            layout.open_first_group(
                PanelGroupId::from_str(GROUP_B).unwrap(),
                PanelGroup::new(vec![view.clone()], view).unwrap(),
            )
        })
        .unwrap();
    registry
}

fn snapshot(registry: ProjectRegistry) -> ProjectSnapshot {
    let mut records = Vec::new();
    for project in registry.projects() {
        for view in project.layout().view_keys() {
            if let ViewKey::Terminal {
                project_id,
                terminal_id,
            } = view
            {
                records.push(
                    TerminalRecord::new(
                        terminal_id,
                        project_id,
                        root("D:/work/terminal"),
                        root("C:/shell/pwsh.exe"),
                        TerminalMetadata::new(None, None),
                        RunIntent::Launch,
                    )
                    .unwrap(),
                );
            }
        }
    }
    ProjectSnapshot::restore(registry, records).unwrap()
}

fn record(project: &str, terminal: &str) -> TerminalRecord {
    TerminalRecord::new(
        TerminalId::from_str(terminal).unwrap(),
        id(project),
        root("D:/work/terminal"),
        root("C:/shell/pwsh.exe"),
        TerminalMetadata::new(None, None),
        RunIntent::Launch,
    )
    .unwrap()
}

fn insert_terminal(
    registry: &mut ProjectRegistry,
    project: &str,
    group: &str,
    terminal_text: &str,
) -> TerminalRecord {
    let project_id = id(project);
    registry
        .edit_layout(project_id, |layout| {
            layout.insert_view(
                PanelGroupId::from_str(group).unwrap(),
                terminal(project_id, terminal_text),
            )
        })
        .unwrap();
    record(project, terminal_text)
}

fn versioned_snapshot(version: &str) -> ProjectSnapshot {
    let mut projects = Vec::new();
    let mut records = Vec::new();
    for index in 0..24_u8 {
        let project_id = id(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{index:02x}"));
        let terminal_id =
            TerminalId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b{index:02x}"))
                .unwrap();
        let view = ViewKey::Terminal {
            project_id,
            terminal_id,
        };
        let layout = ProjectLayout::new(
            project_id,
            PanelGroupId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a{index:02x}"))
                .unwrap(),
            PanelGroup::new(vec![view.clone()], view).unwrap(),
        )
        .unwrap();
        projects.push(
            Project::restore(
                project_id,
                root(&format!("D:/work/{index}")),
                format!("{version}-{index}"),
                layout,
                ProjectRootStatus::Ready,
            )
            .unwrap(),
        );
        records.push(
            TerminalRecord::new(
                terminal_id,
                project_id,
                root("D:/work/terminal"),
                root("C:/shell/pwsh.exe"),
                TerminalMetadata::new(Some(version.to_owned()), None),
                RunIntent::Launch,
            )
            .unwrap(),
        );
    }
    let active = projects.first().map(Project::id);
    ProjectSnapshot::restore(ProjectRegistry::restore(projects, active).unwrap(), records).unwrap()
}

fn save_registry(
    store: &mut WorkspaceDatabase,
    registry: &ProjectRegistry,
) -> Result<(), ProjectStoreError> {
    store.save_project_snapshot(&snapshot(registry.clone()))
}

fn load_registry(store: &mut WorkspaceDatabase) -> Result<ProjectRegistry, ProjectStoreError> {
    Ok(store.load_project_snapshot()?.registry().clone())
}

fn revision(store: &WorkspaceDatabase, project_id: &str) -> i64 {
    query_one(
        store,
        "SELECT revision FROM project_layouts WHERE project_id = ?1",
        [project_id],
    )
}

fn terminal_rowid(store: &WorkspaceDatabase, terminal_id: &str) -> i64 {
    query_one(
        store,
        "SELECT rowid FROM terminals WHERE terminal_id = ?1",
        [terminal_id],
    )
}

#[test]
fn project_snapshot_store_round_trips_terminal_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let record = TerminalRecord::new(
        TerminalId::from_str(TERMINAL_A).unwrap(),
        id(PROJECT_A),
        root("D:/work/terminal"),
        root("C:/Program Files/PowerShell/7/pwsh.exe"),
        TerminalMetadata::new(
            Some("构建终端".to_owned()),
            Some(AgentSession {
                source: "claude".to_owned(),
                session_id: Some("session-a".to_owned()),
                session_file: None,
            }),
        ),
        RunIntent::Exited,
    )
    .unwrap();
    let expected = ProjectSnapshot::restore(sample_registry(), vec![record]).unwrap();

    assert!(store.save_project_snapshot(&expected).is_ok());
    drop(store);

    let mut reopened = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(project_snapshot_of(&mut reopened), expected);
    assert!(
        reopened
            .database
            .connection
            .execute(
                "UPDATE terminals SET agent_source = NULL WHERE terminal_id = ?1",
                [TERMINAL_A],
            )
            .is_err(),
        "没有来源的会话 ID 不得形成可恢复记录"
    );
}

#[test]
fn project_snapshot_store_load_returns_only_committed_generations() {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};

    enum WriteEvent {
        Blocked,
        Finished,
    }

    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let first = versioned_snapshot("first");
    let second = versioned_snapshot("second");
    let mut writer = WorkspaceDatabase::open(&paths).unwrap();
    writer.save_project_snapshot(&first).unwrap();

    let reader_paths = paths.clone();
    let (paused_sender, paused_receiver) = std::sync::mpsc::channel();
    let (release_sender, release_receiver) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut store = WorkspaceDatabase::open(&reader_paths).unwrap();
        store
            .database
            .connection
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(move |event: TraceEvent<'_>| {
                    if let TraceEvent::Stmt(statement, _) = event
                        && statement.sql().contains("FROM terminals")
                    {
                        paused_sender.send(()).unwrap();
                        release_receiver.recv().unwrap();
                    }
                }),
            )
            .unwrap();
        project_snapshot_of(&mut store)
    });
    paused_receiver.recv().unwrap();

    let (write_event_sender, write_event_receiver) = std::sync::mpsc::channel();
    let blocked_sender = write_event_sender.clone();
    writer
        .database
        .connection
        .busy_handler(Some(move |_| {
            blocked_sender.send(WriteEvent::Blocked).unwrap();
            false
        }))
        .unwrap();
    let writer_snapshot = second.clone();
    let writer_thread = std::thread::spawn(move || {
        let result = writer.save_project_snapshot(&writer_snapshot);
        write_event_sender.send(WriteEvent::Finished).unwrap();
        (writer, result)
    });

    // 读事务持锁时写方先报告 blocked；无读事务时写方先提交，形成确定的跨查询交错。
    let first_write_event = write_event_receiver.recv().unwrap();
    release_sender.send(()).unwrap();
    let loaded = reader.join().unwrap();
    let (mut writer, first_write) = writer_thread.join().unwrap();
    match first_write_event {
        WriteEvent::Blocked => {
            assert!(first_write.is_err());
            assert_eq!(loaded, first);
            writer
                .database
                .connection
                .busy_handler(None::<fn(i32) -> bool>)
                .unwrap();
            writer.save_project_snapshot(&second).unwrap();
            let mut reopened = WorkspaceDatabase::open(&paths).unwrap();
            assert_eq!(project_snapshot_of(&mut reopened), second);
        }
        WriteEvent::Finished => {
            first_write.unwrap();
            assert!(
                loaded == first || loaded == second,
                "恢复不得混合两个已提交世代"
            );
        }
    }
}

#[test]
fn project_snapshot_store_rejects_terminal_identity_reassignment() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let original = snapshot(sample_registry());
    store.save_project_snapshot(&original).unwrap();

    let mut moved_registry = sample_registry();
    moved_registry
        .edit_layout(id(PROJECT_A), |layout| {
            layout.close_view(&terminal(id(PROJECT_A), TERMINAL_A))
        })
        .unwrap();
    let moved_view = terminal(id(PROJECT_B), TERMINAL_A);
    moved_registry
        .edit_layout(id(PROJECT_B), |layout| {
            layout.open_first_group(
                PanelGroupId::from_str(GROUP_B).unwrap(),
                PanelGroup::new(vec![moved_view.clone()], moved_view).unwrap(),
            )
        })
        .unwrap();
    let moved = ProjectSnapshot::restore(
        moved_registry,
        vec![
            TerminalRecord::new(
                TerminalId::from_str(TERMINAL_A).unwrap(),
                id(PROJECT_B),
                root("D:/work/terminal"),
                root("C:/shell/pwsh.exe"),
                TerminalMetadata::new(None, None),
                RunIntent::Launch,
            )
            .unwrap(),
        ],
    )
    .unwrap();
    assert!(matches!(
        store.save_project_snapshot(&moved),
        Err(CorruptRecord)
    ));
    assert_eq!(project_snapshot_of(&mut store), original);
}

#[test]
fn project_snapshot_store_save_rejects_corrupt_retained_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let original = snapshot(sample_registry());
    store.save_project_snapshot(&original).unwrap();
    store
        .database
        .connection
        .execute(
            "UPDATE terminals SET run_intent = 'unknown' WHERE terminal_id = ?1",
            [TERMINAL_A],
        )
        .unwrap();
    let mut changed = original.clone();
    changed
        .edit_registry(|registry| registry.rename_project(id(PROJECT_A), "changed"))
        .unwrap();

    assert!(matches!(
        store.save_project_snapshot(&changed),
        Err(CorruptRecord)
    ));
    assert_eq!(project_name(&store, PROJECT_A), "same");
}

#[test]
fn project_registry_store_round_trips_ordered_projects_and_layout() {
    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let expected = sample_registry();

    let saved = save_registry(&mut store, &expected);
    assert!(saved.is_ok(), "合法项目聚合必须可保存");
    drop(store);

    let mut reopened = WorkspaceDatabase::open(&paths).unwrap();
    let restored = load_registry(&mut reopened);
    assert!(restored.is_ok(), "已保存项目聚合必须可恢复");
    assert_eq!(restored.unwrap(), expected);
}

#[test]
fn project_registry_store_updates_revision_without_recreating_retained_terminals() {
    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    let mut registry = registry_with_two_terminals();
    save_registry(&mut store, &registry).unwrap();
    let terminal_a_rowid = terminal_rowid(&store, TERMINAL_A);
    let terminal_b_rowid = terminal_rowid(&store, TERMINAL_B);

    save_registry(&mut store, &registry).unwrap();
    assert_eq!(revision(&store, PROJECT_A), 0);
    assert_eq!(terminal_rowid(&store, TERMINAL_A), terminal_a_rowid);
    assert_eq!(terminal_rowid(&store, TERMINAL_B), terminal_b_rowid);
    registry.rename_project(id(PROJECT_A), "renamed").unwrap();
    let second = insert_terminal(&mut registry, PROJECT_A, GROUP_A, TERMINAL_A_SECOND);
    registry.remove_project(id(PROJECT_B)).unwrap();
    let changed = ProjectSnapshot::restore(
        registry.clone(),
        vec![record(PROJECT_A, TERMINAL_A), second],
    )
    .unwrap();
    store.save_project_snapshot(&changed).unwrap();

    assert_eq!(revision(&store, PROJECT_A), 1);
    assert_eq!(terminal_rowid(&store, TERMINAL_A), terminal_a_rowid);
    assert_eq!(terminal_count(&store, TERMINAL_B), 0);
    assert_eq!(load_registry(&mut store).unwrap(), registry);
    assert_eq!(PROJECT_LAYOUT_DTO_VERSION, 1);
}

#[test]
fn project_registry_store_rejects_missing_layout_instead_of_dropping_project() {
    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    save_registry(&mut store, &sample_registry()).unwrap();
    store
        .database
        .connection
        .execute(
            "DELETE FROM project_layouts WHERE project_id = ?1",
            [PROJECT_A],
        )
        .unwrap();

    assert!(matches!(load_registry(&mut store), Err(CorruptRecord)));
}

#[test]
fn project_registry_store_distinguishes_corruption_and_unsupported_layout() {
    enum Expected {
        Corrupt,
        UnsupportedVersion,
        InvalidStructure,
    }
    let cases = [
        (
            "UPDATE projects SET root_status = 'unknown' WHERE project_id = ?1",
            Expected::Corrupt,
        ),
        (
            "DELETE FROM panel_groups WHERE project_id = ?1",
            Expected::Corrupt,
        ),
        (
            "UPDATE project_layouts SET dto_version = 2 WHERE project_id = ?1",
            Expected::UnsupportedVersion,
        ),
        (
            "UPDATE project_layouts SET layout_json = '{}' WHERE project_id = ?1",
            Expected::InvalidStructure,
        ),
    ];
    for (sql, expected) in cases {
        let temp = tempfile::tempdir().unwrap();
        let mut store = populated_store(&temp);
        store.database.connection.execute(sql, [PROJECT_A]).unwrap();
        let result = load_registry(&mut store);
        match expected {
            Expected::Corrupt => assert!(matches!(result, Err(CorruptRecord)), "{sql}"),
            Expected::UnsupportedVersion => assert!(
                matches!(result, Err(Layout(LayoutDtoError::UnsupportedVersion))),
                "{sql}"
            ),
            Expected::InvalidStructure => assert!(
                matches!(result, Err(Layout(LayoutDtoError::InvalidStructure))),
                "{sql}"
            ),
        }
    }
}

#[test]
fn project_registry_store_save_failures_preserve_committed_snapshot() {
    let original = sample_registry();
    let revision_temp = tempfile::tempdir().unwrap();
    let mut revision_store = populated_store(&revision_temp);
    revision_store
        .database
        .connection
        .execute(
            "UPDATE project_layouts SET revision = ?1 WHERE project_id = ?2",
            params![i64::MAX, PROJECT_A],
        )
        .unwrap();
    let mut changed = sample_registry();
    changed.rename_project(id(PROJECT_A), "changed").unwrap();
    let second = insert_terminal(&mut changed, PROJECT_A, GROUP_A, TERMINAL_A_SECOND);
    let changed =
        ProjectSnapshot::restore(changed, vec![record(PROJECT_A, TERMINAL_A), second]).unwrap();
    assert!(matches!(
        revision_store.save_project_snapshot(&changed),
        Err(RevisionExhausted)
    ));
    assert_eq!(load_registry(&mut revision_store).unwrap(), original);

    let version_temp = tempfile::tempdir().unwrap();
    let mut version_store = populated_store(&version_temp);
    version_store
        .database
        .connection
        .execute(
            "UPDATE project_layouts SET dto_version = 2 WHERE project_id = ?1",
            [PROJECT_A],
        )
        .unwrap();
    let changed = sample_registry();
    assert!(matches!(
        save_registry(&mut version_store, &changed),
        Err(Layout(LayoutDtoError::UnsupportedVersion))
    ));
    assert_eq!(project_name(&version_store, PROJECT_A), "same");
}

/// 非 Unicode 项目根不得经替换字符进入持久库。
#[test]
fn project_registry_store_rejects_non_unicode_root_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let project = Project::restore(
        id(PROJECT_A),
        non_unicode_path(),
        "project".to_owned(),
        ProjectLayout::empty(id(PROJECT_A)),
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let registry = ProjectRegistry::restore(vec![project], Some(id(PROJECT_A))).unwrap();

    assert!(matches!(
        save_registry(&mut store, &registry),
        Err(CorruptRecord)
    ));
    assert_eq!(load_registry(&mut store).unwrap(), ProjectRegistry::new());
}

#[test]
fn project_registry_store_swaps_roots_without_recreating_terminals() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    let original = registry_with_two_terminals();
    save_registry(&mut store, &original).unwrap();
    let terminal_a_rowid = terminal_rowid(&store, TERMINAL_A);
    let terminal_b_rowid = terminal_rowid(&store, TERMINAL_B);
    let project_a = Project::restore(
        id(PROJECT_A),
        root("D:/work/b"),
        "a".to_owned(),
        nonempty_layout(),
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let project_b = Project::restore(
        id(PROJECT_B),
        root("D:/work/a"),
        "b".to_owned(),
        original.project(id(PROJECT_B)).unwrap().layout().clone(),
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let swapped =
        ProjectRegistry::restore(vec![project_a, project_b], Some(id(PROJECT_B))).unwrap();

    let saved = save_registry(&mut store, &swapped);
    assert!(saved.is_ok(), "合法根交换必须可保存");
    assert_eq!(load_registry(&mut store).unwrap(), swapped);
    assert_eq!(terminal_rowid(&store, TERMINAL_A), terminal_a_rowid);
    assert_eq!(terminal_rowid(&store, TERMINAL_B), terminal_b_rowid);
}

#[test]
fn project_registry_transaction_rejects_cross_project_group_duplicates() {
    let mut changed = snapshot(sample_registry());
    let error = changed
        .edit_layout(id(PROJECT_B), |layout| {
            layout.open_first_group(
                PanelGroupId::from_str(GROUP_A).unwrap(),
                PanelGroup::new(
                    vec![terminal(id(PROJECT_B), TERMINAL_A_SECOND)],
                    terminal(id(PROJECT_B), TERMINAL_A_SECOND),
                )
                .unwrap(),
            )?;
            Ok::<(), slterm_workspace::ProjectCommandError>(())
        })
        .unwrap_err();
    assert!(matches!(
        error,
        slterm_workspace::ProjectCommandError::Registry(
            ProjectRegistryError::DuplicatePanelGroup(group)
        ) if group == PanelGroupId::from_str(GROUP_A).unwrap()
    ));
}

#[test]
fn project_registry_store_late_failure_rolls_back_prior_project_writes() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = open_store(&temp);
    save_registry(&mut store, &registry_with_two_terminals()).unwrap();
    store
        .database
        .connection
        .execute(
            "UPDATE project_layouts SET revision = ?1 WHERE project_id = ?2",
            params![i64::MAX, PROJECT_B],
        )
        .unwrap();
    let original = load_registry(&mut store).unwrap();
    let mut changed = registry_with_two_terminals();
    changed.rename_project(id(PROJECT_A), "changed-a").unwrap();
    let second = insert_terminal(&mut changed, PROJECT_A, GROUP_A, TERMINAL_A_SECOND);
    changed.rename_project(id(PROJECT_B), "changed-b").unwrap();
    changed
        .edit_layout(id(PROJECT_B), |layout| {
            layout.close_view(&terminal(id(PROJECT_B), TERMINAL_B))
        })
        .unwrap();
    let changed =
        ProjectSnapshot::restore(changed, vec![record(PROJECT_A, TERMINAL_A), second]).unwrap();

    assert!(matches!(
        store.save_project_snapshot(&changed),
        Err(RevisionExhausted)
    ));
    assert_eq!(load_registry(&mut store).unwrap(), original);
    assert_eq!(
        store
            .database
            .connection
            .query_row("SELECT COUNT(*) FROM terminals", [], |row| row
                .get::<_, i64>(0)),
        Ok(2)
    );
}

#[test]
fn project_snapshot_save_cleans_orphan_document_rows() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = populated_store(&temp);
    let orphan = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f99";
    store
    .database
    .connection
    .execute(
        "INSERT INTO documents (document_id, location_json, file_identity_json)              VALUES (?1, '{\"path\":\"D:/work/orphan.txt\",\"version\":1}', NULL)",
        [orphan],
    )
    .unwrap();
    let recovered = store.recover_project_snapshot().unwrap();
    store.save_project_snapshot(&recovered).unwrap();
    let count: i64 = store
        .database
        .connection
        .query_row("SELECT COUNT(*) FROM documents", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0, "孤儿 Document 行必须随保存清理");
    assert_eq!(project_snapshot_of(&mut store), recovered);
}
