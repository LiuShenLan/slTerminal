//! Explorer 真实文件树、Document 复用与视图状态测试。

use gpui::{Focusable as _, px};

use super::*;

pub(super) fn open_explorer(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.simulate_keystrokes("ctrl-shift-e");
    window.run_until_parked();
    draw_frame(window);
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::Explorer)
            .expect("Explorer 必须已打开")
            .clone()
    })
}

fn activate_explorer_row(
    explorer: &Entity<super::super::side_view::SideView>,
    path: &CanonicalPath,
    window: &mut VisualTestContext,
) {
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| view.explorer_activate_at(path, window, cx));
    });
    window.run_until_parked();
    draw_frame(window);
}

#[gpui::test]
fn explorer_header_exposes_filter_input(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("note.txt"), "body\n").unwrap();

    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("explorer-filter-input").is_some(),
        "文件浏览器顶部必须提供过滤入口"
    );
    assert!(
        window.debug_bounds("explorer-show-ignored").is_none(),
        "已忽略条目始终显示，头部不得再提供忽略开关"
    );
}

#[gpui::test]
fn explorer_long_filename_stays_within_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    let long_name =
        "very-long-file-name-that-must-not-overlap-the-next-explorer-row-with-a-deep-path.txt";
    std::fs::write(project_root.join(long_name), "body\n").unwrap();
    std::fs::write(project_root.join("short.txt"), "body\n").unwrap();

    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);

    let row = window
        .debug_bounds(Box::leak(
            format!("explorer-row-{long_name}").into_boxed_str(),
        ))
        .expect("长文件名行必须渲染");
    let label = window
        .debug_bounds(Box::leak(
            format!("explorer-label-{long_name}").into_boxed_str(),
        ))
        .expect("长文件名标签必须渲染");
    assert!(
        label.size.height <= row.size.height + px(0.5),
        "标签高度 {} 超过行高 {}，会压到下一行",
        label.size.height,
        row.size.height
    );
}

#[gpui::test]
fn explorer_open_reuses_document(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs_root = project_root.join("docs");
    std::fs::create_dir_all(&docs_root).unwrap();
    std::fs::write(docs_root.join("note.txt"), "one\ntwo\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let file =
        CanonicalPath::new(dunce::canonicalize(docs_root.join("note.txt")).unwrap()).unwrap();
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let document = root.read_with(cx, |root, _| root.snapshot().documents().next().unwrap().0);
    let editor = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.editor().cloned())
            .unwrap()
    });
    window.update(|window, cx| {
        editor.update(cx, |view, cx| {
            let length = view.input_text_for_test().len();
            gpui::EntityInputHandler::replace_text_in_range(
                view,
                Some(0..length),
                "draft\n",
                window,
                cx,
            );
        });
    });

    add_project(&root, &mut window, PROJECT_B, docs_root.to_str().unwrap());
    activate_project(&root, &mut window, PROJECT_B);
    let explorer = open_explorer(&root, &mut window, cx);
    activate_explorer_row(&explorer, &file, &mut window);

    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        1,
        "Explorer 打开必须复用另一项目已打开的同一 Document"
    );
    let editor_key = ViewKey::Editor {
        project_id: project_id(PROJECT_B),
        document_id: document,
    };
    assert!(root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_B))
            .unwrap()
            .layout()
            .view_keys()
            .contains(&editor_key)
    }));
    assert_eq!(
        editor.read_with(cx, |view, _| view.input_text_for_test()),
        "draft\n",
        "复用必须保留原脏正文"
    );

    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    activate_explorer_row(&explorer, &file, &mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().clone()),
        before,
        "同一项目重复打开只还焦既有视图"
    );
}

#[gpui::test]
fn explorer_terminal_open_rejects_invalid_cwd(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let live = project_root.join("live");
    let gone = project_root.join("gone");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir(&gone).unwrap();
    std::fs::write(project_root.join("note.txt"), "x\n").unwrap();
    let (root, mut window, state) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);

    let gone_path = CanonicalPath::new(dunce::canonicalize(&gone).unwrap()).unwrap();
    std::fs::remove_dir(&gone).unwrap();
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let attempts = state.borrow().attempts;
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_open_terminal_at(&gone_path, window, cx);
        });
    });
    window.run_until_parked();
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().clone()),
        before,
        "失效 cwd 不得改变项目快照"
    );
    assert_eq!(
        state.borrow().attempts,
        attempts,
        "失效 cwd 不得启动 worker 或留下空 Panel"
    );

    let live_path = CanonicalPath::new(dunce::canonicalize(&live).unwrap()).unwrap();
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_open_terminal_at(&live_path, window, cx);
        });
    });
    window.run_until_parked();
    assert_eq!(state.borrow().attempts, attempts + 1);
    root.read_with(cx, |root, _| {
        let record = root.snapshot().terminals().next().unwrap();
        assert_eq!(record.cwd(), &live_path, "终端必须落在解析后的真实目录");
    });
}

