use std::sync::Arc;

use crate::app_shell::text_view::DocumentTextView;
use crate::platform::windows_integration::FakeWindowsIntegration;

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
    window.update(|window, cx| {
        editor.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                view,
                Some(0..0),
                "local ",
                window,
                cx,
            );
        });
    });
}

/// 显式保存遇到磁盘变化必须进入唯一冲突决定面；覆盖后正文落盘并清脏。
#[gpui::test]
fn explicit_save_conflict_opens_decision_and_overwrite_writes(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(
        root.read_with(cx, |root, _| root.save_conflict.is_some()),
        "磁盘冲突必须打开保存决定面"
    );
    assert!(window.debug_bounds("save-conflict-dialog").is_some());

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.overwrite_conflicted_document(window, cx);
        });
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

/// 冲突决定面可创建只读快照；源缓冲继续变化不得改写已捕获内容。
#[gpui::test]
fn save_conflict_snapshot_diff_is_immutable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(window.debug_bounds("save-conflict-view-diff").is_some());

    let view_diff = window
        .debug_bounds("save-conflict-view-diff")
        .unwrap();
    window.simulate_click(view_diff.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        draw_frame(&mut window);
        if root.read_with(cx, |root, cx| {
            root.conflict_snapshot_texts_for_test(cx).is_some()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let captured = root
        .read_with(cx, |root, cx| root.conflict_snapshot_texts_for_test(cx))
        .expect("冲突快照必须在后台读取后建立");
    assert_eq!(captured.0, "outside", "磁盘侧必须是真实磁盘版本");
    assert_eq!(captured.1, "local old", "缓冲侧必须是打开时本地正文");
    assert!(
        root.read_with(cx, |root, _| root
            .conflict_snapshot_change_count_for_test())
            .is_some_and(|changes| changes > 0),
        "快照必须由 DiffInput::conflict 计算真实差异"
    );
    assert!(
        window.debug_bounds("conflict-snapshot").is_some(),
        "快照必须真实渲染"
    );
    assert!(
        window.debug_bounds("conflict-snapshot-immutable").is_some(),
        "必须声明快照不自动刷新"
    );

    // 源缓冲继续编辑：快照的捕获副本必须保持不变。
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, cx| root.conflict_snapshot_texts_for_test(cx)),
        Some(captured),
        "源正文变化不得改写只读快照"
    );
    let close = window
        .debug_bounds("conflict-snapshot-close")
        .expect("快照必须可关闭");
    window.simulate_click(close.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("conflict-snapshot").is_none(),
        "关闭快照后不得残留"
    );
}

/// 取消只收合决定面，磁盘与本地草稿都不变。
#[gpui::test]
fn save_conflict_cancel_keeps_draft_and_disk(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.cancel_save_conflict(window, cx).unwrap();
        });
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

/// 「重载磁盘」丢弃本地草稿并广播真实磁盘正文。
#[gpui::test]
fn save_conflict_reload_discards_local_draft(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.reload_conflicted_document(window, cx);
        });
    });
    window.run_until_parked();

    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.text().unwrap().to_string(), "outside");
        assert!(!session.is_dirty());
        assert!(session.external_conflict().is_none());
        assert!(root.save_conflict.is_none());
    });
    assert_eq!(editor_text(&root, cx, PROJECT_A, document), "outside");
}

/// 另存为把正文写到用户选定目标，并在同一 Document 上重绑位置。
#[gpui::test]
fn save_as_writes_selected_target_and_rebinds(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let source = project.join("source.txt");
    let target = project.join("copy.txt");
    std::fs::write(&source, "source").unwrap();
    let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    draw_frame(&mut window);
    let editor = editor_for(&root, cx, PROJECT_A, document);
    let selector: &'static str = Box::leak(
        format!("document-save-as-{}", editor.entity_id()).into_boxed_str(),
    );
    assert!(
        window.debug_bounds(selector).is_some(),
        "Editor 底栏必须提供另存为按钮"
    );

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_save_document_as(document, window, cx);
        });
    });
    window.run_until_parked();

    assert_eq!(std::fs::read_to_string(&target).unwrap(), "local source");
    assert_eq!(std::fs::read_to_string(source.as_path()).unwrap(), "source");
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.location().canonical_path().as_path(), target);
        assert!(!session.is_dirty());
    });
}

