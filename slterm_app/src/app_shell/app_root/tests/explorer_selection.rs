//! Explorer 多选口径、键盘可用态与通知测试。

use super::explorer::{click_visible, open_explorer, open_row_menu, wait_explorer};
use super::*;

fn clear_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

fn poll_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
}

fn has_notice(root: &Entity<AppRoot>, cx: &TestAppContext, message: crate::i18n::Message) -> bool {
    let expected = cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    });
    root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .any(|notice| notice.text == expected)
    })
}

fn wait_for_opened_document(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    path: &CanonicalPath,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(window);
        if root.read_with(cx, |root, _| {
            root.snapshot()
                .documents()
                .any(|(_, location)| location.canonical_path() == path)
        }) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "文档未打开: {path:?}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Ctrl 单选 1 项仍按单选处理：当前行属于集合，F2/Enter/菜单均可用。
#[gpui::test]
fn explorer_ctrl_single_selection_uses_single_target_semantics(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("a.txt"), "a\n").unwrap();
    std::fs::write(project_root.join("b.txt"), "b\n").unwrap();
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

    let a_bounds = window.debug_bounds("explorer-row-a.txt").unwrap().center();
    window.simulate_click(a_bounds, Modifiers::default());
    let b_bounds = window.debug_bounds("explorer-row-b.txt").unwrap().center();
    window.simulate_click(
        b_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert_eq!(selection.len(), 1, "Ctrl 单选只保留 1 个成员");
        assert!(selection.contains(&b));
        assert_eq!(view.explorer_selected(), Some(&b), "当前行必须属于集合");
    });

    window.simulate_keystrokes("f2");
    draw_frame(&mut window);
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_inline_edit_input().is_some()),
        "Ctrl 单选 1 项时 F2 必须进入重命名"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    open_row_menu(&mut window, "explorer-row-b.txt");
    for selector in [
        "explorer-menu-open-reason",
        "explorer-menu-open-terminal-reason",
        "explorer-menu-rename-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "Ctrl 单选 1 项不得按多选禁用: {selector}"
        );
    }
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    window.simulate_keystrokes("enter");
    wait_for_opened_document(&root, &mut window, cx, &b);
}

/// Ctrl+A 仅 1 个可见行时仍按单选处理。
#[gpui::test]
fn explorer_select_all_with_single_visible_row_stays_single(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("solo.txt"), "solo\n").unwrap();
    let solo =
        CanonicalPath::new(dunce::canonicalize(project_root.join("solo.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    window.simulate_keystrokes("ctrl-a");
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_multi_selection().unwrap().len(), 1);
        assert_eq!(view.explorer_selected(), Some(&solo));
    });
    window.simulate_keystrokes("enter");
    wait_for_opened_document(&root, &mut window, cx, &solo);
}

