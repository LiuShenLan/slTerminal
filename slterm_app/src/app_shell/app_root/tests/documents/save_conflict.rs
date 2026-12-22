use crate::platform::windows_integration::FakeWindowsIntegration;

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

fn configure_agent_root_for_save_as(
    root: &Entity<AppRoot>,
    cx: &mut TestAppContext,
    agent: &std::path::Path,
) {
    let root_id =
        slterm_settings::AgentRootId::from_bytes(*uuid::Uuid::now_v7().as_bytes()).unwrap();
    let agent = dunce::canonicalize(agent).unwrap();
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![
            slterm_settings::AgentRoot::custom(
                root_id,
                "自定义".into(),
                agent.to_string_lossy().into_owned(),
            )
            .unwrap(),
        ]);
    });
}


/// 另存为到 AgentRoot 覆盖目录写盘失败：必须写 error 审计且不含正文。
#[gpui::test]
fn save_as_into_agent_root_audits_failure_without_content(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let agent = temp.path().join("agent");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&agent).unwrap();
    let blocked = agent.join("blocked-dir");
    std::fs::create_dir(&blocked).unwrap();
    let source = project.join("source.txt");
    std::fs::write(&source, "source").unwrap();
    let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
    let (root, mut window) = root_with_project(cx, PROJECT_A, &project);
    configure_agent_root_for_save_as(&root, cx, &agent);
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(blocked.clone()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    let document = first_document(&root, cx);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);

    let audit = crate::audit::test_support::capture_events();
    root_update(&mut window, &root, |root, window, cx| {
        root.start_save_document_as(document, window, cx);
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        let task_id = super::super::task_service::TaskId::DocumentSave(document);
        if !root.read_with(cx, |root, _| root.tasks.is_registered(task_id)) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待 AgentRoot 另存为失败回执超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = audit.text();
    assert!(text.contains("agent_root_document_save"), "{text}");
    assert!(
        text.contains("result=\"error\"") || text.contains("result=error"),
        "{text}"
    );
    assert!(text.contains("blocked-dir"), "审计路径必须为实际目标: {text}");
    assert!(!text.contains("local source"), "审计不得携带正文: {text}");
    assert!(blocked.is_dir(), "目录目标不得被替换为文件");
}
