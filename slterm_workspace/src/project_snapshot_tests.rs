use std::str::FromStr;

use slterm_document::DocumentId;
use slterm_path::{CanonicalPath, ResolvedPath};

use crate::{
    NewTerminalSpec, PanelGroup, PanelGroupId, Project, ProjectCommandError, ProjectId,
    ProjectLayout, ProjectRegistry, ProjectRootStatus, ProjectSnapshot, ProjectSnapshotError,
    RunIntent, TerminalId, TerminalMetadata, TerminalRecord, ViewKey,
};

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";
const TERMINAL_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2b";
const DOCUMENT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";

fn project_id(text: &str) -> ProjectId {
    ProjectId::from_str(text).unwrap()
}

fn terminal_id(text: &str) -> TerminalId {
    TerminalId::from_str(text).unwrap()
}

fn path(text: &str) -> CanonicalPath {
    CanonicalPath::new(text).unwrap()
}

fn record(project: &str, terminal: &str) -> TerminalRecord {
    TerminalRecord::new(
        terminal_id(terminal),
        project_id(project),
        path("D:/work/a"),
        path("C:/Program Files/PowerShell/7/pwsh.exe"),
        TerminalMetadata::new(Some("build".to_owned()), None),
        RunIntent::Launch,
    )
    .unwrap()
}

fn registry_with_views(terminals: &[&str]) -> ProjectRegistry {
    let project_id = project_id(PROJECT_A);
    let views = terminals
        .iter()
        .map(|terminal| ViewKey::Terminal {
            project_id,
            terminal_id: terminal_id(terminal),
        })
        .collect::<Vec<_>>();
    let layout = if views.is_empty() {
        ProjectLayout::empty(project_id)
    } else {
        ProjectLayout::new(
            project_id,
            PanelGroupId::from_str(GROUP_A).unwrap(),
            PanelGroup::new(views.clone(), views[0].clone()).unwrap(),
        )
        .unwrap()
    };
    ProjectRegistry::restore(
        vec![
            Project::restore(
                project_id,
                path("D:/work/a"),
                "a".to_owned(),
                layout,
                ProjectRootStatus::Ready,
            )
            .unwrap(),
        ],
        Some(project_id),
    )
    .unwrap()
}

fn group_id(text: &str) -> PanelGroupId {
    PanelGroupId::from_str(text).unwrap()
}

fn view(project: &str, terminal: &str) -> ViewKey {
    ViewKey::Terminal {
        project_id: project_id(project),
        terminal_id: terminal_id(terminal),
    }
}

fn empty_snapshot() -> ProjectSnapshot {
    let mut registry = ProjectRegistry::new();
    registry
        .add_project(project_id(PROJECT_A), path("D:/work/a"))
        .unwrap();
    ProjectSnapshot::restore(registry, Vec::new()).unwrap()
}

fn document_id(text: &str) -> DocumentId {
    DocumentId::from_str(text).unwrap()
}

fn document_location(text: &str) -> ResolvedPath {
    ResolvedPath::new(path(text), None)
}

fn new_terminal_spec(project: &str, group: &str, terminal: &str) -> NewTerminalSpec {
    NewTerminalSpec {
        project_id: project_id(project),
        terminal_id: terminal_id(terminal),
        target_group: group_id(group),
        shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
        cwd: None,
        cwd_root_grant: None,
        custom_title: None,
    }
}

fn snapshot_with_terminals(terminals: &[&str]) -> ProjectSnapshot {
    ProjectSnapshot::restore(
        registry_with_views(terminals),
        terminals
            .iter()
            .map(|terminal| record(PROJECT_A, terminal))
            .collect(),
    )
    .unwrap()
}

fn single_terminal_snapshot() -> ProjectSnapshot {
    snapshot_with_terminals(&[TERMINAL_A])
}

