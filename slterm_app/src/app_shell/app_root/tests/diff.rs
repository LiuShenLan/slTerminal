use std::str::FromStr as _;

use gpui::{Entity, TestAppContext};
use slterm_document::{DocumentId, RepositoryBinding};

use super::super::panel_host::PanelContent;
use super::*;

fn diff_project_layout(
    repository: &std::path::Path,
    document: DocumentId,
    location: slterm_path::ResolvedPath,
) -> (ViewKey, ProjectSnapshot) {
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(dunce::canonicalize(repository).unwrap()).unwrap(),
        )
        .unwrap();
    let key = ViewKey::Diff {
        project_id: project_id(PROJECT_A),
        document_id: document,
    };
    let layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0
        .with_opened_view(project_id(PROJECT_A), group_id(GROUP_A), key.clone())
        .unwrap();
    (key, layout)
}

fn persist_diff_layout(
    paths: &AppPaths,
    repository: &std::path::Path,
    document: DocumentId,
    location: slterm_path::ResolvedPath,
    binding: &RepositoryBinding,
) {
    let (key, layout) = diff_project_layout(repository, document, location);
    let state = crate::app_shell::text_view::DiffViewState::new(slterm_document::DiffBinding::new(
        binding.clone(),
        "first.txt".parse().unwrap(),
    ));
    let registry = super::super::side_view::workspace_view_state_registry();
    let state =
        slterm_workspace::ViewState::new(&key, serde_json::to_value(state).unwrap(), &registry)
            .unwrap();
    let mut database = WorkspaceDatabase::open(paths).unwrap();
    database.save_project_snapshot(&layout).unwrap();
    database.save_view_state(&key, &state).unwrap();
}

fn assert_diff_recovery_placeholder(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    selector: &'static str,
) {
    let (panel_count, recovery_count) = root.read_with(cx, |root, cx| {
        let panels = &root.projects[&project_id(PROJECT_A)].read(cx).panels;
        (
            panels.len(),
            panels
                .values()
                .filter(|panel| matches!(&panel.content, PanelContent::Recovery(_)))
                .count(),
        )
    });
    assert_eq!((panel_count, recovery_count), (2, 2));
    assert!(window.debug_bounds(selector).is_some());
}

include!("diff/recovery.rs");
