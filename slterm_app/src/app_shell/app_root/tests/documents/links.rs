#[gpui::test]
fn markdown_local_link_opens_through_shared_document_pipeline(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, view, _source, _target) = open_watched_markdown(cx);
    let target = temp.path().join("outside.md");
    std::fs::write(&target, "# Target\n").unwrap();
    let document = slterm_document::MarkdownDocument::parse("[target](../outside.md)");
    let link = document.links()[0].clone();

    window.update(|_, cx| {
        view.update(cx, |_, cx| {
            cx.emit(crate::app_shell::markdown::MarkdownViewEvent::OpenLink(link));
        });
    });
    window.run_until_parked();

    let texts = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter_map(|panel| match &panel.content {
                super::super::panel_host::PanelContent::Markdown(markdown) => {
                    Some(markdown.view.read(cx).input_text_for_test(cx))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(texts.len(), 2, "本地链接必须复用统一面板打开链");
    assert!(
        texts.iter().any(|text| text == "# Target\n"),
        "本地链接必须安装真实读取的 Markdown 正文"
    );
}

#[gpui::test]
fn stale_markdown_anchor_receipt_does_not_move_new_revision(cx: &mut TestAppContext) {
    let (_temp, _root, mut window, _document, view, _source, _target) =
        open_watched_markdown(cx);
    replace_markdown_draft(&view, &mut window, &long_markdown_tail("old\n"));
    let revision_before = view.read_with(cx, |view, _| view.rendered_revision_for_test());
    view.update(cx, |view, _| view.set_reading_for_test(2, 12));
    let document = slterm_document::MarkdownDocument::parse("[top](#)");

    window.update(|_, cx| {
        view.update(cx, |_, cx| {
            cx.emit(crate::app_shell::markdown::MarkdownViewEvent::OpenLink(
                document.links()[0].clone(),
            ));
        });
    });
    edit_markdown_draft(&view, &mut window);
    window.executor().advance_clock(std::time::Duration::from_millis(
        crate::app_shell::markdown::MARKDOWN_PARSE_DEBOUNCE_MS + 1,
    ));
    window.run_until_parked();

    view.read_with(cx, |view, _| {
        assert_eq!(
            view.rendered_revision_for_test(),
            revision_before + 1,
            "新编辑必须完成一次解析"
        );
        assert_eq!(view.reading_top_for_test(), (2, 12));
    });
}

struct DocumentReadGate {
    blocked: CanonicalPath,
}

impl DocumentReadGate {
    fn install(
        root: &Entity<AppRoot>,
        cx: &mut TestAppContext,
        blocked: &std::path::Path,
    ) -> Self {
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
        window.update(|window, cx| {
            root.update(cx, |root, cx| root.release_held_document_read(window, cx));
        });
    }
}

/// 追加足量段落，让阅读位置在虚拟视口内可真实滚动到达。
fn long_markdown_tail(prefix: &str) -> String {
    let mut text = String::from(prefix);
    for index in 0..80 {
        text.push_str(&format!("\nparagraph {index}\n"));
    }
    text
}

/// 用长正文替换当前草稿，并等待解析合并窗口到点。
fn replace_markdown_draft(
    view: &Entity<crate::app_shell::markdown::MarkdownView>,
    window: &mut VisualTestContext,
    text: &str,
) {
    let length = window.update(|_, cx| view.read(cx).input_text_for_test(cx).len());
    window.update(|window, cx| {
        let input = view.read(cx).source_for_test();
        input.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                input,
                Some(0..length),
                text,
                window,
                cx,
            );
        });
    });
    window.executor().advance_clock(std::time::Duration::from_millis(
        crate::app_shell::markdown::MARKDOWN_PARSE_DEBOUNCE_MS + 1,
    ));
    window.run_until_parked();
}

fn emit_markdown_link(
    view: &Entity<crate::app_shell::markdown::MarkdownView>,
    window: &mut VisualTestContext,
    url: &str,
) {
    let document = slterm_document::MarkdownDocument::parse(&format!("[target]({url})"));
    window.update(|_, cx| {
        view.update(cx, |_, cx| {
            cx.emit(crate::app_shell::markdown::MarkdownViewEvent::OpenLink(
                document.links()[0].clone(),
            ));
        });
    });
}

