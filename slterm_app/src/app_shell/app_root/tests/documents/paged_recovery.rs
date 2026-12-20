#[gpui::test]
fn reopening_changed_paged_recovery_placeholder_reloads_session_source(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let file = project_root.join("large.txt");
    let mut initial = b"old-start\n".to_vec();
    initial.resize(slterm_document::EDITABLE_LIMIT_BYTES as usize + 1, b'x');
    std::fs::write(&file, &initial).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2e").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap(),
        Some(crate::atomic_file::file_identity(&std::fs::File::open(&file).unwrap()).unwrap()),
    );
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(dunce::canonicalize(&project_root).unwrap()).unwrap(),
        )
        .unwrap();
    let layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0;
    WorkspaceDatabase::open(&paths)
        .unwrap()
        .save_project_snapshot(&layout)
        .unwrap();
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    let (old_fingerprint, old_generation) = root.read_with(cx, |root, _| {
        let source = root.documents.session(document).unwrap().paged().unwrap();
        (*source.fingerprint(), source.source_generation())
    });
    assert!(window.debug_bounds("document-recovery-paged").is_some());

    let mut changed = b"new-start\n".to_vec();
    changed.resize(initial.len(), b'y');
    std::fs::write(&file, &changed).unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, canonical);
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(window.debug_bounds("document-recovery-paged").is_none());
    root.read_with(cx, |root, cx| {
        let session = root.documents.session(document).unwrap();
        let source = session.paged().expect("重开必须保持分页正文");
        assert_ne!(*source.fingerprint(), old_fingerprint);
        assert!(source.source_generation() > old_generation);
        let reader = root.paged_documents[&document].clone();
        assert!(crate::app_shell::paged_document::paged_source_matches(
            source,
            &reader.source()
        ));
        assert!(reader.read_page(0).unwrap().starts_with("new-start\n"));
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1);
        assert!(project.panels.values().any(|panel| panel.paged().is_some()));
    });
    let painted = paged_painted_lines(&root, cx, PROJECT_A, document);
    assert_eq!(painted.first(), Some(&(0, Some("new-start".to_owned()))));
}

#[gpui::test]
fn reopening_shrunk_paged_recovery_placeholder_restores_editor(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let file = project_root.join("large.txt");
    std::fs::write(
        &file,
        vec![b'x'; slterm_document::EDITABLE_LIMIT_BYTES as usize + 1],
    )
    .unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2f").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap(),
        Some(crate::atomic_file::file_identity(&std::fs::File::open(&file).unwrap()).unwrap()),
    );
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(dunce::canonicalize(&project_root).unwrap()).unwrap(),
        )
        .unwrap();
    let layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0;
    WorkspaceDatabase::open(&paths)
        .unwrap()
        .save_project_snapshot(&layout)
        .unwrap();
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| {
        root.documents.session(document).unwrap().paged().is_some()
    }));
    assert!(window.debug_bounds("document-recovery-paged").is_some());

    std::fs::write(&file, "small\n").unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, canonical);
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(window.debug_bounds("document-recovery-paged").is_none());
    root.read_with(cx, |root, cx| {
        let session = root.documents.session(document).unwrap();
        assert!(session.paged().is_none());
        assert_eq!(session.text().unwrap().to_string(), "small\n");
        assert!(!root.paged_documents.contains_key(&document));
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1);
        let editor = project
            .panels
            .values()
            .find_map(|panel| panel.editor())
            .expect("缩小的文件必须恢复为可编辑视图");
        assert_eq!(editor.read(cx).input_text_for_test(), "small\n");
    });
}

