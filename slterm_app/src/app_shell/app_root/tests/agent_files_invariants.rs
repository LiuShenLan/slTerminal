//! Agent 文件树隐式不变量回归：选择闭包、归属、授权代次、队列裁剪与按根状态。

use std::collections::BTreeSet;

use gpui::Modifiers;
use slterm_path::CanonicalPath;
use slterm_sidebar::DirectoryStatus;
use slterm_workspace::SideViewId;

use super::agent_files_ops::{
    click, custom_root, draw, open_agent_files_view, right_click, wait_for_bounds, wait_for_row,
};
use super::*;
use crate::app_shell::app_root::agent_files::AgentFilesInputKind;

fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn canonical(path: std::path::PathBuf) -> CanonicalPath {
    CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap()
}

fn ctrl_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 Ctrl 点击目标: {selector}"));
    window.simulate_click(
        bounds.center(),
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw(window);
}

fn poll_notice(
    root: &Entity<AppRoot>,
    cx: &mut TestAppContext,
    message: crate::i18n::Message,
) -> bool {
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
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

fn wait_for<F: FnMut(&Entity<AppRoot>, &mut VisualTestContext, &mut TestAppContext) -> bool>(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &mut TestAppContext,
    label: &str,
    mut predicate: F,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        cx.run_until_parked();
        if predicate(root, window, cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待超时: {label}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 行内新建遇到非法名称时保留草稿并提示，合法名称才关闭输入并写盘。
#[gpui::test]
fn agent_files_invalid_inline_name_preserves_draft_and_notice(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("invalid-name-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(41, "InvalidName", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "box");
    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-new-file");
    let input = view
        .read_with(cx, |view, _| view.agent_files_menu_input_for_test())
        .expect("新建必须进入行内输入");

    for invalid in ["bad:name", "CON", "trail.", "a?"] {
        window.update(|window, cx| {
            input.update(cx, |state, cx| state.set_value(invalid, window, cx));
        });
        window.simulate_keystrokes("enter");
        draw(&mut window);
        assert_eq!(
            input.read_with(cx, |state, _| state.value().to_string()),
            invalid,
            "非法名称必须保留草稿: {invalid}"
        );
        assert!(
            view.read_with(cx, |view, _| view
                .agent_files_menu_input_for_test()
                .is_some()),
            "非法名称不得关闭输入态: {invalid}"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.agent_files_notice_for_test()),
            Some(crate::i18n::Message::SidebarAgentInvalidName),
            "非法名称必须给专属提示: {invalid}"
        );
        assert_eq!(
            std::fs::read_dir(agent_dir.join("box")).unwrap().count(),
            0,
            "非法名称不得产生任何条目: {invalid}"
        );
    }

    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("good.txt", window, cx));
    });
    window.simulate_keystrokes("enter");
    wait_for_row(&mut window, 0, "good.txt");
    assert!(agent_dir.join("box/good.txt").exists());
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "合法名称提交后退出输入态"
    );
}