#[gpui::test]
fn explorer_inline_edit_not_committed_on_destroy(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    let old_path =
        CanonicalPath::new(dunce::canonicalize(project_root.join("old.txt")).unwrap()).unwrap();

    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_begin_inline_edit(&old_path, window, cx);
        });
    });
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("内联编辑必须有真实输入实体");
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("renamed.txt", window, cx));
    });
    window.simulate_keystrokes("ctrl-shift-n");
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(project_root.join("old.txt").exists());
    assert!(
        !project_root.join("renamed.txt").exists(),
        "销毁视图不得提交未确认的内联编辑"
    );

    let explorer = open_explorer(&root, &mut window, cx);
    assert!(
        explorer
            .read_with(cx, |view, _| view.explorer_inline_edit_input())
            .is_none(),
        "重开 Explorer 不得恢复已丢弃草稿"
    );

    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_begin_inline_edit(&old_path, window, cx);
        });
    });
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .unwrap();
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("renamed.txt", window, cx));
    });
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    window.run_until_parked();
    assert!(!project_root.join("old.txt").exists());
    assert_eq!(
        std::fs::read_to_string(project_root.join("renamed.txt")).unwrap(),
        "x\n",
        "显式提交必须经真实文件操作完成重命名"
    );
}

fn explorer_project(temp: &tempfile::TempDir) -> (std::path::PathBuf, CanonicalPath) {
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("note.txt"),
        "note
",
    )
    .unwrap();
    std::fs::write(
        project_root.join("other.txt"),
        "other
",
    )
    .unwrap();
    // 足够多的行才能形成真实滚动偏移。
    for index in 0..60 {
        std::fs::write(
            project_root.join(format!("filler-{index:02}.txt")),
            "x
",
        )
        .unwrap();
    }
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    (project_root.clone(), canonical(project_root))
}

#[gpui::test]
fn explorer_view_state_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let (project_root, _root_path) = explorer_project(&temp);
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let docs = canonical(project_root.join("docs"));
    let note = canonical(project_root.join("docs/note.txt"));
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    activate_explorer_row(&explorer, &docs, &mut window);
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_select_at(&note, cx);
            let handle = view.explorer_scroll_handle().unwrap();
            // GPUI 向下滚动 offset 为负值。
            handle.set_offset(gpui::point(gpui::px(0.0), gpui::px(-40.0)));
            assert_eq!(
                handle.offset().y,
                gpui::px(-40.0),
                "闭包内 set_offset 必须生效"
            );
        });
    });

    let (before_close, max_offset) = explorer.read_with(cx, |view, _| {
        let handle = view.explorer_scroll_handle().unwrap();
        (handle.offset().y.as_f32(), handle.max_offset().y.as_f32())
    });
    assert!(
        (-before_close - 40.0).abs() < 1.0,
        "closed_before offset={before_close} max={max_offset}"
    );
    window.simulate_keystrokes("ctrl-shift-n");
    window.run_until_parked();
    super::close::flush_when_ready(&runtime.client());
    let store = WorkspaceDatabase::open(&paths).unwrap();
    let key = ViewKey::SideView {
        side_view_id: slterm_workspace::SideViewId::Explorer,
    };
    let stored = store
        .view_state(
            &key,
            &super::super::side_view::workspace_view_state_registry(),
        )
        .unwrap()
        .expect("Explorer ViewState 必须已持久化");
    assert_eq!(
        stored.state.state()["projects"][0]["scroll"].as_f64(),
        Some(40.0),
        "关闭检查点必须写入当前滚动"
    );
    assert!(
        stored.state.state()["projects"][0]
            .get("show_ignored")
            .is_none(),
        "退休的 show_ignored 字段不得写入 ViewState"
    );
    let explorer = open_explorer(&root, &mut window, cx);
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_is_expanded(&docs), "展开目录必须恢复");
        assert_eq!(view.explorer_selected(), Some(&note), "当前行必须恢复");
        assert!(
            (-view.explorer_scroll_handle().unwrap().offset().y.as_f32() - 40.0).abs() < 1.0,
            "滚动位置必须恢复"
        );
        assert!(
            view.explorer_multi_selection().unwrap().is_empty(),
            "多选必须清除"
        );
    });

    // 瞬态不跨重开：在新实例设置后再次重开必须回到默认。
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_toggle_multi_selection(&note, cx);
        });
    });
    window.simulate_keystrokes("ctrl-shift-n");
    window.run_until_parked();
    let explorer = open_explorer(&root, &mut window, cx);
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_multi_selection().unwrap().is_empty());
        assert!(view.explorer_is_expanded(&docs), "瞬态变化不得丢失持久展开");
        assert_eq!(view.explorer_selected(), Some(&note));
    });

    window.update(|window, _| window.remove_window());
    drop(root);
    drop(window);
    cx.run_until_parked();
    super::close::flush_when_ready(&runtime.client());

    let persisted =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persisted);
    draw_frame(&mut window);
    let explorer = open_explorer(&root, &mut window, cx);
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_is_expanded(&docs), "重启后展开目录必须恢复");
        assert_eq!(
            view.explorer_selected(),
            Some(&note),
            "重启后当前行必须恢复"
        );
        assert!((-view.explorer_scroll_handle().unwrap().offset().y.as_f32() - 40.0).abs() < 1.0);
    });
}

#[gpui::test]
fn explorer_repo_root_does_not_expand_tree_root(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let project = repository.join("nested/project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("inner.txt"), "inner\n").unwrap();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let project_root = CanonicalPath::new(dunce::canonicalize(&project).unwrap()).unwrap();
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    explorer.read_with(cx, |view, _| {
        assert_eq!(
            view.explorer_repo_root(),
            Some(&repo_root),
            "必须真实读到父仓库根"
        );
        assert_eq!(
            view.explorer_tree_root(),
            Some(&project_root),
            "Git 读取不得扩大文件树根"
        );
        let rows = view.explorer_visible_paths();
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|path| path.as_path().starts_with(project_root.as_path())),
            "所有可见行必须位于项目根内"
        );
        assert!(
            rows.iter()
                .all(|path| path.as_path() != repo_root.as_path().join("first.txt")),
            "仓库根兄弟文件不得进入文件树"
        );
        assert!(view.explorer_status_entries() > 0, "仓库状态必须真实读取");
    });
}

