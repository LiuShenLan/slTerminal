//! Agent 文件树隐式不变量回归：选择闭包、归属、授权代次、队列裁剪与按根状态。

use std::collections::BTreeSet;

use gpui::Modifiers;
use slterm_path::CanonicalPath;
use slterm_workspace::SideViewId;

use super::agent_files_support::{
    click, custom_root, draw, open_agent_files_root, open_agent_files_root_view,
    open_agent_files_view, right_click, selector, wait_for_bounds, wait_for_row,
};
use super::*;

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
    let (_root, mut window, view) = open_agent_files_root_view(cx, vec![custom]);
    wait_for_row(&mut window, 0, "box");
    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-new-file");
    let input = view
        .read_with(cx, |view, _| view.agent_files_menu_input_for_test())
        .expect("新建必须进入行内输入");

    for invalid in ["bad:name", "CON", "trail.", "a?"] {
        entity_update(&mut window, &input, |state, window, cx| {
            state.set_value(invalid, window, cx)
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

    entity_update(&mut window, &input, |state, window, cx| {
        state.set_value("good.txt", window, cx)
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
    let (_root, mut window, view) = open_agent_files_root_view(cx, vec![outer, inner]);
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
    let (root, mut window) = root_with_project(cx, PROJECT_A, &project_root);
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let custom = custom_root(51, "Hot", &first_dir, true, false);
    let root_id = custom.id();
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom.clone()]);
    });
    root_update(&mut window, &root, |root, window, cx| {
        root.handle_agent_files_open(first_file.clone(), window, cx);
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
    root_update(&mut window, &root, |root, window, cx| {
        root.handle_agent_files_open(second_file.clone(), window, cx);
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
    let (root, mut window) = open_agent_files_root(cx, vec![source, target]);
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