/// 另存为到项目根外：快照同步重绑、运行期单文件写授权可继续保存，关闭后回收。
#[gpui::test]
fn save_as_outside_root_rebinds_snapshot_and_keeps_exact_runtime_grant(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let source = project.join("source.txt");
    let target = temp.path().join("copy-outside.txt");
    std::fs::write(&source, "source").unwrap();
    let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
    let canonical_target = CanonicalPath::new(dunce::canonicalize(temp.path()).unwrap())
        .unwrap()
        .as_path()
        .join("copy-outside.txt");
    let canonical_target = CanonicalPath::new(canonical_target).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_save_document_as(document, window, cx);
        });
    });
    window.run_until_parked();

    assert_eq!(std::fs::read_to_string(&target).unwrap(), "local source");
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.snapshot().document(document).unwrap().canonical_path(),
            &canonical_target,
            "另存为成功必须同步重绑项目快照位置"
        );
        let grant = root
            .document_runtime_write_grants
            .get(&document)
            .expect("另存为目标必须保留精确单文件运行期写授权");
        assert_eq!(grant.path(), &canonical_target);
        assert_eq!(grant.persistence(), slterm_path::GrantPersistence::Session);
        assert_eq!(grant.capabilities(), slterm_path::Capabilities::WRITE);
    });

    // 再次编辑并保存：项目根外目标仍可写。
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.save_document(document, cx));
    });
    window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "local local source"
    );
    assert_eq!(std::fs::read_to_string(source.as_path()).unwrap(), "source");

    // 旧路径仍存在：再次打开必须产生独立 DocumentId，快照路径保持唯一。
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    root.read_with(cx, |root, _| {
        assert_eq!(root.documents.len(), 2);
        let paths = root
            .snapshot()
            .documents()
            .map(|(_, location)| location.canonical_path().clone())
            .collect::<Vec<_>>();
        assert_eq!(paths.len(), 2);
        assert_ne!(paths[0], paths[1], "快照内不同 DocumentId 不得共享路径");
        assert_eq!(
            root.snapshot().document(document).unwrap().canonical_path(),
            &canonical_target
        );
    });

    // 失去全部布局引用后运行期写授权随 Registry 回收。
    root.update(cx, |root, cx| {
        root.commit_project_snapshot(ProjectSnapshot::default(), cx);
    });
    root.read_with(cx, |root, _| {
        assert!(root.document_runtime_write_grants.is_empty());
        assert!(root.documents.session(document).is_none());
    });
}

/// 目标已关联其他打开 Document 时另存为必须在写前拒绝。
#[gpui::test]
fn save_as_rejects_target_owned_by_open_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let source = project.join("source.txt");
    let target = project.join("opened.txt");
    std::fs::write(&source, "source").unwrap();
    std::fs::write(&target, "target").unwrap();
    let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
    let target = CanonicalPath::new(dunce::canonicalize(&target).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.as_path().to_path_buf()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, target.clone());
    let document = root.read_with(cx, |root, _| {
        root.snapshot()
            .documents()
            .find(|(_, location)| location.canonical_path() == &source)
            .map(|(id, _)| id)
            .unwrap()
    });
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_save_document_as(document, window, cx);
        });
    });
    window.run_until_parked();

    assert_eq!(std::fs::read_to_string(target.as_path()).unwrap(), "target");
    assert_eq!(std::fs::read_to_string(source.as_path()).unwrap(), "source");
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.location().canonical_path(), &source);
        assert!(session.is_dirty(), "拒绝后必须保留本地草稿与脏态");
    });
}