#[test]
fn project_snapshot_rejects_invalid_terminal_records() {
    assert_eq!(
        ProjectSnapshot::restore(registry_with_views(&[TERMINAL_A]), Vec::new()),
        Err(ProjectSnapshotError::MissingTerminal(terminal_id(
            TERMINAL_A
        )))
    );
    assert_eq!(
        ProjectSnapshot::restore(
            registry_with_views(&[]),
            vec![record(PROJECT_A, TERMINAL_A)],
        ),
        Err(ProjectSnapshotError::OrphanTerminal(terminal_id(
            TERMINAL_A
        )))
    );
    assert_eq!(
        ProjectSnapshot::restore(
            registry_with_views(&[]),
            vec![record(PROJECT_B, TERMINAL_A)],
        ),
        Err(ProjectSnapshotError::TerminalProjectNotFound(terminal_id(
            TERMINAL_A
        )))
    );
    let mut registry = registry_with_views(&[TERMINAL_A]);
    registry
        .add_project(project_id(PROJECT_B), path("D:/work/b"))
        .unwrap();
    assert_eq!(
        ProjectSnapshot::restore(registry, vec![record(PROJECT_B, TERMINAL_A)]),
        Err(ProjectSnapshotError::TerminalProjectMismatch(terminal_id(
            TERMINAL_A
        )))
    );
    assert_eq!(
        ProjectSnapshot::restore(
            registry_with_views(&[TERMINAL_A]),
            vec![record(PROJECT_A, TERMINAL_A), record(PROJECT_A, TERMINAL_A)],
        ),
        Err(ProjectSnapshotError::DuplicateTerminal(terminal_id(
            TERMINAL_A
        )))
    );
}

#[test]
fn new_terminal_cwd_policy_defaults_persists_grant_and_rejects_outside_project() {
    let original = empty_snapshot();
    let (_, default_record) = original
        .with_new_terminal(new_terminal_spec(PROJECT_A, GROUP_A, TERMINAL_A))
        .unwrap();
    assert_eq!(default_record.cwd(), &path("D:/work/a"));

    let mut nested = new_terminal_spec(PROJECT_A, GROUP_A, TERMINAL_A);
    nested.cwd = Some(path("D:/work/a/nested/child"));
    let (_, nested_record) = original.with_new_terminal(nested).unwrap();
    assert_eq!(nested_record.cwd(), &path("D:/work/a/nested/child"));

    let mut outside = new_terminal_spec(PROJECT_A, GROUP_A, TERMINAL_A);
    outside.cwd = Some(path("D:/work/ab/nested"));
    assert_eq!(
        original.with_new_terminal(outside),
        Err(ProjectCommandError::TerminalCwdOutsideProject)
    );

    let mut granted = new_terminal_spec(PROJECT_A, GROUP_A, TERMINAL_A);
    granted.cwd = Some(path("D:/agents/claude/project"));
    granted.cwd_root_grant = Some(path("D:/agents/claude"));
    let (_, grant_record) = original.with_new_terminal(granted).unwrap();
    assert_eq!(grant_record.cwd(), &path("D:/agents/claude/project"));

    let mut sibling = new_terminal_spec(PROJECT_A, GROUP_A, TERMINAL_B);
    sibling.cwd = Some(path("D:/agents/other/project"));
    sibling.cwd_root_grant = Some(path("D:/agents/claude"));
    assert_eq!(
        original.with_new_terminal(sibling),
        Err(ProjectCommandError::TerminalCwdOutsideProject)
    );
    assert_eq!(original, empty_snapshot());
}

#[test]
fn recovery_normalizes_missing_terminal_views_and_orphan_records() {
    let missing = ProjectSnapshot::recover(
        registry_with_views(&[TERMINAL_A, TERMINAL_B]),
        vec![record(PROJECT_A, TERMINAL_B)],
    )
    .unwrap();
    assert_eq!(
        missing.registry().projects()[0].layout().view_keys(),
        vec![view(PROJECT_A, TERMINAL_B)]
    );
    assert_eq!(missing.terminals().count(), 1);

    let orphan = ProjectSnapshot::recover(
        registry_with_views(&[TERMINAL_A]),
        vec![record(PROJECT_A, TERMINAL_A), record(PROJECT_A, TERMINAL_B)],
    )
    .unwrap();
    assert_eq!(orphan, single_terminal_snapshot());
}

#[test]
fn document_restore_rejects_duplicate_and_orphan_records() {
    let id = document_id(DOCUMENT_A);
    let location = document_location("D:/work/a/file.txt");
    assert!(matches!(
        ProjectSnapshot::restore_with_documents(
            ProjectRegistry::new(),
            Vec::new(),
            vec![(id, location.clone()), (id, location.clone())],
        ),
        Err(ProjectSnapshotError::DuplicateDocument(duplicated)) if duplicated == id
    ));
    assert!(matches!(
        ProjectSnapshot::restore_with_documents(
            ProjectRegistry::new(),
            Vec::new(),
            vec![(id, location)],
        ),
        Err(ProjectSnapshotError::OrphanDocument(orphan)) if orphan == id
    ));
}