fn open_paths(root: &Entity<AppRoot>, cx: &TestAppContext) -> Vec<std::path::PathBuf> {
    root.read_with(cx, |root, _| {
        root.snapshot
            .documents()
            .map(|(_, location)| location.canonical_path().as_path().to_path_buf())
            .collect()
    })
}

#[gpui::test]
fn resolved_markdown_link_waits_behind_inflight_document_open(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, view, _source, _target) = open_watched_markdown(cx);
    let ordinary = temp.path().join("project/ordinary.txt");
    let linked = temp.path().join("project/linked.md");
    std::fs::write(&ordinary, "ordinary").unwrap();
    std::fs::write(&linked, "# Linked\n").unwrap();
    let gate = DocumentReadGate::install(&root, cx, &ordinary);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let request = root
                .prepare_document_open(
                    project_id(PROJECT_A),
                    Some(group_id(GROUP_A)),
                    CanonicalPath::new(&ordinary).unwrap(),
                    false,
                )
                .unwrap();
            root.queue_document_open(request, None, window, cx);
        });
    });
    window.run_until_parked();
    gate.wait_entered(&root, cx);
    emit_markdown_link(&view, &mut window, "linked.md");
    window.run_until_parked();
    let before_release = open_paths(&root, cx);
    let document_open_owned = root.read_with(cx, |root, _| {
        root.tasks
            .is_registered(super::super::task_service::TaskId::DocumentOpen)
    });
    // 读取期间普通打开只有占位记录（无会话），链接仍必须排队。
    let ordinary_path = CanonicalPath::new(&ordinary).unwrap();
    let ordinary_placeholder_only = root.read_with(cx, |root, _| {
        root.snapshot.documents().any(|(id, location)| {
            location.canonical_path() == &ordinary_path && root.documents.session(id).is_none()
        })
    });
    gate.release(&root, &mut window);
    window.run_until_parked();
    let after_release = open_paths(&root, cx);

    assert!(
        document_open_owned,
        "链接不得完成或取消另一个 DocumentOpen 任务"
    );
    assert!(
        ordinary_placeholder_only,
        "读取期间普通打开只能是占位记录"
    );
    assert!(
        !before_release.contains(&linked),
        "已解析链接不得越过仍在读取的普通打开"
    );
    assert!(after_release.contains(&ordinary), "链接不得取消普通打开");
    assert!(after_release.contains(&linked));
}

#[gpui::test]
fn two_resolved_markdown_links_share_one_fifo(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, view, _source, _target) = open_watched_markdown(cx);
    let first = temp.path().join("project/first.md");
    let second = temp.path().join("project/second.md");
    std::fs::write(&first, "# First\n").unwrap();
    std::fs::write(&second, "# Second\n").unwrap();
    let gate = DocumentReadGate::install(&root, cx, &first);

    emit_markdown_link(&view, &mut window, "first.md");
    window.run_until_parked();
    gate.wait_entered(&root, cx);
    emit_markdown_link(&view, &mut window, "second.md");
    window.run_until_parked();
    let before_release = open_paths(&root, cx);
    let document_open_owned = root.read_with(cx, |root, _| {
        root.tasks
            .is_registered(super::super::task_service::TaskId::DocumentOpen)
    });
    gate.release(&root, &mut window);
    window.run_until_parked();
    let after_release = open_paths(&root, cx);

    assert!(
        document_open_owned,
        "第二个链接不得完成第一个 DocumentOpen 任务"
    );
    assert!(
        !before_release.contains(&second),
        "第二个链接必须等待第一个链接结算"
    );
    assert!(after_release.contains(&first), "第二个链接不得取消第一个");
    assert!(after_release.contains(&second));
}