/// 可见 Explorer 根必须登记目录监听，并把目录事件合并回投为树刷新。
#[gpui::test]
fn explorer_directory_events_refresh_the_visible_tree(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);
    let project_root = CanonicalPath::new(dunce::canonicalize(&project_root).unwrap()).unwrap();
    std::fs::write(project_root.as_path().join("new.txt"), "new").unwrap();

    root.read_with(cx, |root, _| {
        assert!(
            root.watcher_service
                .visible_roots()
                .iter()
                .any(|root_path| root_path == &project_root),
            "可见 Explorer 根必须登记目录监听: {:?}",
            root.watcher_service.visible_roots()
        );
        let watch = root.fs_watch.as_ref().expect("文件监听必须存在");
        watch.inject_dir_event_for_test(project_root.as_path().to_path_buf());
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_fs_watch(window, cx));
    });
    std::thread::sleep(std::time::Duration::from_millis(210));
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_fs_watch(window, cx));
    });
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-row-new.txt").is_some(),
        "目录事件必须刷新可见 Explorer 树"
    );
}

/// 侧栏隐藏时暂停树根监听，重新可见恢复登记并只复核一次。
#[gpui::test]
fn explorer_watcher_follows_sidebar_visibility(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&project_root).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.watcher_service.visible_roots(),
            vec![canonical.clone()]
        );
    });

    window.simulate_keystrokes("ctrl-shift-b");
    window.run_until_parked();
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(
            root.watcher_service.visible_roots().is_empty(),
            "侧栏隐藏必须暂停目录监听"
        );
    });

    window.simulate_keystrokes("ctrl-shift-b");
    window.run_until_parked();
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.watcher_service.visible_roots(),
            vec![canonical],
            "侧栏重新可见必须恢复同一根监听"
        );
    });
}

/// 单击目录同时选中并切换展开；双击目录不再二次切换；多选时 Enter 不打开文件。
#[gpui::test]
fn explorer_single_click_directory_toggles_and_selects(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("note.txt"), "note\n").unwrap();
    std::fs::write(project_root.join("other.txt"), "other\n").unwrap();
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let docs = canonical(docs);
    let (root, mut window, state) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);

    // 单击目录同时选中并展开。
    let bounds = window
        .debug_bounds("explorer-row-docs")
        .expect("目录行必须渲染");
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&docs), "单击必须选中目录");
        assert!(view.explorer_is_expanded(&docs), "单击必须展开目录");
    });

    // 再次单击同一目录必须折叠。
    let doc_row = window
        .debug_bounds("explorer-row-docs")
        .expect("目录行必须保持渲染");
    window.simulate_click(doc_row.center(), Modifiers::default());
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&docs), "折叠后仍保持选中");
        assert!(!view.explorer_is_expanded(&docs), "再次单击必须折叠目录");
    });

    // 恢复展开，后续文件行与多选契约继续验证。
    let doc_row = window
        .debug_bounds("explorer-row-docs")
        .expect("目录行必须保持渲染");
    window.simulate_click(doc_row.center(), Modifiers::default());
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_is_expanded(&docs), "第三次单击必须重新展开");
    });
    assert_eq!(state.borrow().attempts, 0, "目录单击不得启动终端");
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        0,
        "目录单击不得留下终端"
    );

    // Ctrl 单击 1 项按单选处理；右键集合外行收敛到单选。
    let note_row = window
        .debug_bounds("explorer-row-docs/note.txt")
        .expect("展开后文件行必须渲染");
    window.simulate_click(note_row.center(), Modifiers::default());
    let other_row = window
        .debug_bounds("explorer-row-other.txt")
        .expect("根文件行必须渲染");
    window.simulate_click(
        other_row.center(),
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert_eq!(
            view.explorer_multi_selection()
                .map(|selected| selected.len()),
            Some(1),
            "Ctrl 单击形成大小为 1 的选择集"
        );
        let other =
            CanonicalPath::new(dunce::canonicalize(project_root.join("other.txt")).unwrap())
                .unwrap();
        assert_eq!(view.explorer_selected(), Some(&other), "当前行设为被点行");
    });

    // 行菜单是显式打开入口：右键后点击“打开”必须走统一文件路由。
    window.simulate_mouse_down(note_row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(note_row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    let open = window
        .debug_bounds("explorer-menu-open")
        .expect("右键必须打开行菜单");
    window.simulate_click(open.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        1,
        "行菜单“打开”必须打开文件"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        0,
        "打开文件不得创建终端"
    );
}

/// 双击目录不再隐式启动终端；终端入口只在行菜单中。
#[gpui::test]
fn explorer_directory_double_click_does_not_open_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let (root, mut window, state) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    draw_frame(&mut window);
    let bounds = window
        .debug_bounds("explorer-row-docs")
        .expect("目录行必须渲染");
    // 真实双击序列：第一次单击切换展开，第二次不得二次切换。
    for click_count in [1, 2] {
        window.simulate_event(gpui::MouseDownEvent {
            position: bounds.center(),
            modifiers: Modifiers::default(),
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        window.run_until_parked();
        draw_frame(&mut window);
    }
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_is_expanded(
            &CanonicalPath::new(dunce::canonicalize(&docs).unwrap()).unwrap()
        ));
    });
    assert_eq!(state.borrow().attempts, 0);
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        0
    );
}