/// 跨根多选复制相对/绝对路径按各目标自身根计算，不静默丢弃目标。
#[gpui::test]
fn agent_files_cross_root_multi_copy_paths_cover_all_targets(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("multi-alpha");
    let beta_dir = temp.path().join("multi-beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::write(alpha_dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(beta_dir.join("b.txt"), "b\n").unwrap();
    let alpha = custom_root(42, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(43, "Beta", &beta_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let row_b = wait_for_row(&mut window, 1, "b.txt");
    ctrl_click(
        &mut window,
        selector(format!("agent-files-row-0-{row_a}-a.txt")),
    );
    ctrl_click(
        &mut window,
        selector(format!("agent-files-row-1-{row_b}-b.txt")),
    );

    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{row_a}-a.txt")),
    );
    click(&mut window, "agent-files-menu-copy-relative-path");
    let relative = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("相对路径必须写入剪贴板");
    let mut lines = relative.lines().collect::<Vec<_>>();
    lines.sort();
    assert_eq!(lines, ["a.txt", "b.txt"], "跨根目标不得被丢弃: {relative}");

    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{row_a}-a.txt")),
    );
    click(&mut window, "agent-files-menu-copy-path");
    let absolute = window
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("绝对路径必须写入剪贴板");
    let expected_a = canonical(alpha_dir.join("a.txt"))
        .as_path()
        .to_string_lossy()
        .into_owned();
    let expected_b = canonical(beta_dir.join("b.txt"))
        .as_path()
        .to_string_lossy()
        .into_owned();
    let mut lines = absolute.lines().collect::<Vec<_>>();
    lines.sort();
    let mut expected = vec![expected_a.as_str(), expected_b.as_str()];
    expected.sort();
    assert_eq!(lines, expected, "跨根绝对路径必须逐行覆盖: {absolute}");
}

/// 根级错误/截断事实按根保持：无关根读取成功不得清除，目标根重读成功才清除。
#[gpui::test]
fn agent_files_root_health_is_isolated_per_root(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("health-alpha");
    let beta_dir = temp.path().join("health-beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::write(beta_dir.join("b.txt"), "b\n").unwrap();
    let alpha = custom_root(44, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(45, "Beta", &beta_dir, true, false);
    let alpha_id = alpha.id();
    let beta_id = beta.id();
    let alpha_path = canonical(alpha_dir.clone());
    let beta_path = canonical(beta_dir.clone());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 1, "b.txt");

    // 根 A 目录被移除后刷新失败；根 B 正常。
    std::fs::remove_dir_all(&alpha_dir).unwrap();
    window.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_refresh_paths(std::slice::from_ref(&alpha_path), cx);
        });
    });
    wait_for(&root, &mut window, cx, "root A error", |_, _, cx| {
        let view = root.read_with(cx, |root, _| {
            root.side_views
                .instance(SideViewId::AgentFiles)
                .cloned()
                .unwrap()
        });
        view.read_with(cx, |view, _| {
            view.agent_files_root_error_for_test(alpha_id)
                && !view.agent_files_root_error_for_test(beta_id)
        })
    });
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-root-error-0").is_some(),
        "失败根必须渲染行级错误标识"
    );

    // 注入截断事实后让根 B 成功重读，根 A 的错误/截断必须保持。
    window.update(|_, cx| {
        view.update(cx, |view, _| {
            view.agent_files_mark_truncated_for_test(alpha_id, true);
        });
    });
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-truncated").is_some());
    window.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_refresh_paths(std::slice::from_ref(&beta_path), cx);
        });
    });
    wait_for(&root, &mut window, cx, "root B reload", |_, _, cx| {
        let view = root.read_with(cx, |root, _| {
            root.side_views
                .instance(SideViewId::AgentFiles)
                .cloned()
                .unwrap()
        });
        view.read_with(cx, |view, _| {
            view.agent_files_path_status_for_test(beta_id, &beta_path)
                == Some(DirectoryStatus::Loaded)
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.agent_files_root_error_for_test(alpha_id));
        assert!(view.agent_files_truncated_for_test());
        assert!(!view.agent_files_root_error_for_test(beta_id));
    });
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-root-error-0").is_some());
    assert!(window.debug_bounds("agent-files-truncated").is_some());

    // 根 A 恢复并重读成功：错误与截断清除。
    std::fs::create_dir_all(alpha_dir.join("fresh")).unwrap();
    std::fs::write(alpha_dir.join("fresh/new.txt"), "new\n").unwrap();
    window.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_refresh_paths(std::slice::from_ref(&alpha_path), cx);
        });
    });
    wait_for(&root, &mut window, cx, "root A recover", |_, _, cx| {
        let view = root.read_with(cx, |root, _| {
            root.side_views
                .instance(SideViewId::AgentFiles)
                .cloned()
                .unwrap()
        });
        view.read_with(cx, |view, _| {
            !view.agent_files_root_error_for_test(alpha_id)
                && !view.agent_files_truncated_for_test()
        })
    });
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-root-error-0").is_none());
    assert!(window.debug_bounds("agent-files-truncated").is_none());
}

