// 根外 Document 授权占位的真实重授权入口。

/// 根外授权占位必须提供真实重新授权入口：显式点击后读盘、保留 DocumentId 并替换占位。
#[gpui::test]
fn outside_document_reauthorization_replaces_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "disk\n").unwrap();
    let outside = dunce::canonicalize(&outside).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(outside.clone()).unwrap(), None);
persist_single_document_snapshot(&paths, &project_root, document, location);

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    let button = window
        .debug_bounds("document-recovery-reauthorize")
        .expect("授权占位必须提供可点击的重新授权按钮");
    window.simulate_click(button.center(), Modifiers::default());
    draw_frame(&mut window);

    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.documents
                .session(document)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "disk\n",
            "重授权必须读入真实磁盘内容且保留 DocumentId"
        );
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1, "替换必须复用同一 Panel");
        assert!(
            project
                .panels
                .values()
                .any(|panel| panel.editor().is_some()),
            "授权成功后占位必须替换为真实编辑器"
        );
        assert!(
            root.document_session_read_grants.contains_key(&document),
            "重新授权的单文件 session grant 必须保活"
        );
        assert!(
            root.documents.session(document).unwrap().is_read_only(),
            "根外文档只有会话读授权，能力只读态必须同步"
        );
    });
    assert!(
        window
            .debug_bounds("document-recovery-authorization")
            .is_none()
    );
}

/// 重授权失败必须保留占位、显示脱敏失败态，并允许用户重试。
#[gpui::test]
fn failed_outside_document_reauthorization_keeps_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "disk\n").unwrap();
    let outside = dunce::canonicalize(&outside).unwrap();
    std::fs::remove_file(&outside).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(outside.clone()).unwrap(), None);
persist_single_document_snapshot(&paths, &project_root, document, location);

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);

    let button = window
        .debug_bounds("document-recovery-reauthorize")
        .expect("授权占位必须提供可点击的重新授权按钮");
    window.simulate_click(button.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    assert!(
        window
            .debug_bounds("document-recovery-authorization")
            .is_some(),
        "失败不得移除授权占位"
    );
    assert!(
        window
            .debug_bounds("document-recovery-reauthorization-failed")
            .is_some(),
        "失败必须显示明确状态"
    );
    assert!(
        window
            .debug_bounds("document-recovery-reauthorize")
            .is_some(),
        "失败后必须允许重试"
    );
}









/// 恢复占位重开时焦点注册失败：必须保留原占位且不留下无会话真实面板。
#[gpui::test]
fn reopening_placeholder_focus_failure_keeps_placeholder_and_registry_clean(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let missing = project_root.join("missing.txt");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2e").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(missing.clone()).unwrap(), None);
persist_single_document_snapshot(&paths, &project_root, document, location);
    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);
    assert!(window.debug_bounds("document-recovery-unavailable").is_some());
    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));

    std::fs::write(&missing, "restored\n").unwrap();
    let open_path = CanonicalPath::new(dunce::canonicalize(&missing).unwrap()).unwrap();
    root.update(cx, |root, _| {
        root.focus_manager.fail_next_request_focus_for_test();
    });
    root_update(&mut window, &root, |root, window, cx| {
        let request = root
            .prepare_document_open(
                project_id(PROJECT_A),
                Some(group_id(GROUP_A)),
                open_path.clone(),
                false,
            )
            .unwrap();
        root.queue_document_open(request, None, window, cx);
    });
    wait_ready("等待占位重开失败回执超时", || {
        draw_frame(&mut window);
            !root.read_with(cx, |root, _| {
            root.tasks
            .is_registered(super::super::task_service::TaskId::DocumentOpen)
            })
    });
    root.read_with(cx, |root, cx| {
        assert!(
            root.documents.session(document).is_none(),
            "安装失败必须回收新建聚合"
        );
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1, "失败只能保留原占位面板");
        let panel = project.panels.values().next().unwrap();
        let super::super::panel_host::PanelContent::Recovery(view) = &panel.content else {
            panic!("焦点失败后不得留下无 Registry 会话的真实面板");
        };
        assert_eq!(
            view.read(cx).kind(),
            super::super::document_recovery::DocumentRecoveryKind::Unavailable
        );
    });
}

