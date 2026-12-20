// 根外 Document 授权占位的真实重授权入口。

/// 根外授权占位必须提供真实重新授权入口：显式点击后读盘、保留 DocumentId 并替换占位。
#[gpui::test]
fn outside_document_reauthorization_replaces_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "disk\n").unwrap();
    let outside = dunce::canonicalize(&outside).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(outside.clone()).unwrap(), None);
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

    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));
    let button = window
        .debug_bounds("document-recovery-reauthorize")
        .expect("授权占位必须提供可点击的重新授权按钮");
    window.simulate_click(button.center(), Modifiers::default());
    window.run_until_parked();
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
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let outside = temp.path().join("outside.txt");
    std::fs::write(&outside, "disk\n").unwrap();
    let outside = dunce::canonicalize(&outside).unwrap();
    std::fs::remove_file(&outside).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(outside.clone()).unwrap(), None);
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

    let button = window
        .debug_bounds("document-recovery-reauthorize")
        .expect("授权占位必须提供可点击的重新授权按钮");
    window.simulate_click(button.center(), Modifiers::default());
    window.run_until_parked();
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
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir(&agent).unwrap();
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
    write_crash_snapshot(&paths, &agent_file, document, "disk
", "draft
");

    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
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
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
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
    });

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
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

/// 文件缺失的只读占位在文件重新出现后重开：复用原 DocumentId 与 Panel。
#[gpui::test]
fn reopening_unavailable_placeholder_reuses_document_and_panel(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir(&agent).unwrap();
    let agent_file = agent.join("notes.txt");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(agent_file.clone()).unwrap(),
        None,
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

    // 启动期 Agent 根已授权该目录；文件缺失因此形成只读占位而不是授权占位。
    let root_id =
        slterm_settings::AgentRootId::from_bytes(*uuid::Uuid::now_v7().as_bytes()).unwrap();
    let registry = recovery_agent_registry(None, Some((&agent, root_id)));
    let persistence =
        AppRootPersistence::load_with_agent_roots(&paths, None, None, Some(registry));
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("document-recovery-unavailable")
            .is_some(),
        "文件缺失时必须显示只读占位"
    );
    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));

    std::fs::write(&agent_file, "restored\n").unwrap();
    // 测试夹具在构造后清空运行期注册表；重新注入同一根以提供打开授权。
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
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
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
    });

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| root.documents.session(document).is_some()) {
            break;
        }
        assert!(Instant::now() < deadline, "等待占位重开超时");
        std::thread::sleep(Duration::from_millis(25));
    }

    root.read_with(cx, |root, cx| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.text().unwrap().to_string(), "restored\n");
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 1, "重开必须复用占位 Panel");
        assert!(
            project.panels.values().any(|panel| panel.editor().is_some()),
            "占位必须替换为真实编辑器"
        );
        assert_eq!(
            root.snapshot
                .documents()
                .filter(|(_, location)| location.canonical_path() == &open_path)
                .count(),
            1,
            "同一规范位置不得出现两个 Document 记录"
        );
    });
    assert!(
        window
            .debug_bounds("document-recovery-unavailable")
            .is_none()
    );
}

fn recovery_agent_registry(
    builtin: Option<(&std::path::Path, slterm_settings::AgentRootId)>,
    custom: Option<(&std::path::Path, slterm_settings::AgentRootId)>,
) -> crate::agent_root_service::AgentRootRegistry {
    let mut registry = crate::agent_root_service::AgentRootRegistry::new(std::sync::Arc::new(
        crate::platform::project_paths::SystemProjectPathResolver,
    ));
    if let Some((path, id)) = builtin {
        registry
            .add_builtin(id, "内置".into(), &CanonicalPath::new(path).unwrap())
            .unwrap();
    }
    if let Some((path, id)) = custom {
        let root = slterm_settings::AgentRoot::custom(
            id,
            "自定义".into(),
            path.to_string_lossy().into_owned(),
        )
        .unwrap();
        registry
            .register(root, &CanonicalPath::new(path).unwrap())
            .unwrap();
    }
    registry
}