/// 过滤后空白区菜单指向可见根；隐藏根不得进入行内输入；根目标禁用新建/粘贴。
#[gpui::test]
fn agent_files_filtered_blank_menu_targets_visible_root_and_disables_create(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("blank-alpha");
    let beta_dir = temp.path().join("blank-beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    let alpha = custom_root(46, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(47, "Beta", &beta_dir, true, false);
    let alpha_id = alpha.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let alpha_path = canonical(alpha_dir.clone());
    let beta_path = canonical(beta_dir.clone());

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("Beta", cx));
    });
    draw(&mut window);
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_open_blank_menu(gpui::point(gpui::px(8.0), gpui::px(8.0)), window, cx);
        });
    });
    draw(&mut window);
    assert_eq!(
        view.read_with(cx, |view, _| view.agent_files_selected_path_for_test()),
        Some(beta_path),
        "空白区菜单必须锚定过滤可见的 Beta 根"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-new-file-reason")
            .is_some()
            && window
                .debug_bounds("agent-files-menu-paste-reason")
                .is_some(),
        "根目标必须禁用新建/粘贴并说明原因"
    );
    click(&mut window, "agent-files-menu-new-file");
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "根目标不得进入新建输入态"
    );

    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_begin_inline_input(
                AgentFilesInputKind::NewFile,
                alpha_id,
                alpha_path,
                None,
                window,
                cx,
            );
        });
    });
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "过滤隐藏根不得创建不可见行内输入"
    );
}

/// 嵌套自定义根路径归属更深的根；可见路径不重复且点击落到正确树模型。
#[gpui::test]
fn nested_agent_root_paths_belong_to_deepest_root_without_duplicates(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let outer_dir = temp.path().join("nested-outer");
    let inner_dir = outer_dir.join("inner");
    std::fs::create_dir_all(&inner_dir).unwrap();
    std::fs::write(outer_dir.join("outer.txt"), "outer\n").unwrap();
    std::fs::write(inner_dir.join("nested.txt"), "nested\n").unwrap();
    let outer = custom_root(48, "Outer", &outer_dir, true, false);
    let inner = custom_root(49, "Inner", &inner_dir, true, false);
    let inner_id = inner.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![outer, inner]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let inner_index = wait_for_bounds_root_index(&view, &mut window, cx, inner_id);
    let row = wait_for_row(&mut window, inner_index, "nested.txt");
    draw(&mut window);
    let visible = view.read_with(cx, |view, _| view.agent_files_visible_paths_for_test());
    let unique = visible.iter().cloned().collect::<BTreeSet<_>>();
    assert_eq!(
        visible.len(),
        unique.len(),
        "嵌套根可见路径必须唯一，不得跨根重复"
    );
    assert!(
        !view
            .read_with(cx, |view, _| view.agent_files_visible_paths_for_test())
            .contains(&canonical(inner_dir.clone())),
        "祖先根不得重复拥有被嵌套根覆盖的路径"
    );

    // 展开祖先根中的嵌套目录也不得重复渲染嵌套根路径。
    let outer_index = if inner_index == 0 { 1 } else { 0 };
    if let Some(bounds) =
        window.debug_bounds(selector(format!("agent-files-row-{outer_index}-0-inner")))
    {
        window.simulate_click(bounds.center(), Modifiers::default());
        draw(&mut window);
    }
    click(
        &mut window,
        selector(format!("agent-files-row-{inner_index}-{row}-nested.txt")),
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.agent_files_selected_text_for_test()),
        Some("nested.txt".to_owned()),
        "Inner 根行必须以 Inner 为相对路径基准选中"
    );
    let nested = canonical(inner_dir.join("nested.txt"));
    view.read_with(cx, |view, cx| {
        let context = view
            .agent_files_action_context_for(inner_id, nested, cx)
            .expect("嵌套根行必须进入动作上下文");
        assert!(context.write_allowed);
    });
}