#[gpui::test]
fn markdown_local_link_scrolls_to_current_target_anchor(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, source, _source_path, _target) =
        open_watched_markdown(cx);
    let target = temp.path().join("project/target.md");
    let target_text = long_markdown_tail("intro\n\n# Target\n\n");
    std::fs::write(&target, &target_text).unwrap();

    emit_markdown_link(&source, &mut window, "target.md#target");
    window.run_until_parked();

    let target_view = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter_map(|panel| panel.markdown().cloned())
            .find(|view| *view != source && view.read(cx).input_text_for_test(cx) == target_text)
            .unwrap()
    });
    target_view.read_with(cx, |view, _| {
        assert_eq!(view.rendered_revision_for_test(), 0);
        assert_eq!(view.reading_top_for_test(), (1, 0));
    });
}

#[gpui::test]
fn missing_markdown_local_link_anchor_preserves_reading_position(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, source, _source_path, _target) =
        open_watched_markdown(cx);
    let target = temp.path().join("project/target.md");
    std::fs::write(&target, long_markdown_tail("# One\n\n# Two\n")).unwrap();
    open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&target).unwrap(),
    );
    let target_view = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter_map(|panel| panel.markdown().cloned())
            .find(|view| *view != source)
            .unwrap()
    });
    target_view.update(cx, |view, _| view.set_reading_for_test(1, 7));

    emit_markdown_link(&source, &mut window, "target.md#missing");
    window.run_until_parked();

    target_view.read_with(cx, |view, _| {
        assert_eq!(view.reading_top_for_test(), (1, 7));
    });
}

#[gpui::test]
fn markdown_fragment_waits_for_current_comrak_revision(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, source, _source_path, _target) =
        open_watched_markdown(cx);
    let target = temp.path().join("project/target.md");
    std::fs::write(&target, long_markdown_tail("# Target\n\n")).unwrap();
    open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&target).unwrap(),
    );
    let (document, target_view) = root.read_with(cx, |root, cx| {
        let view = root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter_map(|panel| panel.markdown().cloned())
            .find(|view| *view != source)
            .unwrap();
        let document = root
            .snapshot
            .documents()
            .find_map(|(id, location)| {
                (location.canonical_path().as_path() == target).then_some(id)
            })
            .unwrap();
        (document, view)
    });
    assert_eq!(
        target_view.read_with(cx, |view, _| view.reading_top_for_test()),
        (0, 0)
    );

    window.update(|window, cx| {
        let input = target_view.read(cx).source_for_test();
        input.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(
                input,
                Some(0..0),
                "intro\n\n",
                window,
                cx,
            );
        });
        root.update(cx, |root, cx| {
            root.scroll_markdown_fragment(document, Some("target"), cx);
        });
    });
    // 共享编辑按合并窗口调度；到点后再等后台解析回填。
    window.executor().advance_clock(std::time::Duration::from_millis(
        crate::app_shell::markdown::MARKDOWN_PARSE_DEBOUNCE_MS + 1,
    ));
    window.run_until_parked();

    target_view.read_with(cx, |view, _| {
        assert_eq!(view.rendered_revision_for_test(), 1);
        assert_eq!(view.reading_top_for_test(), (1, 0));
    });
}

