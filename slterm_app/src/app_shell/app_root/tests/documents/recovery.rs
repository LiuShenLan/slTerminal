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

/// 写入一份含未保存草稿的崩溃快照；磁盘内容保持 `disk`。
fn write_crash_snapshot(
    paths: &AppPaths,
    file: &std::path::Path,
    document: slterm_document::DocumentId,
    disk: &str,
    draft: &str,
) {
    use slterm_document::{
        DocumentMetadata, DocumentRegistry, EditOrigin, EditTransaction, MergePolicy, TextEdit,
        TextStateId,
    };

    let canonical = CanonicalPath::new(dunce::canonicalize(file).unwrap()).unwrap();
    let identity = crate::atomic_file::file_identity(&std::fs::File::open(file).unwrap()).unwrap();
    let location = slterm_path::ResolvedPath::new(canonical, Some(identity));
    let state = TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap();
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            document,
            location,
            ropey::Rope::from_str(disk),
            state,
            std::sync::Arc::from(disk.as_bytes()),
            DocumentMetadata::default(),
        )
        .unwrap();
    let end = registry.session(document).unwrap().text().unwrap().len();
    let revision = registry.session(document).unwrap().text_revision();
    registry
        .apply(
            EditTransaction {
                expected_text: None,
                document_id: document,
                expected_text_revision: revision,
                edits: vec![TextEdit::new(0..end, draft)],
                origin: EditOrigin::UserInput,
                merge_policy: MergePolicy::Disallowed,
            },
            TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap(),
            std::time::Instant::now(),
        )
        .unwrap();
    let snapshot =
        crate::persistence::document_snapshot::envelope::DocumentSnapshot::capture(
            registry.session(document).unwrap(),
            "run-test",
        )
        .unwrap();
    crate::persistence::document_snapshot::store::DocumentSnapshotStore::new(paths)
        .write(
            &snapshot,
            &std::collections::BTreeSet::from([document]),
        )
        .unwrap();
}

/// 崩溃快照中的 read_revoked 文档：从 Agent 树重开触发真实读盘重授权，
/// 保留快照正文、清除撤销、写入 session grant 且不产生重复页签。
#[gpui::test]
fn reopening_revoked_crash_snapshot_reauthorizes_without_duplicate_tab(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp_project_dir(&temp, "project");
    let agent = temp_project_dir(&temp, "agent");
    let agent_file = agent.join("notes.txt");
    std::fs::write(&agent_file, "disk
").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(&agent_file).unwrap()).unwrap(),
        None,
    );
persist_single_document_snapshot(&paths, &project_root, document, location);
    write_crash_snapshot(&paths, &agent_file, document, "disk
", "draft
");

    let (root, mut window, _) = open_persisted_root(cx, &paths);
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert!(session.is_read_revoked(), "恢复必须保持撤销状态等待重开");
        assert_eq!(session.text().unwrap().to_string(), "draft
");
    });

    let root_id =
        slterm_settings::AgentRootId::from_bytes(*uuid::Uuid::now_v7().as_bytes()).unwrap();
    root.update(cx, |root, _| {
        root.replace_custom_agent_roots_for_test(vec![
            slterm_settings::AgentRoot::custom(
                root_id,
                "自定义".into(),
                agent.to_string_lossy().into_owned(),
            )
            .unwrap(),
        ]);
    });
    let open_path = CanonicalPath::new(dunce::canonicalize(&agent_file).unwrap()).unwrap();
    root_update(&mut window, &root, |root, window, cx| {
        // 恢复后的项目尚未有真实焦点面板；直接走同一打开链并附加 Agent 根授权。
        let mut request = root
            .prepare_document_open(
                project_id(PROJECT_A),
                Some(group_id(GROUP_A)),
                open_path.clone(),
                false,
            )
            .unwrap();
        request.read_grants = root.agent_root_grants_for_path(&request.path);
        root.queue_document_open(request, None, window, cx);
    });

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        let revoked = root.read_with(cx, |root, _| {
            root.documents
                .session(document)
                .is_some_and(|session| session.is_read_revoked())
        });
        if !revoked {
            break;
        }
        assert!(Instant::now() < deadline, "等待重开重授权超时");
        std::thread::sleep(Duration::from_millis(25));
    }

    root.read_with(cx, |root, cx| {
        let session = root.documents.session(document).unwrap();
        assert!(!session.is_read_revoked(), "重开必须清除撤销状态");
        assert_eq!(
            session.text().unwrap().to_string(),
            "draft
",
            "重授权必须保留崩溃快照正文"
        );
        assert_eq!(session.disk_baseline().as_ref(), b"disk
");
        assert!(
            root.document_session_read_grants.contains_key(&document),
            "重授权的单文件 session grant 必须保活"
        );
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1, "重开必须复用既有页签而不是新建");
    });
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