/// 多选态动作整集排序去重；单目标键盘与右键动作禁用并显示/投递原因。
#[gpui::test]
fn explorer_multi_selection_invariants_and_keyboard_guards(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(docs.join(name), format!("{name}\n")).unwrap();
    }
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let docs_path = canonical(docs.clone());
    let root_path = canonical(project_root.clone());
    let a = canonical(docs.join("a.txt"));
    let b = canonical(docs.join("b.txt"));
    let c = canonical(docs.join("c.txt"));
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    click_visible(&mut window, "explorer-row-docs");
    wait_explorer(&mut window);

    click_visible(&mut window, "explorer-row-docs/a.txt");
    let b_bounds = window
        .debug_bounds("explorer-row-docs/b.txt")
        .unwrap()
        .center();
    window.simulate_click(
        b_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    let c_bounds = window
        .debug_bounds("explorer-row-docs/c.txt")
        .unwrap()
        .center();
    window.simulate_click(
        c_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert_eq!(selection.len(), 2, "进入多选态: {selection:?}");
        assert!(selection.contains(&b) && selection.contains(&c));
        assert_eq!(view.explorer_selected(), Some(&c), "当前行必须属于集合");
    });

    open_row_menu(&mut window, "explorer-row-docs/b.txt");
    for selector in [
        "explorer-menu-open-reason",
        "explorer-menu-open-terminal-reason",
        "explorer-menu-rename-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "多选命中项必须禁用并显示原因: {selector}"
        );
    }
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert!(selection.contains(&b) && selection.contains(&c));
        assert_eq!(view.explorer_selected(), Some(&b), "右键集合内行设为当前行");
    });

    // 禁用菜单项点击不得触发打开。
    let open = window.debug_bounds("explorer-menu-open").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        0,
        "禁用菜单项不得打开文档"
    );
    if window.debug_bounds("explorer-menu").is_some() {
        window.simulate_keystrokes("escape");
        draw_frame(&mut window);
    }

    clear_notices(&root, cx);
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    draw_frame(&mut window);
    assert_eq!(root.read_with(cx, |root, _| root.documents.len()), 0);
    poll_notices(&root, cx);
    assert!(
        has_notice(&root, cx, crate::i18n::Message::ExplorerMenuDisabled),
        "多选 Enter 必须投递通用不可用提示"
    );

    clear_notices(&root, cx);
    window.simulate_keystrokes("f2");
    draw_frame(&mut window);
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_inline_edit_input().is_none()),
        "多选 F2 不得进入行内输入"
    );
    poll_notices(&root, cx);
    assert!(
        has_notice(&root, cx, crate::i18n::Message::ExplorerMenuDisabled),
        "多选 F2 必须投递通用不可用提示"
    );

    clear_notices(&root, cx);
    window.simulate_keystrokes("delete");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-delete-dialog").is_some(),
        "多选 Delete 必须打开统一确认面"
    );
    let mut expected_targets = vec![b.clone(), c.clone()];
    expected_targets.sort();
    let actual_targets = root.read_with(cx, |root, _| {
        root.explorer_delete_confirm
            .as_ref()
            .map(|confirm| confirm.targets.clone())
    });
    assert_eq!(
        actual_targets,
        Some(expected_targets),
        "多选删除目标必须为完整集合按路径排序"
    );
    click_visible(&mut window, "explorer-delete-cancel");
    draw_frame(&mut window);
    let focus = explorer.read_with(cx, |view, _| view.focus_handle.clone().unwrap());
    window.update(|window, cx| focus.focus(window, cx));
    draw_frame(&mut window);

    window.simulate_keystrokes("ctrl-c");
    draw_frame(&mut window);
    let target = slterm_sidebar::PasteTarget {
        root: slterm_sidebar::FileTreeRoot::Project(project_id(PROJECT_A)),
        directory: root_path.clone(),
    };
    let mut expected = vec![b.clone(), c.clone()];
    expected.sort();
    let sources = root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+C 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Copy);
        clipboard
            .plan_paste(target.clone())
            .items
            .into_iter()
            .map(|item| item.source.path)
            .collect::<Vec<_>>()
    });
    assert_eq!(sources, expected, "多选复制目标必须排序去重");

    window.simulate_keystrokes("ctrl-x");
    draw_frame(&mut window);
    let sources = root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+X 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Cut);
        clipboard
            .plan_paste(target)
            .items
            .into_iter()
            .map(|item| item.source.path)
            .collect::<Vec<_>>()
    });
    assert_eq!(sources, expected, "多选剪切目标必须排序去重");

    // 移除集合成员后只剩 1 项：当前行必须属于剩余集合。
    let c_bounds = window
        .debug_bounds("explorer-row-docs/c.txt")
        .unwrap()
        .center();
    window.simulate_click(
        c_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert_eq!(selection.len(), 1);
        assert!(selection.contains(&b), "剩余集合必须保留 b");
        assert_eq!(view.explorer_selected(), Some(&b), "当前行必须属于剩余集合");
    });

    // 移除到 0 项：当前行保持被点行并回到单选态。
    let b_bounds = window
        .debug_bounds("explorer-row-docs/b.txt")
        .unwrap()
        .center();
    window.simulate_click(
        b_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert!(view.explorer_multi_selection().unwrap().is_empty());
        assert_eq!(view.explorer_selected(), Some(&b));
    });

    // 重新建立两项多选后右键集合外行：收敛为单选。
    let a_bounds = window
        .debug_bounds("explorer-row-docs/a.txt")
        .unwrap()
        .center();
    window.simulate_click(a_bounds, Modifiers::default());
    window.simulate_click(
        a_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    let b_bounds = window
        .debug_bounds("explorer-row-docs/b.txt")
        .unwrap()
        .center();
    window.simulate_click(
        b_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    open_row_menu(&mut window, "explorer-row-docs/a.txt");
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_multi_selection().unwrap().len(), 2);
    });
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    open_row_menu(&mut window, "explorer-row-docs/c.txt");
    explorer.read_with(cx, |view, _| {
        assert!(
            view.explorer_multi_selection().unwrap().is_empty(),
            "右键集合外行必须清空多选"
        );
        assert_eq!(view.explorer_selected(), Some(&c));
    });
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    let _ = (a, docs_path);
}

