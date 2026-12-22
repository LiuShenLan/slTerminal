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

fn editor_text(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    project: &str,
    document: slterm_document::DocumentId,
) -> String {
    root.read_with(cx, |root, cx| {
        root.projects[&project_id(project)]
            .read(cx)
            .panels
            .values()
            .find(|panel| {
                panel.view_key
                    == ViewKey::Editor {
                        project_id: project_id(project),
                        document_id: document,
                    }
            })
            .and_then(|panel| panel.editor())
            .unwrap()
            .read(cx)
            .input_text_for_test()
    })
}

#[gpui::test]
fn outside_document_restart_requires_authorization(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(temp.path().join("outside.txt")).unwrap(),
        None,
    );
    persist_single_document_snapshot(&paths, &project_root, document, location);

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    let (panel_count, is_recovery) = root.read_with(cx, |root, cx| {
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
        window
            .debug_bounds("document-recovery-authorization")
            .is_some()
    );
    assert!(window.update(|window, cx| window.focused(cx)).is_none());
}

/// 文件在关闭期间缺失且没有干净快照：恢复必须保留可关闭占位，不静默丢面板。
#[gpui::test]
fn missing_clean_document_restores_unavailable_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let file = project_root.join("gone.txt");
    std::fs::write(
        &file, "disk
",
    )
    .unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location = resolved_file(&file);
    persist_single_document_snapshot(&paths, &project_root, document, location);
    std::fs::remove_file(&file).unwrap();

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    assert_eq!(
        panel_count(&root, cx, PROJECT_A),
        1,
        "缺失的干净 Document 仍必须保留面板"
    );
    assert!(
        window
            .debug_bounds("document-recovery-unavailable")
            .is_some(),
        "必须显示明确的不可用占位"
    );
}

#[gpui::test]
fn replaced_clean_document_has_placeholder_beside_new_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let file = project_root.join("file.txt");
    std::fs::write(&file, "old clean").unwrap();
    let old_location = resolved_file(&file);
    crate::atomic_file::write(&file, b"new clean").unwrap();
    let new_location = resolved_file(&file);
    let old =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let new =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(dunce::canonicalize(&project_root).unwrap()).unwrap(),
        )
        .unwrap();
    let layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), old, old_location)
        .unwrap()
        .0
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), new, new_location)
        .unwrap()
        .0;
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    WorkspaceDatabase::open(&paths)
        .unwrap()
        .save_project_snapshot(&layout)
        .unwrap();

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    assert!(root.read_with(cx, |root, _| root.documents.session(old).is_none()));
    assert_eq!(editor_text(&root, cx, PROJECT_A, new), "new clean");
    assert_eq!(panel_count(&root, cx, PROJECT_A), 2);
    window.update(|_window, cx| {
        root.update(cx, |root, cx| {
            let candidate = root
                .snapshot()
                .with_active_view(&ViewKey::Editor {
                    project_id: project_id(PROJECT_A),
                    document_id: old,
                })
                .unwrap();
            root.commit_project_snapshot(candidate, cx);
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("document-recovery-replaced").is_some());

    window.update(|_window, cx| {
        root.update(cx, |root, cx| {
            root.close_all_views_from_request(group_id(GROUP_A), BTreeMap::new(), _window, cx)
                .unwrap();
        });
    });
    window.run_until_parked();
    assert_eq!(panel_count(&root, cx, PROJECT_A), 0);
    assert!(root.read_with(cx, |root, _| root.snapshot().documents().next().is_none()));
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