struct ExplorerTestRecycleBin {
    dir: std::path::PathBuf,
}

impl crate::app_shell::file_operation_service::RecycleBin for ExplorerTestRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let name = path.file_name().unwrap();
        std::fs::rename(path, self.dir.join(name))
    }
}

fn execute_file_operations_directly(
    root: &Entity<AppRoot>,
    cx: &mut TestAppContext,
    recycle: std::path::PathBuf,
) {
    root.update(cx, |root, _| {
        root.replace_file_operations_for_test(
            crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
                std::sync::Arc::new(ExplorerTestRecycleBin { dir: recycle }),
            ),
        );
    });
}

pub(super) fn wait_explorer(window: &mut VisualTestContext) {
    for _ in 0..20 {
        window.run_until_parked();
        draw_frame(window);
    }
}

pub(super) fn open_row_menu(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("树行必须渲染: {selector}"));
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw_frame(window);
}

pub(super) fn click_visible(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("控件必须渲染: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

/// 内联重命名遇到保留设备名或超长名称时保留输入并给出 typed 提示。
#[gpui::test]
fn explorer_inline_rename_rejects_reserved_and_overlong_names_without_closing(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    let old_path =
        CanonicalPath::new(dunce::canonicalize(project_root.join("old.txt")).unwrap()).unwrap();
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_begin_inline_edit(&old_path, window, cx);
        });
    });
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("内联编辑必须存在");
    for invalid in ["CON".to_owned(), "a".repeat(256), "a?b".to_owned()] {
        window.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(invalid.clone(), window, cx));
            explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
        });
        assert!(
            explorer
                .read_with(cx, |view, _| view.explorer_inline_edit_input())
                .is_some(),
            "非法名称必须保留输入: {invalid:?}"
        );
        assert_eq!(
            explorer.read_with(cx, |view, _| view.explorer_notice_for_test()),
            Some(crate::i18n::Message::ExplorerInvalidName),
            "非法名称必须显示 typed 提示: {invalid:?}"
        );
        assert!(
            project_root.join("old.txt").exists(),
            "非法名称不得触碰磁盘"
        );
    }

    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("renamed.txt", window, cx));
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    wait_explorer(&mut window);
    assert!(
        project_root.join("renamed.txt").exists(),
        "合法名称必须落盘"
    );
}

/// 菜单输入遇到非法名称时保留菜单与输入，不静默关闭。
#[gpui::test]
fn explorer_menu_rename_rejects_invalid_names_without_closing(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-old.txt");
    click_visible(&mut window, "explorer-menu-rename");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("重命名必须出现输入框");
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("NUL.txt", window, cx));
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });

    assert!(
        explorer
            .read_with(cx, |view, _| view.explorer_inline_edit_input())
            .is_some(),
        "非法名称必须保留行内输入"
    );
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_notice_for_test()),
        Some(crate::i18n::Message::ExplorerInvalidName)
    );
    assert!(project_root.join("old.txt").exists());
}

/// 右键菜单锚定指针位置，点击外部收起。
#[gpui::test]
fn explorer_menu_anchors_at_pointer_and_avoids_clip(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    let row = window.debug_bounds("explorer-row-old.txt").unwrap();
    open_row_menu(&mut window, "explorer-row-old.txt");
    let menu = window.debug_bounds("explorer-menu").unwrap();
    let pointer = row.center();
    assert!(
        menu.origin.x >= pointer.x - px(2.0)
            && menu.origin.x <= pointer.x + px(2.0)
            && menu.origin.y >= pointer.y - px(2.0)
            && menu.origin.y <= pointer.y + px(2.0),
        "菜单必须锚定右键指针而不是固定角落: pointer={pointer:?} menu={menu:?}"
    );

    let panel = window.debug_bounds("app-root-side-view-explorer").unwrap();
    let outside = gpui::point(
        panel.origin.x + px(4.0),
        panel.origin.y + panel.size.height - px(4.0),
    );
    window.simulate_click(outside, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-menu").is_none(),
        "点击菜单外部必须收起"
    );
}