/// 忙碌时 Explorer 键盘动作阻断并投递忙碌提示，不产生输入框、剪贴板或确认面。
#[gpui::test]
fn explorer_busy_keyboard_actions_notify_and_do_nothing(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::write(project_root.join("a.txt"), "a\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    click_visible(&mut window, "explorer-row-a.txt");
    // 先恢复焦点再验证快捷键阻断。
    let focus = explorer.read_with(cx, |view, _| view.focus_handle.clone().unwrap());
    window.update(|window, cx| focus.focus(window, cx));
    draw_frame(&mut window);
    root.update(cx, |root, cx| {
        root.tasks
            .register(
                TaskId::ExplorerFileOperation,
                CancellationToken::new(),
                cx.spawn(async move |_, _| {}),
            )
            .unwrap();
    });

    for (keystrokes, check) in [
        ("f2", 0_u8),
        ("delete", 1),
        ("ctrl-c", 2),
        ("ctrl-x", 2),
        ("ctrl-v", 2),
    ] {
        clear_notices(&root, cx);
        window.simulate_keystrokes(keystrokes);
        draw_frame(&mut window);
        poll_notices(&root, cx);
        assert!(
            has_notice(&root, cx, crate::i18n::Message::SidebarFileOperationBusy),
            "{keystrokes} 忙碌阻断必须投递忙碌提示"
        );
        match check {
            0 => assert!(
                explorer.read_with(cx, |view, _| view.explorer_inline_edit_input().is_none()),
                "忙碌时 F2 不得进入输入框"
            ),
            1 => assert!(
                window.debug_bounds("explorer-delete-dialog").is_none(),
                "忙碌时 Delete 不得打开确认面"
            ),
            _ => {}
        }
    }
    assert!(
        root.read_with(cx, |root, _| root.file_clipboard.is_none()),
        "忙碌时复制/剪切不得修改剪贴板"
    );
    assert!(
        window.debug_bounds("explorer-paste-dialog").is_none(),
        "忙碌时粘贴不得打开冲突面"
    );
}

/// 树折叠导致成员不可见后裁剪多选并同步当前行。
#[gpui::test]
fn explorer_pruned_multi_selection_syncs_current_row(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let docs = project_root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("a.txt"), "a\n").unwrap();
    std::fs::write(docs.join("b.txt"), "b\n").unwrap();
    std::fs::write(project_root.join("other.txt"), "other\n").unwrap();
    let canonical =
        |path: std::path::PathBuf| CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap();
    let docs_path = canonical(docs.clone());
    let a = canonical(docs.join("a.txt"));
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
    click_visible(&mut window, "explorer-row-docs");
    wait_explorer(&mut window);

    click_visible(&mut window, "explorer-row-docs/a.txt");
    let a_bounds = window
        .debug_bounds("explorer-row-docs/a.txt")
        .unwrap()
        .center();
    window.simulate_click(
        a_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    let other_bounds = window
        .debug_bounds("explorer-row-other.txt")
        .unwrap()
        .center();
    window.simulate_click(
        other_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    open_row_menu(&mut window, "explorer-row-docs/a.txt");
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert!(selection.contains(&a) && selection.contains(&other));
        assert_eq!(view.explorer_selected(), Some(&a));
    });

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_toggle_directory_at(&docs_path, cx);
        });
    });
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        let selection = view.explorer_multi_selection().unwrap();
        assert_eq!(
            selection.len(),
            1,
            "折叠后不可见成员必须裁剪: {selection:?}"
        );
        assert!(selection.contains(&other));
        assert_eq!(
            view.explorer_selected(),
            Some(&other),
            "裁剪后当前行必须同步到剩余成员"
        );
    });
}

/// 两棵树的行多选底色必须复用同一多选态判定，单选 1 项不得走多选填充。
#[test]
fn file_tree_renderers_use_single_multi_selection_predicate() {
    for (name, source) in [
        ("explorer/render.rs", include_str!("../explorer/render.rs")),
        (
            "agent_files_render.rs",
            include_str!("../agent_files_render.rs"),
        ),
    ] {
        assert!(
            source.contains("row_is_multi(&multi_selection"),
            "{name} 未复用统一行多选判定"
        );
        assert!(
            !source.contains("let multi = multi_selection.contains"),
            "{name} 仍按裸集合包含关系绘多选底色"
        );
    }
}

/// 非根目录新建前清空多选并选中目标目录，保证当前行属于多选集合。
#[gpui::test]
fn explorer_inline_create_in_subdirectory_clears_multi_selection_and_selects_directory(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let sub = project_root.join("docs");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(project_root.join("a.txt"), "a\n").unwrap();
    std::fs::write(project_root.join("b.txt"), "b\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    click_visible(&mut window, "explorer-row-a.txt");
    draw_frame(&mut window);
    let a_bounds = window.debug_bounds("explorer-row-a.txt").unwrap().center();
    window.simulate_click(
        a_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    let b_bounds = window.debug_bounds("explorer-row-b.txt").unwrap().center();
    window.simulate_click(
        b_bounds,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert_eq!(view.explorer_multi_selection().unwrap().len(), 2);
    });

    let sub_canonical = CanonicalPath::new(dunce::canonicalize(&sub).unwrap()).unwrap();
    window.update(|window, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_begin_inline_create(sub_canonical.clone(), false, window, cx);
        });
    });
    draw_frame(&mut window);
    explorer.read_with(cx, |view, _| {
        assert!(
            view.explorer_multi_selection()
                .is_some_and(|selection| selection.is_empty()),
            "新建目标为子目录时必须清空多选集合"
        );
        assert_eq!(
            view.explorer_selected(),
            Some(&sub_canonical),
            "新建目标子目录必须成为当前行"
        );
        assert!(
            view.explorer_inline_edit_input().is_some(),
            "内联新建输入必须出现"
        );
    });
}
