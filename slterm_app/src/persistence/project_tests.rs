use std::str::FromStr;

use slterm_path::CanonicalPath;
use slterm_workspace::{
    PanelGroup, PanelGroupId, Project, ProjectId, ProjectLayout, ProjectRegistry,
    ProjectRootStatus, ProjectSnapshot, RunIntent, TerminalId, TerminalRecord, ViewKey,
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