fn recovery_layout_with_agent_file(
    temp: &std::path::Path,
    agent_file: &std::path::Path,
    document: slterm_document::DocumentId,
) -> (AppPaths, ProjectSnapshot) {
    let project_root = temp.join("project");
    std::fs::create_dir(&project_root).unwrap();
    std::fs::write(agent_file, "agent\n").unwrap();
    let paths = AppPaths::new(temp.join("config"), temp.join("local")).unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(agent_file).unwrap()).unwrap(),
        None,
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
    (paths, layout)
}

/// 启动恢复在首帧扫描之前由内置根持久授权打开全局文件，不产生授权占位。
#[gpui::test]
fn startup_recovery_authorizes_builtin_agent_global_files(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir(&agent).unwrap();
    let agent_file = agent.join("settings.json");
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let (paths, _layout) = recovery_layout_with_agent_file(temp.path(), &agent_file, document);
    let seed = uuid::Uuid::now_v7();
    let root_id = slterm_settings::AgentRootId::from_bytes(*seed.as_bytes()).unwrap();
    let registry = recovery_agent_registry(Some((&agent, root_id)), None);
    let persistence =
        AppRootPersistence::load_with_agent_roots(&paths, None, None, Some(registry));
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.documents.session(document).unwrap().text().unwrap().to_string(),
            "agent\n",
            "内置根文件必须在恢复期读入真实正文"
        );
        assert!(
            root.projects[&project_id(PROJECT_A)]
                .read(cx)
                .panels
                .values()
                .any(|panel| panel.editor().is_some()),
            "恢复结果必须是编辑器而不是授权占位"
        );
    });
    assert!(
        window
            .debug_bounds("document-recovery-authorization")
            .is_none()
    );
}

/// 启动恢复同样覆盖自定义 Agent 根。
#[gpui::test]
fn startup_recovery_authorizes_custom_agent_global_files(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("custom-agent");
    std::fs::create_dir(&agent).unwrap();
    let agent_file = agent.join("config.toml");
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
    let (paths, _layout) = recovery_layout_with_agent_file(temp.path(), &agent_file, document);
    let seed = uuid::Uuid::now_v7();
    let root_id = slterm_settings::AgentRootId::from_bytes(*seed.as_bytes()).unwrap();
    let registry = recovery_agent_registry(None, Some((&agent, root_id)));
    let persistence =
        AppRootPersistence::load_with_agent_roots(&paths, None, None, Some(registry));
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert!(
            session.is_read_only(),
            "默认只读 Agent 根恢复的文档必须保持能力只读"
        );
    });
    assert!(
        window
            .debug_bounds("document-recovery-authorization")
            .is_none()
    );
}