fn wait_for_bounds_root_index(
    view: &Entity<super::super::side_view::SideView>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    root_id: slterm_settings::AgentRootId,
) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        let ids = view.read_with(cx, |view, _| view.agent_files_root_ids_for_test());
        if let Some(index) = ids.iter().position(|id| *id == root_id)
            && window
                .debug_bounds(selector(format!("agent-files-root-{index}")))
                .is_some()
        {
            return index;
        }
        assert!(std::time::Instant::now() < deadline, "等待嵌套根渲染超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 仅右键改变当前行也标记 dirty，检查点必须持久化新当前行。
#[gpui::test]
fn agent_files_menu_selection_marks_dirty_and_checkpoints(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("dirty-root");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("a.txt"), "a\n").unwrap();
    std::fs::write(agent_dir.join("b.txt"), "b\n").unwrap();
    let custom = custom_root(50, "Dirty", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let row_b = wait_for_row(&mut window, 0, "b.txt");
    click(
        &mut window,
        selector(format!("agent-files-row-0-{row_a}-a.txt")),
    );
    window.update(|_, cx| {
        view.update(cx, |view, _| view.checkpoint_agent_files_state());
    });
    let slterm_sidebar::SideViewState::AgentFiles(state) =
        &view.read_with(cx, |view, _| view.state.clone())
    else {
        panic!("必须是 AgentFiles 状态");
    };
    assert_eq!(
        state
            .current_row()
            .and_then(|(_, path)| path.map(|p| p.as_str().to_owned())),
        Some("a.txt".to_owned()),
        "首次检查点必须写入当前行"
    );

    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{row_b}-b.txt")),
    );
    window.update(|_, cx| {
        view.update(cx, |view, _| view.checkpoint_agent_files_state());
    });
    let slterm_sidebar::SideViewState::AgentFiles(state) =
        &view.read_with(cx, |view, _| view.state.clone())
    else {
        panic!("必须是 AgentFiles 状态");
    };
    assert_eq!(
        state
            .current_row()
            .and_then(|(_, path)| path.map(|p| p.as_str().to_owned())),
        Some("b.txt".to_owned()),
        "仅右键改变当前行后检查点必须写出"
    );
}

/// 根删除或改路径后已打开文档只读态热刷新；新根下文档可写，删除后变只读。
#[gpui::test]
fn agent_root_removal_and_path_change_hot_refresh_open_document_read_only(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("hot-project");
    let first_dir = temp.path().join("hot-first");
    let second_dir = temp.path().join("hot-second");
    for dir in [&project_root, &first_dir, &second_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(first_dir.join("one.txt"), "one\n").unwrap();
    std::fs::write(second_dir.join("two.txt"), "two\n").unwrap();
    let first_file = canonical(first_dir.join("one.txt"));
    let second_file = canonical(second_dir.join("two.txt"));
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let custom = custom_root(51, "Hot", &first_dir, true, false);
    let root_id = custom.id();
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom.clone()]);
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_agent_files_open(first_file.clone(), window, cx);
        });
    });
    let doc_one = wait_for_document(&root, &mut window, cx, &first_file);
    assert!(!root.read_with(cx, |root, _| {
        root.documents.session(doc_one).unwrap().is_read_only()
    }));

    // 改路径：旧路径文档失去写能力，立即只读。
    let changed = custom
        .with_path(root_id, second_dir.to_string_lossy().into_owned())
        .unwrap()
        .with_capabilities(slterm_settings::AgentRootCapabilities {
            write: true,
            terminal: false,
        });
    apply_custom_roots(&root, cx, vec![changed]);
    assert!(
        root.read_with(cx, |root, _| root
            .documents
            .session(doc_one)
            .unwrap()
            .is_read_only()),
        "改路径后旧文档必须热刷新为只读"
    );

    // 新路径下文档可写；删除根后立即只读。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_agent_files_open(second_file.clone(), window, cx);
        });
    });
    let doc_two = wait_for_document(&root, &mut window, cx, &second_file);
    assert!(
        !root.read_with(cx, |root, _| root
            .documents
            .session(doc_two)
            .unwrap()
            .is_read_only()),
        "新路径根下的文档必须可写"
    );
    apply_custom_roots(&root, cx, Vec::new());
    assert!(
        root.read_with(cx, |root, _| root
            .documents
            .session(doc_two)
            .unwrap()
            .is_read_only()),
        "删除根后已打开文档必须热刷新为只读"
    );
}

