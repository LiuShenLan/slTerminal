//! Document 在 AppRoot 的真实打开、跨项目身份与失败原子性。

use super::*;

include!("documents/open_file.rs");
include!("documents/recovery.rs");
include!("documents/save_conflict.rs");

pub(super) fn persist_single_document_snapshot(
    paths: &AppPaths,
    project_root: &std::path::Path,
    document: slterm_document::DocumentId,
    location: slterm_path::ResolvedPath,
) -> ProjectSnapshot {
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(project_id(PROJECT_A), canonical(project_root))
        .unwrap();
    let layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0;
    WorkspaceDatabase::open(paths)
        .unwrap()
        .save_project_snapshot(&layout)
        .unwrap();
    layout
}

pub(super) fn open_document(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    project: &str,
    group: &str,
    path: CanonicalPath,
) {
    root_update(window, root, |root, window, cx| {
        let request = root
            .prepare_document_open(project_id(project), Some(group_id(group)), path, false)
            .unwrap();
        root.queue_document_open(request, None, window, cx);
    });
    window.run_until_parked();
}

pub(super) const PERSISTED_DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
pub(super) const PERSISTED_REOPEN_DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2e";

pub(super) fn persisted_document_id(text: &str) -> slterm_document::DocumentId {
    slterm_document::DocumentId::from_str(text).unwrap()
}

pub(super) struct PersistedDocumentFixture {
    pub(super) _temp: tempfile::TempDir,
    pub(super) root: Entity<AppRoot>,
    pub(super) window: VisualTestContext,
    pub(super) document: slterm_document::DocumentId,
}

pub(super) fn open_persisted_document_fixture(
    cx: &mut TestAppContext,
    document: slterm_document::DocumentId,
    locate: impl FnOnce(&tempfile::TempDir, &std::path::Path) -> slterm_path::ResolvedPath,
) -> PersistedDocumentFixture {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let location = locate(&temp, &project_root);
    persist_single_document_snapshot(&paths, &project_root, document, location);
    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);
    PersistedDocumentFixture {
        _temp: temp,
        root,
        window,
        document,
    }
}

#[gpui::test]
fn outside_document_restart_requires_authorization(cx: &mut TestAppContext) {
    let mut fixture = open_persisted_document_fixture(
        cx,
        persisted_document_id(PERSISTED_DOCUMENT),
        |temp, _| {
            slterm_path::ResolvedPath::new(
                CanonicalPath::new(temp.path().join("outside.txt")).unwrap(),
                None,
            )
        },
    );
    let document = fixture.document;

    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.documents.session(document).is_none())
    );
    let (panel_count, is_recovery) = fixture.root.read_with(cx, |root, cx| {
        let panels = &root.projects[&project_id(PROJECT_A)].read(cx).panels;
        (
            panels.len(),
            panels.values().all(|panel| {
                matches!(
                    &panel.content,
                    super::super::panel_host::PanelContent::Recovery(_)
                )
            }),
        )
    });
    assert_eq!(panel_count, 1);
    assert!(is_recovery);
    assert!(
        fixture
            .window
            .debug_bounds("document-recovery-authorization")
            .is_some()
    );
    assert!(
        fixture
            .window
            .update(|window, cx| window.focused(cx))
            .is_none()
    );
}

/// 文件在关闭期间缺失且没有干净快照：恢复必须保留可关闭占位，不静默丢面板。
#[gpui::test]
fn missing_clean_document_restores_unavailable_placeholder(cx: &mut TestAppContext) {
    let mut fixture = open_persisted_document_fixture(
        cx,
        persisted_document_id(PERSISTED_DOCUMENT),
        |_, project_root| {
            let file = project_root.join("gone.txt");
            std::fs::write(&file, "disk\n").unwrap();
            let location = resolved_file(&file);
            std::fs::remove_file(&file).unwrap();
            location
        },
    );

    assert_eq!(
        panel_count(&fixture.root, cx, PROJECT_A),
        1,
        "缺失的干净 Document 仍必须保留面板"
    );
    assert!(
        fixture
            .window
            .debug_bounds("document-recovery-unavailable")
            .is_some()
    );
}

#[gpui::test]
fn source_save_failure_preserves_draft_and_allows_retry(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("save.txt");
    std::fs::write(&file, "old").unwrap();
    let file_path = CanonicalPath::new(&file).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file_path);
    let document = first_document(&root, cx);
    window.simulate_input("draft ");

    std::fs::write(&file, "external").unwrap();
    window.simulate_keystrokes("ctrl-s");
    window.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "external");
    assert!(root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        session.is_dirty() && !session.is_saving()
    }));
    assert!(
        root.read_with(cx, |root, _| root.save_conflict.is_some()),
        "显式保存遇到磁盘变化必须先取得用户决定"
    );
    root_update(&mut window, &root, |root, window, cx| {
        root.keep_local_conflicted_document(window, cx);
    });
    window.run_until_parked();

    std::fs::write(&file, "old").unwrap();
    window.simulate_keystrokes("ctrl-s");
    window.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "draft old");
    assert!(!root.read_with(cx, |root, _| {
        root.documents.session(document).unwrap().is_dirty()
    }));
}

struct DocumentReadGate {
    blocked: CanonicalPath,
}

impl DocumentReadGate {
    fn install(root: &Entity<AppRoot>, cx: &mut TestAppContext, blocked: &std::path::Path) -> Self {
        let blocked = CanonicalPath::new(dunce::canonicalize(blocked).unwrap()).unwrap();
        root.update(cx, |root, _| {
            root.test_document_read_hold = Some(blocked.clone());
        });
        Self { blocked }
    }

    fn wait_entered(&self, root: &Entity<AppRoot>, cx: &TestAppContext) {
        let held = root.read_with(cx, |root, _| {
            root.held_document_read
                .as_ref()
                .map(|(_, resolved)| resolved.location().canonical_path().clone())
        });
        assert_eq!(held, Some(self.blocked.clone()), "目标读取必须到达可控闸门");
    }

    fn release(self, root: &Entity<AppRoot>, window: &mut VisualTestContext) {
        root_update(window, root, |root, window, cx| {
            root.release_held_document_read(window, cx)
        });
    }
}