/// 启用项不得渲染 `-reason` 副标题；禁用项才显示准确原因。
#[gpui::test]
fn explorer_menu_renders_reasons_only_for_disabled_items(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-old.txt");
    for selector in [
        "explorer-menu-open",
        "explorer-menu-open-terminal",
        "explorer-menu-new-file",
        "explorer-menu-new-folder",
        "explorer-menu-rename",
        "explorer-menu-delete",
        "explorer-menu-copy",
        "explorer-menu-cut",
        "explorer-menu-copy-absolute-path",
        "explorer-menu-copy-path",
        "explorer-menu-refresh",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "菜单项必须渲染: {selector}"
        );
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
    assert!(
        window.debug_bounds("explorer-menu-paste-reason").is_some(),
        "空剪贴板时粘贴必须显示禁用原因"
    );

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    open_row_menu(&mut window, "explorer-row-docs");
    assert!(
        window.debug_bounds("explorer-menu-open-reason").is_some(),
        "目录打开必须禁用并显示原因"
    );
    for selector in [
        "explorer-menu-open-terminal",
        "explorer-menu-new-file",
        "explorer-menu-new-folder",
        "explorer-menu-rename",
        "explorer-menu-delete",
        "explorer-menu-copy",
        "explorer-menu-cut",
        "explorer-menu-copy-absolute-path",
        "explorer-menu-copy-path",
        "explorer-menu-refresh",
    ] {
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
}

/// 菜单打开期间底层树键不得执行；Escape 只收合菜单并恢复视图焦点。
#[gpui::test]
fn explorer_menu_blocks_tree_keys_on_escape(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(
        project_root.join("a.txt"),
        "a
",
    )
    .unwrap();
    std::fs::write(
        project_root.join("b.txt"),
        "b
",
    )
    .unwrap();
    let a = CanonicalPath::new(dunce::canonicalize(project_root.join("a.txt")).unwrap()).unwrap();
    let b = CanonicalPath::new(dunce::canonicalize(project_root.join("b.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-a.txt");
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_selected().cloned()),
        Some(a.clone())
    );
    window.simulate_keystrokes("down");
    window.run_until_parked();
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_selected().cloned()),
        Some(a.clone()),
        "菜单打开期间 Down 只能移动菜单选中，不得移动树选中"
    );

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-menu").is_none(),
        "Escape 必须收合菜单"
    );
    window.simulate_keystrokes("down");
    window.run_until_parked();
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_selected().cloned()),
        Some(b),
        "收合后键盘焦点必须回到树视图"
    );
}

/// 方向键在可见行间移动选中，Left/Right 折叠或展开并进入子行。
#[gpui::test]
fn explorer_keyboard_navigation_moves_selection_and_expands(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("note.txt"), "note\n").unwrap();
    std::fs::write(project_root.join("other.txt"), "other\n").unwrap();
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let docs = canonical(docs);
    let note = canonical(project_root.join("docs/note.txt"));
    let other = canonical(project_root.join("other.txt"));
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    window.simulate_keystrokes("down");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&docs), "Down 必须选中首行");
    });

    window.simulate_keystrokes("right");
    wait_explorer(&mut window);
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_is_expanded(&docs), "Right 必须展开目录");
    });

    window.simulate_keystrokes("right");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert_eq!(
            view.explorer_selected(),
            Some(&note),
            "再次 Right 必须进入首个可见子行"
        );
    });

    window.simulate_keystrokes("left");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&docs), "Left 必须回到父级");
    });

    window.simulate_keystrokes("left");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert!(!view.explorer_is_expanded(&docs), "再次 Left 必须折叠目录");
    });

    window.simulate_keystrokes("end");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&other), "End 必须到末行");
    });

    window.simulate_keystrokes("home");
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_selected(), Some(&docs), "Home 必须回首行");
    });
}

/// 全部应用菜单共用唯一 PopupMenu 构建器；普通启用项不写死前景色。
#[test]
fn sidebar_menus_share_popup_surface_and_theme_tokens() {
    let menu = include_str!("../menu.rs");
    for required in [
        "PopupMenu::build",
        "MenuEntry",
        "MenuAvailability",
        "scrollable(true)",
        "before_action",
        ".checked(checked)",
        ".shortcut",
        "MenuEntryKind::Separator",
        "theme.danger",
    ] {
        assert!(menu.contains(required), "共享菜单构建器缺少 {required}");
    }
    assert!(
        include_str!("../language_selector.rs").contains(".checked("),
        "语言选择菜单必须保留当前项勾选"
    );
    assert!(
        include_str!("../tabs.rs").contains(".checked("),
        "完整页签列表必须保留当前页签勾选"
    );
    assert!(!include_str!("../agent_files.rs").contains("PopupMenuItem"));
    assert!(
        !menu.contains("popover_foreground"),
        "普通启用项不得在内层显式写死前景色，应继承组件库 hover 语义"
    );
    for (name, source) in [
        ("explorer/menu.rs", include_str!("../explorer/menu.rs")),
        (
            "agent_files/menu.rs",
            include_str!("../agent_files/menu.rs"),
        ),
        ("commit/menu.rs", include_str!("../commit/menu.rs")),
        ("nav.rs", include_str!("../nav.rs")),
        ("tabs.rs", include_str!("../tabs.rs")),
        (
            "terminal_context_menu.rs",
            include_str!("../terminal_context_menu.rs"),
        ),
        (
            "language_selector.rs",
            include_str!("../language_selector.rs"),
        ),
        ("layout.rs", include_str!("../layout.rs")),
        ("sidebar.rs", include_str!("../sidebar.rs")),
        ("sidebar_menu.rs", include_str!("../sidebar_menu.rs")),
    ] {
        assert!(
            source.contains("open_sidebar_menu") || source.contains("build_popup_menu"),
            "{name} 仍绕过统一弹出菜单入口"
        );
        assert!(
            source.contains("MenuEntry"),
            "{name} 未提交共享菜单条目模型"
        );
        assert!(
            !source.contains("SidebarMenuEntry"),
            "{name} 仍调用已退休条目模型"
        );
        assert!(
            !source.contains("PopupMenuItem") && !source.contains("PopupMenu::build"),
            "{name} 仍保留私有 PopupMenuItem 拼装路径"
        );
    }
    assert!(
        include_str!("../sidebar_menu.rs").contains("open_sidebar_menu"),
        "侧栏菜单状态入口必须保留"
    );
}