fn wait_for_document(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    path: &CanonicalPath,
) -> slterm_document::DocumentId {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        cx.run_until_parked();
        let found = root.read_with(cx, |root, _| {
            root.snapshot()
                .documents()
                .find(|(_, location)| location.canonical_path() == path)
                .map(|(id, _)| id)
        });
        if let Some(id) = found {
            return id;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待文档打开超时: {path:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn apply_custom_roots(
    root: &Entity<AppRoot>,
    cx: &mut TestAppContext,
    roots: Vec<slterm_settings::AgentRoot>,
) {
    let (dirs, builtin_writes) = root.read_with(cx, |root, _| {
        (
            root.agent_global_dirs.clone().unwrap_or_default(),
            root.builtin_agent_root_writes.clone(),
        )
    });
    let (registry, unresolved, missing) =
        crate::agent_root_service::build_agent_root_registry_with_capabilities(
            &dirs,
            &roots,
            &builtin_writes,
        );
    root.update(cx, |root, cx| {
        root.apply_custom_agent_root_change(dirs, roots, registry, missing, unresolved, cx);
    });
}

/// 过滤/折叠裁剪待处理读取并复位节点状态；恢复可见后同目录可重新读取。
#[gpui::test]
fn agent_files_filter_and_collapse_prune_pending_reads_and_requeue(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("queue-alpha");
    let beta_dir = temp.path().join("queue-beta");
    std::fs::create_dir_all(alpha_dir.join("alpha-sub")).unwrap();
    std::fs::create_dir_all(beta_dir.join("sub")).unwrap();
    std::fs::create_dir_all(beta_dir.join("sub2")).unwrap();
    std::fs::write(beta_dir.join("sub/inside.txt"), "inside\n").unwrap();
    std::fs::write(beta_dir.join("sub2/inside2.txt"), "inside2\n").unwrap();
    let alpha = custom_root(52, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(53, "Beta", &beta_dir, true, false);
    let beta_id = beta.id();
    let alpha_id = alpha.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 1, "sub");

    let sub_path = canonical(beta_dir.join("sub"));
    window.update(|_, cx| {
        view.update(cx, |view, _| {
            view.agent_files_prime_pending_for_test(beta_id, &sub_path);
        });
    });
    assert_eq!(
        view.read_with(cx, |view, _| view
            .agent_files_path_status_for_test(beta_id, &sub_path)),
        Some(DirectoryStatus::Loading)
    );

    // 过滤隐藏 Beta：待读被裁剪且节点复位，不继续读取。
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("Alpha", cx));
    });
    draw(&mut window);
    assert_eq!(
        view.read_with(cx, |view, _| view
            .agent_files_path_status_for_test(beta_id, &sub_path)),
        Some(DirectoryStatus::NotRequested),
        "被过滤裁剪的读取必须复位节点状态"
    );
    assert!(
        window.debug_bounds("agent-files-row-1-0-sub").is_none(),
        "隐藏根不得渲染行"
    );

    // 清除过滤：展开目录重新入队并真实加载。
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("", cx));
    });
    wait_for_row(&mut window, 1, "inside.txt");
    assert_eq!(
        view.read_with(cx, |view, _| view
            .agent_files_path_status_for_test(beta_id, &sub_path)),
        Some(DirectoryStatus::Loaded)
    );

    // 折叠根裁剪第二个待读目录；重新展开后恢复加载。
    let sub2_path = canonical(beta_dir.join("sub2"));
    wait_for_row(&mut window, 1, "sub2");
    window.update(|_, cx| {
        view.update(cx, |view, _| {
            view.agent_files_prime_pending_for_test(beta_id, &sub2_path);
        });
    });
    assert_eq!(
        view.read_with(cx, |view, _| view
            .agent_files_path_status_for_test(beta_id, &sub2_path)),
        Some(DirectoryStatus::Loading)
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_toggle_root(beta_id, cx));
    });
    draw(&mut window);
    assert_eq!(
        view.read_with(cx, |view, _| view
            .agent_files_path_status_for_test(beta_id, &sub2_path)),
        Some(DirectoryStatus::NotRequested),
        "根折叠裁剪的读取必须复位节点状态"
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_toggle_root(beta_id, cx));
    });
    wait_for_row(&mut window, 1, "inside2.txt");

    // Alpha 根折叠后不得留下陈旧选中/多选。
    let alpha_sub = canonical(alpha_dir.join("alpha-sub"));
    wait_for_row(&mut window, 0, "alpha-sub");
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_toggle_multi(&alpha_sub, cx);
        });
    });
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_toggle_root(alpha_id, cx);
        });
    });
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_multi_selection_is_empty_for_test()),
        "根折叠后多选必须裁剪"
    );
}