#[gpui::test]
fn outside_markdown_link_retains_session_read_for_watcher_reload(cx: &mut TestAppContext) {
    let (temp, root, mut window, _document, source, _source_path, _target) =
        open_watched_markdown(cx);
    let target = temp.path().join("outside.md");
    std::fs::write(&target, "# Before\n").unwrap();

    emit_markdown_link(&source, &mut window, "../outside.md");
    window.run_until_parked();

    let (document, target_view) = root.read_with(cx, |root, cx| {
        root.snapshot
            .documents()
            .find_map(|(id, location)| {
                (location.canonical_path().as_path() == target).then(|| {
                    let view = root.projects[&project_id(PROJECT_A)]
                        .read(cx)
                        .panels
                        .values()
                        .filter_map(|panel| panel.markdown().cloned())
                        .find(|view| *view != source)
                        .unwrap();
                    (id, view)
                })
            })
            .unwrap()
    });
    wait_for_document_watch(&root, cx, &target);
    std::fs::write(&target, "# After\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while target_view.read_with(cx, |view, cx| view.input_text_for_test(cx)) != "# After\n" {
        if root.read_with(cx, |root, _| {
            root.documents
                .session(document)
                .unwrap()
                .is_read_revoked()
        }) {
            break;
        }
        window
            .executor()
            .advance_clock(std::time::Duration::from_millis(121));
        window.run_until_parked();
        assert!(std::time::Instant::now() < deadline, "根外链接正文未重载");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(!root.read_with(cx, |root, _| {
        root.documents
            .session(document)
            .unwrap()
            .is_read_revoked()
    }));
    assert_eq!(
        target_view.read_with(cx, |view, cx| view.input_text_for_test(cx)),
        "# After\n"
    );
    let grant = root.read_with(cx, |root, _| {
        root.document_session_read_grants[&document].clone()
    });
    assert_eq!(grant.persistence(), slterm_path::GrantPersistence::Session);
    assert_eq!(grant.capabilities(), slterm_path::Capabilities::READ);
    assert_eq!(
        grant.path().as_path(),
        dunce::canonicalize(&target).unwrap()
    );

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.close_all_views_from_request(group_id(GROUP_A), BTreeMap::new(), window, cx)
                .unwrap();
        });
    });
    window.run_until_parked();
    assert!(root.read_with(cx, |root, _| {
        !root.document_session_read_grants.contains_key(&document)
    }));
}

/// 链接后台分派期间切换活跃项目：回执落点仍绑定来源面板所属项目。
#[gpui::test]
fn markdown_link_keeps_source_project_after_active_project_switch(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("a");
    let project_b = temp.path().join("b");
    std::fs::create_dir(&project_a).unwrap();
    std::fs::create_dir(&project_b).unwrap();
    let note = project_a.join("note.md");
    let target = project_a.join("target.md");
    std::fs::write(&note, "# Note\n").unwrap();
    std::fs::write(&target, "# Target\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(dunce::canonicalize(&note).unwrap()).unwrap(),
    );
    let view = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.markdown().cloned())
            .expect("Markdown 文档必须安装 Markdown 视图")
    });
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    activate_project(&root, &mut window, PROJECT_A);

    emit_markdown_link(&view, &mut window, "target.md");
    // 同一前台回合内立刻切换项目；后台分派回执尚未回到前台。
    activate_project(&root, &mut window, PROJECT_B);

    let target_path =
        CanonicalPath::new(dunce::canonicalize(&target).unwrap()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
        if root.read_with(cx, |root, _| {
            root.snapshot
                .documents()
                .any(|(_, location)| location.canonical_path() == &target_path)
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待链接落点超时: active={:?} docs={:?} pending={} notices={:?} panels={:?}",
            root.read_with(cx, |root, _| root.snapshot().registry().active()),
            open_paths(&root, cx),
            root.read_with(cx, |root, _| root.pending_document_opens.len()),
            root.read_with(cx, |root, _| root.in_app_notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>()),
            root.read_with(cx, |root, cx| {
                root.projects[&project_id(PROJECT_A)]
                    .read(cx)
                    .panels
                    .values()
                    .map(|panel| format!("{:?}", panel.view_key))
                    .collect::<Vec<_>>()
            }),
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    root.read_with(cx, |root, cx| {
        let project_a = root.projects[&project_id(PROJECT_A)].read(cx);
        let target_document = root
            .snapshot
            .documents()
            .find(|(_, location)| location.canonical_path() == &target_path)
            .map(|(id, _)| id)
            .expect("链接目标必须进入项目快照");
        assert!(
            project_a.panels.values().any(|panel| {
                match &panel.view_key {
                    ViewKey::Editor { document_id, .. }
                    | ViewKey::Markdown { document_id, .. } => *document_id == target_document,
                    _ => false,
                }
            }),
            "链接目标必须落到来源项目 A"
        );
        let project_b = root.projects[&project_id(PROJECT_B)].read(cx);
        assert!(
            project_b.panels.is_empty(),
            "链接目标不得落到切换后的活跃项目 B"
        );
        assert_eq!(
            root.snapshot.registry().active(),
            Some(project_id(PROJECT_A)),
            "打开来源项目目标时需激活来源项目"
        );
    });
}