/// 冲突快照两侧使用固定语法与按侧行标记，50/50 静态中缝不变。
#[gpui::test]
fn save_conflict_snapshot_has_syntax_and_side_marks(cx: &mut TestAppContext) {
    use crate::app_shell::text_view::{DiffLineKind, GitMarkKind};

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("conflict.rs");
    std::fs::write(&file, "fn main() {\n    let value = 1;\n}\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    let editor = editor_for(&root, cx, PROJECT_A, document);
    window.update(|window, cx| {
        editor.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, Some(28..29), "2", window, cx);
        });
    });
    std::fs::write(file.as_path(), "fn main() {\n    let value = 3;\n}\n").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    draw_frame(&mut window);
    let view_diff = window
        .debug_bounds("save-conflict-view-diff")
        .expect("冲突面必须提供查看差异");
    window.simulate_click(view_diff.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        draw_frame(&mut window);
        if root.read_with(cx, |root, _| {
            root.conflict_snapshot_views_for_test().is_some()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (left, right) = root
        .read_with(cx, |root, _| root.conflict_snapshot_views_for_test())
        .expect("冲突快照必须建立两侧固定视图");
    let mut left_painted = false;
    let mut right_painted = false;
    for _ in 0..60 {
        window
            .executor()
            .advance_clock(std::time::Duration::from_millis(30));
        window.run_until_parked();
        draw_frame(&mut window);
        left_painted = left.read_with(cx, |view, _| view.painted_syntax_multicolor_for_test());
        right_painted = right.read_with(cx, |view, _| view.painted_syntax_multicolor_for_test());
        if left_painted && right_painted {
            break;
        }
    }
    assert!(
        left_painted && right_painted,
        "冲突快照两侧必须按语言着色: left={left_painted}, right={right_painted}"
    );
    for (name, view) in [("磁盘侧", &left), ("缓冲侧", &right)] {
        let decorations = view.read_with(cx, |view, _| view.diff_decorations_for_test());
        assert!(
            decorations.iter().any(|(_, kind, inline)| {
                *kind == DiffLineKind::Modified && !inline.is_empty()
            }),
            "{name}必须带修改行标记与词级区间: {decorations:?}"
        );
    }
    let marks = left.read_with(cx, |view, _| view.git_marks_for_test());
    assert!(
        marks.contains(&(1, GitMarkKind::Modified)),
        "磁盘侧必须注入 HEAD 修改行标: {marks:?}"
    );
}

/// 决定面默认焦点在安全项（取消）：Enter 必须关闭且不写盘。
#[gpui::test]
fn save_conflict_default_focus_cancel_activates_with_enter(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);
    std::fs::write(file.as_path(), "outside").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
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

/// 另存为到 AgentRoot 覆盖目录成功：必须写 `agent_root_document_save` 审计且不含正文。
#[gpui::test]
fn save_as_into_agent_root_audits_success_without_content(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let agent = temp.path().join("agent");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&agent).unwrap();
    let source = project.join("source.txt");
    std::fs::write(&source, "source").unwrap();
    let source = CanonicalPath::new(dunce::canonicalize(&source).unwrap()).unwrap();
    let target = agent.join("out.txt");
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    configure_agent_root_for_save_as(&root, cx, &agent);
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);

    let audit = crate::audit::test_support::capture_events();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_save_document_as(document, window, cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        let written = std::fs::read_to_string(&target).is_ok_and(|text| text == "local source");
        let idle = !root.read_with(cx, |root, _| {
            root.tasks.is_registered(
                super::super::task_service::TaskId::DocumentSave(document),
            )
        });
        if written && idle {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待 AgentRoot 另存为超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = audit.text();
    assert!(text.contains("agent_root_document_save"), "{text}");
    assert!(text.contains("result=\"ok\"") || text.contains("result=ok"), "{text}");
    assert!(text.contains("out.txt"), "审计路径必须为实际目标: {text}");
    assert!(!text.contains("local source"), "审计不得携带正文: {text}");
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
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    configure_agent_root_for_save_as(&root, cx, &agent);
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(blocked.clone()));
    root.update(cx, |root, _| root.replace_windows_for_test(windows));
    open_document(&root, &mut window, PROJECT_A, GROUP_A, source.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    type_local_draft(&root, &mut window, cx, PROJECT_A, document);

    let audit = crate::audit::test_support::capture_events();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_save_document_as(document, window, cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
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