/// 根节点激活只切换 root.expanded，不把树根节点 collapse 成不可重读。
#[gpui::test]
fn agent_files_root_activation_keeps_tree_root_requestable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("root-activate");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("a.txt"), "a\n").unwrap();
    let custom = custom_root(54, "Activate", &agent_dir, true, false);
    let root_id = custom.id();
    let root_path = canonical(agent_dir.clone());
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "a.txt");

    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_activate_path(&root_path, cx);
        });
    });
    assert!(
        !view.read_with(cx, |view, _| view.agent_files_expanded_for_test(root_id)),
        "根节点激活必须切换 root.expanded"
    );
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_activate_path(&root_path, cx);
        });
    });
    assert!(
        view.read_with(cx, |view, _| view.agent_files_expanded_for_test(root_id)),
        "再次激活恢复展开"
    );

    std::fs::write(agent_dir.join("fresh.txt"), "fresh\n").unwrap();
    window.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_refresh_paths(std::slice::from_ref(&root_path), cx);
        });
    });
    wait_for_row(&mut window, 0, "fresh.txt");
}

/// 粘贴冲突待决期间推进授权代次，确认执行必须拒绝且零写入。
#[gpui::test]
fn agent_files_stale_paste_pending_rejected_after_revocation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let source_dir = temp.path().join("stale-source");
    let target_dir = temp.path().join("stale-target");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(target_dir.join("inbox")).unwrap();
    std::fs::write(source_dir.join("one.txt"), "new\n").unwrap();
    std::fs::write(target_dir.join("inbox/one.txt"), "old\n").unwrap();
    let source = custom_root(55, "Source", &source_dir, true, false);
    let target = custom_root(56, "Target", &target_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![source, target]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "one.txt");
    right_click(&mut window, "agent-files-row-0-0-one.txt");
    click(&mut window, "agent-files-menu-copy");
    right_click(&mut window, "agent-files-row-1-0-inbox");
    click(&mut window, "agent-files-menu-paste");
    wait_for_bounds(&mut window, "agent-files-paste-dialog");

    // 撤销可写能力并推进代次（模拟设置页根能力变更），待决粘贴不得沿用旧 grant。
    let read_only_target = custom_root(56, "Target", &target_dir, false, false);
    apply_custom_roots(&root, cx, vec![read_only_target]);
    click(&mut window, "agent-files-paste-replace");
    wait_for(
        &root,
        &mut window,
        cx,
        "stale paste notice",
        |root, _, cx| {
            let view = root.read_with(cx, |root, _| {
                root.side_views
                    .instance(SideViewId::AgentFiles)
                    .cloned()
                    .unwrap()
            });
            view.read_with(cx, |view, _| {
                view.agent_files_notice_for_test()
                    == Some(crate::i18n::Message::SidebarAgentOpFailedPermission)
            })
        },
    );
    assert_eq!(
        std::fs::read_to_string(target_dir.join("inbox/one.txt")).unwrap(),
        "old\n",
        "撤权后的粘贴不得覆盖目标"
    );
}

/// 终端 cwd 校验任务在途时重复请求投递 typed 忙碌提示且不建第二个终端。
#[gpui::test]
fn agent_files_terminal_duplicate_request_is_busy_and_visible(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};

    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("terminal-busy");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(57, "TerminalBusy", &agent_dir, false, true);
    let root_id = custom.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "box");
    let box_path = canonical(agent_dir.join("box"));
    root.update(cx, |root, cx| {
        root.tasks
            .register(
                TaskId::AgentFilesTerminalCwd,
                CancellationToken::new(),
                cx.spawn(async move |_, _| {}),
            )
            .unwrap();
    });
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_agent_files_intent(
                crate::app_shell::app_root::agent_files::AgentFilesIntent::OpenTerminal {
                    root_id,
                    cwd: box_path,
                },
                window,
                cx,
            );
        });
    });
    draw(&mut window);
    assert!(
        poll_notice(&root, cx, crate::i18n::Message::SidebarFileOperationBusy),
        "在途终端校验的重复请求必须投递忙碌提示"
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.snapshot().terminals().count(), 0);
    });
}

