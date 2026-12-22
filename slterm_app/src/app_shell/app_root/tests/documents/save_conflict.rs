
use crate::app_shell::text_view::DocumentTextView;

fn editor_for(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    project: &str,
    document: slterm_document::DocumentId,
) -> Entity<DocumentTextView> {
    root.read_with(cx, |root, cx| {
        root.projects[&project_id(project)]
            .read(cx)
            .panels
            .values()
            .find(|panel| {
                matches!(
                    panel.view_key,
                    ViewKey::Editor { document_id, .. } if document_id == document
                )
            })
            .and_then(|panel| panel.editor().cloned())
            .unwrap()
    })
}

fn type_local_draft(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    project: &str,
    document: slterm_document::DocumentId,
) {
    let editor = editor_for(root, cx, project, document);
    replace_editor_range(&editor, window, Some(0..0), "local ");
}

fn conflict_fixture(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    CanonicalPath,
    Entity<AppRoot>,
    VisualTestContext,
    slterm_document::DocumentId,
) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp_project_dir(&temp, "project");
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = canonical(&file);
    let (root, mut window) = root_with_project(cx, PROJECT_A, &project);
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = first_document(&root, cx);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();
    (temp, file, root, window, document)
}

/// 显式保存遇到磁盘变化必须进入唯一冲突决定面；覆盖后正文落盘并清脏。
#[gpui::test]
fn explicit_save_conflict_opens_decision_and_overwrite_writes(cx: &mut TestAppContext) {
    let (_temp, file, root, mut window, document) = conflict_fixture(cx);

    root_update(&mut window, &root, |root, window, cx| {
        root.save_document_explicit(document, window, cx);
    });
    draw_frame(&mut window);

    assert!(
        root.read_with(cx, |root, _| root.save_conflict.is_some()),
        "磁盘冲突必须打开保存决定面"
    );
    assert!(window.debug_bounds("save-conflict-dialog").is_some());

    root_update(&mut window, &root, |root, window, cx| {
        root.overwrite_conflicted_document(window, cx);
    });
    window.run_until_parked();

    assert_eq!(std::fs::read_to_string(file.as_path()).unwrap(), "local old");
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert!(!session.is_dirty(), "覆盖保存必须清脏");
        assert!(session.external_conflict().is_none());
        assert!(root.save_conflict.is_none());
    });
}


/// 取消只收合决定面，磁盘与本地草稿都不变。
#[gpui::test]
fn save_conflict_cancel_keeps_draft_and_disk(cx: &mut TestAppContext) {
    let (_temp, file, root, mut window, document) = conflict_fixture(cx);
    root_update(&mut window, &root, |root, window, cx| {
        root.save_document_explicit(document, window, cx);
    });
    window.run_until_parked();
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    root_update(&mut window, &root, |root, window, cx| {
        root.cancel_save_conflict(window, cx).unwrap();
    });
    window.run_until_parked();

    assert!(root.read_with(cx, |root, _| root.save_conflict.is_none()));
    assert_eq!(std::fs::read_to_string(file.as_path()).unwrap(), "outside");
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert!(session.is_dirty());
        assert_eq!(session.text().unwrap().to_string(), "local old");
    });
}






/// 决定面默认焦点在安全项（取消）：Enter 必须关闭且不写盘。
#[gpui::test]
fn save_conflict_default_focus_cancel_activates_with_enter(cx: &mut TestAppContext) {
    let (_temp, file, root, mut window, document) = conflict_fixture(cx);
    root_update(&mut window, &root, |root, window, cx| {
        root.save_document_explicit(document, window, cx);
    });
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    window.simulate_keystrokes("enter");
    window.run_until_parked();

    assert!(
        root.read_with(cx, |root, _| root.save_conflict.is_none()),
        "默认焦点在取消，Enter 必须关闭决定面"
    );
    assert_eq!(
        std::fs::read_to_string(file.as_path()).unwrap(),
        "outside",
        "取消不得写盘"
    );
}



