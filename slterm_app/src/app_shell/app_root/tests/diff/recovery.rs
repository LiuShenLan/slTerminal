#[gpui::test]
fn diff_restore_uses_authorization_placeholder(cx: &mut TestAppContext) {
    let (temp, repository, binding) = super::gitshow::repository();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(temp.path().join("outside.txt")).unwrap(),
        None,
    );
    persist_diff_layout(&paths, &repository, document, location, &binding);

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    assert_diff_recovery_placeholder(&root, &mut window, cx, "document-recovery-authorization");
}

/// 根外 Diff 授权占位：点击重授权后两个占位都必须换成真实视图。
#[gpui::test]
fn diff_authorization_placeholder_reauthorizes_into_real_views(cx: &mut TestAppContext) {
    let (temp, repository, binding) = super::gitshow::repository();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let file = temp.path().join("outside.txt");
    std::fs::write(&file, "disk\n").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap(),
        None,
    );
    let document = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    persist_diff_layout(&paths, &repository, document, location, &binding);

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    // 布局同时含 Editor 与 Diff 两个占位；两个按钮共用重授权入口。
    for _ in 0..2 {
        let Some(button) = window.debug_bounds("document-recovery-reauthorize") else {
            break;
        };
        window.simulate_click(button.center(), Modifiers::default());
        draw_frame(&mut window);
    }

    root.read_with(cx, |root, cx| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.text().unwrap().to_string(), "disk\n");
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        let states = project
            .panels
            .values()
            .map(|panel| {
                (
                    format!("{:?}", panel.view_key),
                    matches!(&panel.content, PanelContent::Recovery(_)),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(project.panels.len(), 2);
        assert!(
            project
                .panels
                .values()
                .all(|panel| !matches!(&panel.content, PanelContent::Recovery(_))),
            "两个占位都必须替换为真实视图: {states:?}"
        );
        assert!(
            project
                .panels
                .values()
                .any(|panel| matches!(&panel.content, PanelContent::Diff(_)))
        );
    });
    assert!(
        window
            .debug_bounds("document-recovery-authorization")
            .is_none()
    );
}




/// 持久布局含 Diff 但 ViewState 缺失或损坏：重授权不得 panic，也不得留下幽灵 Diff。
fn reauthorize_diff_without_valid_view_state(cx: &mut TestAppContext, corrupt: bool) {
    let (temp, repository, binding) = super::gitshow::repository();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let file = temp.path().join("outside.txt");
    std::fs::write(&file, "disk\n").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap(),
        None,
    );
    let document = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e3a").unwrap();
    if corrupt {
        persist_diff_layout(&paths, &repository, document, location, &binding);
        let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        let updated = connection
            .execute("UPDATE view_states SET state_json = '{'", [])
            .unwrap();
        assert_eq!(updated, 1, "必须构造损坏的 Diff ViewState 记录");
    } else {
        let mut projects = slterm_workspace::ProjectRegistry::new();
        projects
            .add_project(
                project_id(PROJECT_A),
                CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap(),
            )
            .unwrap();
        let key = ViewKey::Diff {
            project_id: project_id(PROJECT_A),
            document_id: document,
        };
        let layout = ProjectSnapshot::restore(projects, Vec::new())
            .unwrap()
            .with_opened_document(
                project_id(PROJECT_A),
                group_id(GROUP_A),
                document,
                location,
            )
            .unwrap()
            .0
            .with_opened_view(project_id(PROJECT_A), group_id(GROUP_A), key)
            .unwrap();
        WorkspaceDatabase::open(&paths)
            .unwrap()
            .save_project_snapshot(&layout)
            .unwrap();
    }

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    let button = window
        .debug_bounds("document-recovery-reauthorize")
        .expect("授权占位必须提供重授权入口");
    window.simulate_click(button.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| root.documents.session(document).is_some())
            && !root.read_with(cx, |root, _| {
                root.tasks.is_registered(
                    super::super::task_service::TaskId::DocumentReauthorize(document),
                )
            })
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待 Diff 重授权超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.documents.session(document).unwrap().text().unwrap().to_string(),
            "disk\n"
        );
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 2);
        assert_eq!(
            project
                .panels
                .values()
                .filter(|panel| matches!(panel.content, PanelContent::Recovery(_)))
                .count(),
            1,
            "缺少固定绑定的 Diff 占位必须保留，不得留下无 Panel 幽灵视图或真实 Diff"
        );
        assert_eq!(
            project
                .panels
                .values()
                .filter(|panel| panel.editor().is_some())
                .count(),
            1
        );
        assert!(
            project
                .panels
                .values()
                .all(|panel| !matches!(panel.content, PanelContent::Diff(_)))
        );
    });
    assert!(window.debug_bounds("document-recovery-authorization").is_some());
    assert!(window.debug_bounds("document-recovery-reauthorization-failed").is_some());
    assert!(window.debug_bounds("document-recovery-reauthorize").is_some());
}

#[gpui::test]
fn diff_reauthorization_with_missing_view_state_keeps_placeholder(cx: &mut TestAppContext) {
    reauthorize_diff_without_valid_view_state(cx, false);
}

#[gpui::test]
fn diff_reauthorization_with_corrupt_view_state_keeps_placeholder(cx: &mut TestAppContext) {
    reauthorize_diff_without_valid_view_state(cx, true);
}