/// 含不可用占位的应用关闭直接完成：不弹决定面、不提示 0 个文件。
#[gpui::test]
fn application_close_with_unavailable_placeholder_completes_without_decision(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let missing = project_root.join("missing.txt");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d").unwrap();
    let location = slterm_path::ResolvedPath::new(
        CanonicalPath::new(missing.clone()).unwrap(),
        None,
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
    assert!(
        window
            .debug_bounds("document-recovery-unavailable")
            .is_some(),
        "缺失文件必须显示不可用占位"
    );

    let closed =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    assert!(
        matches!(closed, CloseRequestResult::Completed),
        "占位文档不得阻塞应用关闭: {closed:?}"
    );
    root.read_with(cx, |root, _| {
        assert!(root.close_decision.is_none(), "占位不得触发决定面");
        assert!(root.close_completed);
        assert!(
            root.in_app_notices
                .iter()
                .all(|notice| !notice.text.contains('0')),
            "不得提示 0 个文件"
        );
    });
}

/// 恢复占位重开时焦点注册失败：必须保留原占位且不留下无会话真实面板。
#[gpui::test]
fn reopening_placeholder_focus_failure_keeps_placeholder_and_registry_clean(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let missing = project_root.join("missing.txt");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2e").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(missing.clone()).unwrap(), None);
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
    assert!(window.debug_bounds("document-recovery-unavailable").is_some());
    assert!(root.read_with(cx, |root, _| root.documents.session(document).is_none()));

    std::fs::write(&missing, "restored\n").unwrap();
    let open_path = CanonicalPath::new(dunce::canonicalize(&missing).unwrap()).unwrap();
    root.update(cx, |root, _| {
        root.focus_manager.fail_next_request_focus_for_test();
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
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
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if !root.read_with(cx, |root, _| {
            root.tasks
                .is_registered(super::super::task_service::TaskId::DocumentOpen)
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待占位重开失败回执超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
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

/// 共享 Document 在跨项目与多视图的占位：一次成功打开必须全部替换。
#[gpui::test]
fn shared_document_reopen_replaces_placeholders_in_all_projects(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("a");
    let project_b = temp.path().join("b");
    std::fs::create_dir(&project_a).unwrap();
    std::fs::create_dir(&project_b).unwrap();
    let missing = project_a.join("shared.txt");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let document =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2f").unwrap();
    let location =
        slterm_path::ResolvedPath::new(CanonicalPath::new(missing.clone()).unwrap(), None);
    let mut projects = slterm_workspace::ProjectRegistry::new();
    projects
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(dunce::canonicalize(&project_a).unwrap()).unwrap(),
        )
        .unwrap();
    projects
        .add_project(
            project_id(PROJECT_B),
            CanonicalPath::new(dunce::canonicalize(&project_b).unwrap()).unwrap(),
        )
        .unwrap();
    let mut layout = ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0;
    layout = layout
        .with_opened_view(
            project_id(PROJECT_B),
            group_id(GROUP_B),
            ViewKey::Editor {
                project_id: project_id(PROJECT_B),
                document_id: document,
            },
        )
        .unwrap();
    layout = layout
        .with_opened_view(
            project_id(PROJECT_A),
            group_id(GROUP_A),
            ViewKey::Markdown {
                project_id: project_id(PROJECT_A),
                document_id: document,
            },
        )
        .unwrap();
    layout
        .edit_registry(|registry| registry.activate_project(project_id(PROJECT_A)))
        .unwrap();
    WorkspaceDatabase::open(&paths)
        .unwrap()
        .save_project_snapshot(&layout)
        .unwrap();

    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);
    activate_project(&root, &mut window, PROJECT_B);
    activate_project(&root, &mut window, PROJECT_A);
    root.read_with(cx, |root, cx| {
        let project_b = root.projects[&project_id(PROJECT_B)].read(cx);
        assert!(
            project_b
                .panels
                .values()
                .all(|panel| matches!(panel.content, super::super::panel_host::PanelContent::Recovery(_))),
            "B 项目恢复后应为占位"
        );
    });

    std::fs::write(&missing, "shared\n").unwrap();
    let open_path = CanonicalPath::new(dunce::canonicalize(&missing).unwrap()).unwrap();
    open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        open_path.clone(),
    );
    window.run_until_parked();

    root.read_with(cx, |root, cx| {
        assert!(root.documents.session(document).is_some());
        for project in [PROJECT_A, PROJECT_B] {
            let panels = &root.projects[&project_id(project)].read(cx).panels;
            assert!(
                panels.values().all(|panel| !matches!(
                    panel.content,
                    super::super::panel_host::PanelContent::Recovery(_)
                )),
                "项目 {project} 的全部共享占位必须替换"
            );
        }
        let panels = &root.projects[&project_id(PROJECT_A)].read(cx).panels;
        assert!(
            panels.values().any(|panel| matches!(
                panel.content,
                super::super::panel_host::PanelContent::Markdown(_)
            )),
            "同项目 Markdown 占位也必须替换"
        );
    });
}