/// 空根可从头部＋与空白右键创建第一个文件。
#[gpui::test]
fn empty_root_header_and_blank_context_menu_create_first_file(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("empty-project");
    std::fs::create_dir_all(&project_root).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    assert!(
        window.debug_bounds("explorer-empty-new-file").is_some(),
        "空态必须提供新建入口"
    );

    click_visible(&mut window, "explorer-header-new");
    assert!(
        window.debug_bounds("explorer-menu").is_some(),
        "头部＋必须打开新建菜单"
    );
    click_visible(&mut window, "explorer-menu-new-file");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("新建必须出现行内输入");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("first.txt".to_owned(), window, cx);
        });
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !project_root.join("first.txt").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "头部入口必须创建首个文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
        window.run_until_parked();
        draw_frame(&mut window);
    }

    // 空白右键菜单同样可用。
    draw_frame(&mut window);
    let panel = window
        .debug_bounds("app-root-side-view-explorer")
        .expect("Explorer 侧栏必须渲染");
    let blank = gpui::point(
        panel.origin.x + px(8.0),
        panel.origin.y + panel.size.height - px(8.0),
    );
    window.simulate_mouse_down(blank, MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(blank, MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-menu-new-folder").is_some(),
        "空白右键必须打开新建菜单"
    );
}

/// 行内新建：输入框持有焦点，Enter 提交并真实落盘。
#[gpui::test]
fn explorer_inline_create_focuses_input_and_commits_on_enter(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-docs");
    click_visible(&mut window, "explorer-menu-new-file");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("新建必须出现行内输入");
    assert!(
        window.debug_bounds("explorer-inline-create").is_some(),
        "新建输入行必须渲染"
    );
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("created.txt".to_owned(), window, cx);
        });
        assert!(
            input.read(cx).focus_handle(cx).is_focused(window),
            "新建输入必须持有键盘焦点"
        );
    });
    window.simulate_keystrokes("enter");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        if docs.join("created.txt").exists() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Enter 必须提交新建并落盘"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
        window.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        explorer
            .read_with(cx, |view, _| view.explorer_inline_edit_input())
            .is_none(),
        "提交后必须退出输入态"
    );
}

