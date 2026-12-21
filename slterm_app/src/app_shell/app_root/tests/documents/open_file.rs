/// 同一真实文件的不同词法路径（硬链接）必须复用同一 Document 与面板。
#[gpui::test]
fn path_file_identity_deduplicates_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let file = project_root.join("file.txt");
    let alias = project_root.join("alias.txt");
    std::fs::write(&file, "shared\n").unwrap();
    std::fs::hard_link(&file, &alias).unwrap();
    let (root, mut window, _state) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );

    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap(),
    );
    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(dunce::canonicalize(&alias).unwrap()).unwrap(),
    );

    root.read_with(cx, |root, cx| {
        assert_eq!(root.documents.len(), 1, "文件身份必须唯一");
        assert_eq!(
            root.panel_count(project_id(PROJECT_A), cx),
            1,
            "同一真实文件的别名不得创建第二个面板"
        );
    });
}

/// 停用安装器接管后，已打开的共享 CLI 配置必须热恢复可编辑。
#[gpui::test]
fn disabling_managed_integration_hot_clears_document_read_only(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let file = project_root.join("settings.json");
    std::fs::write(&file, "{}").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _state) = open_root(cx);
    // 构造期会按设置重建受保护集合；注入必须在其后、打开之前。
    crate::ai_hook::set_managed_cli_configs_for_test(&[file.as_path().to_path_buf()]);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| {
        root.snapshot
            .documents()
            .find(|(_, location)| location.canonical_path() == &file)
            .map(|(id, _)| id)
            .expect("必须打开共享配置")
    });
    assert!(
        root.read_with(cx, |root, _| {
            root.documents.session(document).unwrap().is_read_only()
        }),
        "安装器接管期间必须只读"
    );

    // 设置快照重载会按当前设置重算受保护集合；未接管的路径随之放开。
    root.update(cx, |root, cx| root.reload_settings_snapshot(cx));
    assert!(
        !root.read_with(cx, |root, _| {
            root.documents.session(document).unwrap().is_read_only()
        }),
        "停用接管后已打开文档必须恢复可编辑"
    );
    crate::ai_hook::set_managed_cli_configs_for_test(&[]);
}

/// 后台读取期间显示页签/面板加载占位，读取完成后原位替换为真实正文。
#[gpui::test]
fn document_open_shows_loading_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("placeholder-project");
    std::fs::create_dir_all(&project_root).unwrap();
    let file = project_root.join("note.txt");
    std::fs::write(&file, "hello\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    activate_project(&root, &mut window, PROJECT_A);

    let gate = DocumentReadGate::install(&root, cx, file.as_path());
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let request = root
                .prepare_document_open(
                    project_id(PROJECT_A),
                    Some(group_id(GROUP_A)),
                    file.clone(),
                    false,
                )
                .unwrap();
            root.queue_document_open(request, None, window, cx);
        });
    });
    window.run_until_parked();
    gate.wait_entered(&root, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("document-recovery-loading").is_some(),
        "读取期间必须显示加载占位"
    );

    gate.release(&root, &mut window);
    for _ in 0..8 {
        window.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        window.debug_bounds("document-recovery-loading").is_none(),
        "读取完成后占位必须被真实视图替换"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        1,
        "读取完成后文档必须注册"
    );
    root.read_with(cx, |root, cx| {
        assert!(
            root.projects[&project_id(PROJECT_A)]
                .read(cx)
                .panels
                .values()
                .any(|panel| panel.editor().is_some()),
            "占位必须替换为编辑器"
        );
    });
}

/// 读取失败必须移除加载占位，不留下永远「打开中」的页签。
#[gpui::test]
fn document_open_failure_removes_loading_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("placeholder-failure");
    std::fs::create_dir_all(&project_root).unwrap();
    let file = project_root.join("gone.txt");
    std::fs::write(&file, "hello\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    activate_project(&root, &mut window, PROJECT_A);

    let gate = DocumentReadGate::install(&root, cx, file.as_path());
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let request = root
                .prepare_document_open(
                    project_id(PROJECT_A),
                    Some(group_id(GROUP_A)),
                    file.clone(),
                    false,
                )
                .unwrap();
            root.queue_document_open(request, None, window, cx);
        });
    });
    window.run_until_parked();
    gate.wait_entered(&root, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("document-recovery-loading").is_some(),
        "读取期间必须显示加载占位"
    );

    std::fs::remove_file(file.as_path()).unwrap();
    gate.release(&root, &mut window);
    for _ in 0..8 {
        window.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        window.debug_bounds("document-recovery-loading").is_none(),
        "读取失败后占位必须移除"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        0,
        "失败不得留下文档会话"
    );
    assert!(
        root.read_with(cx, |root, cx| {
            root.projects[&project_id(PROJECT_A)]
                .read(cx)
                .panels
                .values()
                .all(|panel| panel.editor().is_none())
        }),
        "失败不得留下占位面板"
    );
}