/// 恢复当前行不得覆盖用户已有非空多选集合。
#[gpui::test]
fn agent_files_restored_row_does_not_override_active_multi_selection(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let alpha_dir = temp.path().join("restore-alpha");
    let beta_dir = temp.path().join("restore-beta");
    std::fs::create_dir_all(alpha_dir.join("box")).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::write(alpha_dir.join("box/a.txt"), "a\n").unwrap();
    std::fs::write(beta_dir.join("b.txt"), "b\n").unwrap();
    let alpha = custom_root(58, "Alpha", &alpha_dir, true, false);
    let beta = custom_root(59, "Beta", &beta_dir, true, false);
    let alpha_id = alpha.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![alpha, beta]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 1, "b.txt");
    let a = canonical(alpha_dir.join("box/a.txt"));
    let b = canonical(beta_dir.join("b.txt"));
    window.update(|_, cx| {
        view.update(cx, |view, _| {
            view.agent_files_restore_pending_with_multi_for_test(
                alpha_id,
                "box/a.txt",
                std::slice::from_ref(&b),
            );
        });
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_multi_selection_for_test(), vec![b.clone()]);
        assert_eq!(view.agent_files_selected_path_for_test(), Some(b.clone()));
        assert_ne!(view.agent_files_selected_path_for_test(), Some(a));
    });
}

/// 行元素 id 键按根索引与行索引唯一，不再用固定基数进位编码。
#[test]
fn agent_files_row_id_keys_are_collision_free() {
    let left = super::super::agent_files_render::agent_files_row_id_key(0, 4096);
    let right = super::super::agent_files_render::agent_files_row_id_key(1, 0);
    assert_ne!(left, right, "跨根大行号不得碰撞");
    let mut keys = BTreeSet::new();
    for root_index in 0..3 {
        for row_index in 0..5000 {
            assert!(
                keys.insert(super::super::agent_files_render::agent_files_row_id_key(
                    root_index, row_index
                )),
                "行元素 id 必须唯一"
            );
        }
    }
}

/// 受保护 CLI 配置匹配纯词法进行，不依赖前台文件系统规范化或磁盘存在。
#[test]
fn managed_cli_config_match_is_lexical_without_disk_io() {
    crate::ai_hook::set_managed_cli_configs_for_test(&[std::path::PathBuf::from(
        "C:/Temp/NonExistent/settings.json",
    )]);
    assert!(crate::ai_hook::is_managed_cli_config(std::path::Path::new(
        "c:\\temp\\nonexistent\\SETTINGS.JSON"
    )));
    crate::ai_hook::set_managed_cli_configs_for_test(&[]);
}

/// 内置历史目录（Claude projects）继承根写能力时仍强制只读，菜单/输入/能力一致拒绝。
#[gpui::test]
fn agent_files_builtin_history_directory_stays_read_only(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let claude_dir = temp.path().join(".claude");
    let history_file = claude_dir.join("projects/session.jsonl");
    std::fs::create_dir_all(history_file.parent().unwrap()).unwrap();
    std::fs::write(&history_file, "{}\n").unwrap();
    std::fs::create_dir_all(claude_dir.join("skills")).unwrap();
    let root_id = crate::ai_agents::AgentKind::Claude.builtin_root_id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.builtin_agent_root_writes.insert(root_id, true);
        root.replace_agent_global_dirs_for_test(vec![crate::agent_dirs::AgentGlobalDir {
            cli_id: "claude".into(),
            root_id,
            display_name: "Claude Code".into(),
            path: claude_dir.clone(),
            exists: true,
        }]);
        root.replace_custom_agent_roots_for_test(Vec::new());
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let row = wait_for_row(&mut window, 0, "projects");
    click(
        &mut window,
        selector(format!("agent-files-row-0-{row}-projects")),
    );
    let file_row = wait_for_row(&mut window, 0, "session.jsonl");
    let history = canonical(history_file.clone());
    let skills = canonical(claude_dir.join("skills"));
    view.read_with(cx, |view, cx| {
        assert!(
            !view
                .agent_files_action_context_for(root_id, history.clone(), cx)
                .expect("历史行必须有上下文")
                .write_allowed,
            "历史目录不得继承根写能力"
        );
        assert!(
            view.agent_files_action_context_for(root_id, skills.clone(), cx)
                .expect("普通目录必须有上下文")
                .write_allowed,
            "同根普通目录仍保留写能力"
        );
    });
    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{file_row}-session.jsonl")),
    );
    for selector_name in [
        "agent-files-menu-new-file-reason",
        "agent-files-menu-rename-reason",
        "agent-files-menu-delete-reason",
        "agent-files-menu-paste-reason",
    ] {
        assert!(
            window.debug_bounds(selector_name).is_some(),
            "历史目录行必须逐项禁用写动作: {selector_name}"
        );
    }
    click(&mut window, "agent-files-menu-rename");
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "历史目录行不得进入重命名输入态"
    );
}