/// Git 状态随 watcher 与文件操作刷新；失败显示过期与重试入口。
#[gpui::test]
fn explorer_git_status_refreshes_on_watcher_and_file_ops(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let first =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    let repository_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    std::fs::write(
        repository.join("first.txt"),
        "changed
",
    )
    .unwrap();
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert!(
            root.watcher_service
                .visible_roots()
                .iter()
                .any(|path| path == &repository_root),
            "可见 Explorer 根必须登记目录监听"
        );
        let watch = root.fs_watch.as_ref().expect("文件监听必须存在");
        watch.inject_dir_event_for_test(repository_root.as_path().to_path_buf());
    });
    std::thread::sleep(std::time::Duration::from_millis(220));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.update(|window, cx| {
            root.update(cx, |root, cx| root.poll_fs_watch(window, cx));
        });
        window.run_until_parked();
        draw_frame(&mut window);
        if explorer.read_with(cx, |view, _| {
            view.explorer_status_char_for_test(&first) == Some('M')
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "watcher 事件必须刷新 Git 状态"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // 文件操作回投标记过期，由同一 1 Hz 节拍刷新。
    open_row_menu(&mut window, "explorer-row-first.txt");
    click_visible(&mut window, "explorer-menu-new-file");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("新建输入");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("created.txt".to_owned(), window, cx);
        });
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    let created_path = repository.join("created.txt");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !created_path.exists() {
        assert!(std::time::Instant::now() < deadline, "文件操作必须真实落盘");
        std::thread::sleep(std::time::Duration::from_millis(25));
        window.run_until_parked();
        draw_frame(&mut window);
    }
    let created = CanonicalPath::new(dunce::canonicalize(&created_path).unwrap()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.update(|window, cx| {
            root.update(cx, |root, cx| root.poll_explorer_status_refresh(window, cx));
        });
        window.run_until_parked();
        draw_frame(&mut window);
        if explorer.read_with(cx, |view, _| {
            view.explorer_status_char_for_test(&created) == Some('U')
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "文件操作后必须刷新 Git 状态"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 状态读取失败时保留旧投影，显示过期与重试；点击重试清除失败态。
#[gpui::test]
fn explorer_git_status_failure_shows_stale_retry(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.inject_explorer_status_failure_for_test(window, cx)
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-status-stale").is_some(),
        "失败必须显示过期提示"
    );
    assert!(
        window.debug_bounds("explorer-status-retry").is_some(),
        "失败必须提供重试入口"
    );
    click_visible(&mut window, "explorer-status-retry");
    assert!(
        !explorer.read_with(cx, |view, _| view.explorer_status_failed()),
        "重试必须清除失败态"
    );
}

/// 多选存在时双击文件：打开被双击文件并把选择收敛到该行。
#[gpui::test]
fn file_tree_multi_selection_double_click_opens_clicked_file(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(
        project_root.join("a.txt"),
        "a
",
    )
    .unwrap();
    std::fs::write(
        project_root.join("b.txt"),
        "b
",
    )
    .unwrap();
    let b = CanonicalPath::new(dunce::canonicalize(project_root.join("b.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    let a = window.debug_bounds("explorer-row-a.txt").unwrap().center();
    window.simulate_click(
        a,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    assert!(
        explorer.read_with(cx, |view, _| view
            .explorer_multi_selection()
            .is_some_and(|selection| !selection.is_empty())),
        "Ctrl 单击必须建立多选"
    );

    let b_position = window.debug_bounds("explorer-row-b.txt").unwrap().center();
    window.simulate_event(gpui::MouseDownEvent {
        position: b_position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position: b_position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(
        explorer.read_with(cx, |view, _| view
            .explorer_multi_selection()
            .is_some_and(|selection| selection.is_empty())),
        "双击必须把选择收敛到被双击行"
    );
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_selected().cloned()),
        Some(b.clone()),
        "双击行必须成为当前行"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let opened = root.read_with(cx, |root, _| {
            root.snapshot()
                .documents()
                .any(|(_, location)| location.canonical_path() == &b)
        });
        if opened {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "双击必须打开被双击文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
        window.run_until_parked();
        draw_frame(&mut window);
    }
}

/// 新建、重命名、删除全部经行菜单与统一文件操作执行体。
#[gpui::test]
fn explorer_menu_creates_renames_and_deletes_through_shared_executor(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let recycle = temp.path().join("recycle");
    let (root, mut window, _) = open_root(cx);
    execute_file_operations_directly(&root, cx, recycle.clone());
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-docs");
    click_visible(&mut window, "explorer-menu-new-file");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("新建文件必须出现输入框");
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("new.txt", window, cx));
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    wait_explorer(&mut window);
    assert!(docs.join("new.txt").exists(), "新建文件必须落盘");
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-docs/new.txt");
    click_visible(&mut window, "explorer-menu-rename");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("重命名必须出现输入框");
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("renamed.txt", window, cx));
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    wait_explorer(&mut window);
    assert!(!docs.join("new.txt").exists());
    assert!(docs.join("renamed.txt").exists(), "重命名必须落盘");

    open_row_menu(&mut window, "explorer-row-docs/renamed.txt");
    click_visible(&mut window, "explorer-menu-delete");
    assert!(
        window.debug_bounds("explorer-delete-confirm").is_some(),
        "删除必须先确认"
    );
    click_visible(&mut window, "explorer-delete-confirm");
    wait_explorer(&mut window);
    assert!(!docs.join("renamed.txt").exists(), "删除必须移除工作区文件");
    assert!(
        recycle.join("renamed.txt").exists(),
        "删除必须优先进入回收站"
    );
}

/// 复制与粘贴复用应用会话文件剪贴板与 PasteService。
#[gpui::test]
fn explorer_menu_copy_paste_uses_the_shared_service(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(project_root.join("source.txt"), "copy me\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let _explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    open_row_menu(&mut window, "explorer-row-source.txt");
    click_visible(&mut window, "explorer-menu-copy");
    assert!(
        root.read_with(cx, |root, _| root.file_clipboard.is_some()),
        "复制必须写入应用会话文件剪贴板"
    );
    open_row_menu(&mut window, "explorer-row-docs");
    click_visible(&mut window, "explorer-menu-paste");
    wait_explorer(&mut window);
    assert_eq!(
        std::fs::read_to_string(docs.join("source.txt")).unwrap(),
        "copy me\n",
        "粘贴必须复制真实文件"
    );
}

/// Git 状态字母与已忽略条目必须消费真实状态投影：始终显示、无 I 徽标、忽略目录后代继承。
#[gpui::test]
fn explorer_git_status_and_ignored_entries_are_rendered(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join(".gitignore"), "ignored.txt\nbuild/\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", ".gitignore"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "ignore"]);
    std::fs::write(repository.join("ignored.txt"), "ignored\n").unwrap();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    std::fs::create_dir_all(repository.join("build")).unwrap();
    std::fs::write(repository.join("build").join("nested.txt"), "nested\n").unwrap();
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let modified = canonical(repository.join("first.txt"));
    let ignored = canonical(repository.join("ignored.txt"));
    let ignored_dir = canonical(repository.join("build"));
    let nested = canonical(repository.join("build").join("nested.txt"));
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let ready = explorer.read_with(cx, |view, _| {
            view.explorer_is_ignored_for_test(&ignored_dir)
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Explorer 必须消费 Git 忽略状态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
        wait_explorer(&mut window);
    }
    explorer.read_with(cx, |view, _| {
        assert_eq!(
            view.explorer_status_char_for_test(&modified),
            Some('M'),
            "修改行必须显示 Git 状态字母"
        );
        assert!(view.explorer_is_ignored_for_test(&ignored));
        assert!(view.explorer_is_ignored_for_test(&ignored_dir));
        assert!(
            view.explorer_is_ignored_for_test(&nested),
            "忽略目录的后代必须继承忽略状态"
        );
        assert!(!view.explorer_is_ignored_for_test(&modified));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-row-ignored.txt").is_some(),
        "已忽略条目必须始终显示"
    );
    assert!(
        window.debug_bounds("explorer-show-ignored").is_none(),
        "不得再提供忽略开关"
    );
    assert!(
        window.debug_bounds("explorer-status-I").is_none(),
        "已忽略条目不得再渲染 I 字母徽标"
    );
    assert!(
        window.debug_bounds("explorer-status-M").is_some(),
        "其他 Git 状态字母必须继续渲染"
    );
    click_visible(&mut window, "explorer-row-build");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        wait_explorer(&mut window);
        if window
            .debug_bounds("explorer-row-build/nested.txt")
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "已忽略目录必须可展开并显示后代"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 文件树键盘入口经统一目录动作派发：F2 从前端键位打开内联重命名。
#[gpui::test]
fn explorer_f2_action_starts_inline_rename(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("old.txt"), "x\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    let row = window
        .debug_bounds("explorer-row-old.txt")
        .expect("文件行必须渲染");
    window.simulate_click(row.center(), Modifiers::default());
    draw_frame(&mut window);
    window.simulate_keystrokes("f2");
    draw_frame(&mut window);
    assert!(
        explorer
            .read_with(cx, |view, _| view.explorer_inline_edit_input())
            .is_some(),
        "F2 必须经目录动作打开内联重命名"
    );
}

/// 目录读取在途显示行内加载占位；就绪后回到空态。
#[gpui::test]
fn explorer_reading_shows_loading_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    assert!(
        window.debug_bounds("explorer-empty").is_some(),
        "空目录就绪后显示空态"
    );

    explorer.update(cx, |view, _| view.explorer_set_reading_for_test(true));
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-loading").is_some(),
        "读取中必须显示加载占位"
    );
    assert!(
        window.debug_bounds("explorer-empty").is_none(),
        "读取中不得冒充空目录"
    );

    explorer.update(cx, |view, _| view.explorer_set_reading_for_test(false));
    draw_frame(&mut window);
    assert!(window.debug_bounds("explorer-empty").is_some());
    assert!(window.debug_bounds("explorer-loading").is_none());
}

/// 复制路径成功后侧栏显示就地确认，并按固定时限消失。
#[gpui::test]
fn explorer_copy_path_shows_and_expires_confirmation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("note.txt"), "body\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    let row = window
        .debug_bounds("explorer-row-note.txt")
        .expect("文件行必须渲染");
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    // 受限高度下菜单内部滚动，底部动作必须可达。
    let menu = window
        .debug_bounds("explorer-menu")
        .expect("行菜单必须渲染");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    draw_frame(&mut window);
    let copy_path = window
        .debug_bounds("explorer-menu-copy-path")
        .expect("行菜单必须提供复制路径");
    window.simulate_click(copy_path.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-copy-feedback").is_some(),
        "复制路径成功后必须显示确认"
    );
    window
        .executor()
        .advance_clock(crate::gpui_terminal::copy_feedback::COPY_FEEDBACK_TTL);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-copy-feedback").is_none(),
        "确认必须按时消失"
    );
}

/// 复制绝对路径输出 Windows 原生分隔符；复制相对路径输出正斜杠根相对文本。
#[gpui::test]
fn explorer_copy_paths_use_native_absolute_and_slash_relative(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let docs = temp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("deep.txt"), "body\n").unwrap();
    let expected_absolute = CanonicalPath::new(dunce::canonicalize(docs.join("deep.txt")).unwrap())
        .unwrap()
        .as_path()
        .to_string_lossy()
        .into_owned();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    click_visible(&mut window, "explorer-row-docs");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        wait_explorer(&mut window);
        if window.debug_bounds("explorer-row-docs/deep.txt").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "目录展开后必须显示深层文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    open_row_menu(&mut window, "explorer-row-docs/deep.txt");
    click_visible(&mut window, "explorer-menu-copy-absolute-path");
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some(expected_absolute.as_str()));

    open_row_menu(&mut window, "explorer-row-docs/deep.txt");
    let menu = window
        .debug_bounds("explorer-menu")
        .expect("行菜单必须渲染");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    draw_frame(&mut window);
    click_visible(&mut window, "explorer-menu-copy-path");
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("docs/deep.txt"));
}