/// 未加载根快照只呈现加载态，不得删除已恢复分区。
#[gpui::test]
fn agent_files_unloaded_roots_snapshot_preserves_restored_partitions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("unloaded-root");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("note.txt"), "note\n").unwrap();
    let custom = custom_root(60, "Unloaded", &agent_dir, true, false);
    let identity = slterm_sidebar::AgentRootIdentity::new(
        custom.id(),
        slterm_sidebar::AgentRootPath::new(agent_dir.to_string_lossy().into_owned()).unwrap(),
    );
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "note.txt");
    click(&mut window, "agent-files-row-0-0-note.txt");
    window.update(|_, cx| {
        view.update(cx, |view, _| view.checkpoint_agent_files_state());
    });
    // 关闭视图并从缓存分区重启实例，模拟首帧扫描尚未完成时的恢复竞态。
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.activate_side_view(SideViewId::AgentFiles, window, cx)
        });
    });
    draw(&mut window);
    root.update(cx, |root, _| {
        root.agent_roots_loaded = false;
        // 模拟首次扫描仍在途；测试夹具不得自动补成已加载。
        root.agent_roots_scan_in_flight = true;
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-loading").is_some(),
        "未加载根快照必须显示加载占位"
    );
    assert!(
        window.debug_bounds("agent-files-empty").is_none(),
        "未加载根快照不得冒充空根集合"
    );
    view.read_with(cx, |view, _| {
        let slterm_sidebar::SideViewState::AgentFiles(state) = &view.state else {
            panic!("必须是 AgentFiles 状态");
        };
        assert_eq!(
            state
                .partitions()
                .find(|(candidate, _, _)| *candidate == identity)
                .map(|(_, expanded, _)| expanded),
            Some(true),
            "未加载快照不得删除已恢复根分区"
        );
    });
}

/// 休眠根同身份改指真实路径时重建树模型并清理旧状态，新目录可读。
#[gpui::test]
fn agent_files_dormant_root_retargeted_to_new_real_path_rebuilds_tree(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let first_dir = temp.path().join("junction-first");
    let second_dir = temp.path().join("junction-second");
    std::fs::create_dir_all(&first_dir).unwrap();
    std::fs::create_dir_all(&second_dir).unwrap();
    std::fs::write(first_dir.join("from-p1.txt"), "one\n").unwrap();
    std::fs::write(second_dir.join("from-p2.txt"), "two\n").unwrap();
    let link = temp.path().join("junction-link");
    create_junction(&link, &first_dir);
    let custom = custom_root(61, "Junction", &link, true, false);
    let root_id = custom.id();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom.clone()]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "from-p1.txt");
    click(&mut window, "agent-files-row-0-0-from-p1.txt");

    remove_junction(&link);
    root.update(cx, |root, _| {
        root.replace_custom_agent_roots_for_test(vec![custom.clone()]);
    });
    root.update(cx, |root, cx| root.sync_agent_files_roots_after_load(cx));
    draw(&mut window);
    assert!(
        !view.read_with(cx, |view, _| view.agent_files_expanded_for_test(root_id)),
        "根目录缺失时必须进入休眠"
    );

    create_junction(&link, &second_dir);
    root.update(cx, |root, _| {
        root.replace_custom_agent_roots_for_test(vec![custom.clone()]);
    });
    root.update(cx, |root, cx| root.sync_agent_files_roots_after_load(cx));
    wait_for_row(&mut window, 0, "from-p2.txt");
    assert!(
        window
            .debug_bounds("agent-files-row-0-0-from-p1.txt")
            .is_none(),
        "旧真实路径状态不得沿用"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.agent_files_selected_path_for_test()),
        None,
        "改指真实路径后旧当前行必须清理"
    );
}

fn create_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success(), "Windows 必须能创建临时目录 junction");
}

fn remove_junction(link: &std::path::Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "rmdir"])
        .arg(link)
        .status()
        .unwrap();
    assert!(status.success(), "必须能移除临时目录 junction");
}