/// 空目录必须渲染 typed 空态，而不是留下一片无说明的空白。
#[gpui::test]
fn explorer_empty_directory_renders_typed_empty_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    assert!(
        window.debug_bounds("explorer-empty").is_some(),
        "空目录必须显示空态"
    );
}

/// 无就绪根必须显示 typed 空态与去导航／刷新动作，不得渲染空 div。
#[gpui::test]
fn explorer_no_ready_root_offers_navigation_and_refresh(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("root-probe");
    std::fs::create_dir_all(&project).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    std::fs::remove_dir_all(&project).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.refresh_navigation_runtime(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("explorer-no-ready-root").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "根失效后必须显示无就绪根空态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("explorer-no-ready-root-nav").is_some(),
        "空态必须提供去导航入口"
    );
    assert!(
        window
            .debug_bounds("explorer-no-ready-root-refresh")
            .is_some(),
        "空态必须提供刷新入口"
    );

    let nav = window.debug_bounds("explorer-no-ready-root-nav").unwrap();
    window.simulate_click(nav.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-panel").is_some(),
        "去导航入口必须打开导航视图"
    );
}

/// 根读取失败时同样显示带动作的统一空态，而不是一行错误文本。
#[gpui::test]
fn explorer_root_read_failure_renders_actionable_empty_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("root-error");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("note.txt"), "body").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    std::fs::remove_dir_all(&project).unwrap();
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| view.explorer_refresh_selected(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("explorer-no-ready-root").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "根读取失败必须显示可行动空态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("explorer-no-ready-root-nav").is_some(),
        "根读取失败必须提供去导航动作"
    );
    assert!(
        window
            .debug_bounds("explorer-no-ready-root-refresh")
            .is_some(),
        "根读取失败必须提供刷新动作"
    );
}
