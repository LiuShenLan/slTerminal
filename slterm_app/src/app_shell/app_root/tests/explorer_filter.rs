//! Explorer 过滤索引测试：深层命中、忽略目录遍历、无匹配空态与失败重试。

use super::explorer::{open_explorer, wait_explorer};
use super::*;

/// Explorer 过滤走有界后台索引：深层文件可命中，祖先自动展开；Esc 清空。
#[gpui::test]
fn explorer_filter_index_finds_nested_files_and_keeps_ancestors(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("filter-project");
    std::fs::create_dir_all(project.join("src").join("nested")).unwrap();
    std::fs::create_dir_all(project.join("docs")).unwrap();
    std::fs::write(project.join("src").join("nested").join("deep.txt"), "deep").unwrap();
    std::fs::write(project.join("docs").join("readme.md"), "docs").unwrap();
    std::fs::write(project.join("other.txt"), "other").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("deep.txt", cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window
            .debug_bounds("explorer-row-src/nested/deep.txt")
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "过滤索引必须找到未展开目录中的深层文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("explorer-row-src").is_some(),
        "命中文件必须保留祖先目录"
    );
    assert!(
        window.debug_bounds("explorer-row-src/nested").is_some(),
        "命中文件必须保留全部祖先"
    );
    assert!(
        window.debug_bounds("explorer-row-other.txt").is_none(),
        "未命中文件不得显示"
    );
    assert!(
        window.debug_bounds("explorer-row-docs").is_none(),
        "未命中目录不得显示"
    );
    assert!(
        window.debug_bounds("explorer-filter-empty").is_none(),
        "有命中时不得显示无匹配空态"
    );

    assert!(
        window.debug_bounds("explorer-filter-input").is_some(),
        "过滤入口必须可见"
    );
    window.update(|window, cx| {
        if let Some(handle) = explorer.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-row-other.txt").is_some(),
        "清空过滤后普通树行必须恢复"
    );
    assert!(
        window
            .debug_bounds("explorer-row-src/nested/deep.txt")
            .is_none(),
        "清空过滤后折叠子树不得继续展开显示"
    );
}

/// 过滤索引必须进入忽略目录并返回忽略命中项。
#[gpui::test]
fn explorer_filter_index_includes_ignored_entries(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join(".gitignore"),
        "ignored-search.txt\nbuild-ignored/\n",
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", ".gitignore"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "ignore"]);
    std::fs::write(repository.join("ignored-search.txt"), "ignored\n").unwrap();
    std::fs::create_dir_all(repository.join("build-ignored")).unwrap();
    std::fs::write(repository.join("build-ignored").join("deep.txt"), "deep\n").unwrap();
    let ignored_dir =
        CanonicalPath::new(dunce::canonicalize(repository.join("build-ignored")).unwrap()).unwrap();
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
            "过滤索引前置必须拿到忽略状态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
        wait_explorer(&mut window);
    }

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_set_filter("ignored-search.txt", cx)
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window
            .debug_bounds("explorer-row-ignored-search.txt")
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "过滤索引必须返回被忽略文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("deep.txt", cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window
            .debug_bounds("explorer-row-build-ignored/deep.txt")
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "过滤索引必须进入被忽略目录"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("explorer-row-build-ignored").is_some(),
        "忽略目录命中必须保留祖先目录"
    );
}

/// 过滤无结果使用 typed 无匹配空态；构建失败提供重试入口。
#[gpui::test]
fn explorer_filter_no_match_uses_typed_empty_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("empty-filter-project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src").join("lib.rs"), "fn main() {}").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("zzz-no-match", cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("explorer-filter-empty").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "无命中必须显示 typed 无匹配空态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("explorer-empty").is_none(),
        "过滤无结果不得显示空目录文案"
    );
    assert!(
        window.debug_bounds("explorer-index-loading").is_none(),
        "索引完成后不得残留加载态"
    );
    assert!(
        window.debug_bounds("explorer-filter-clear").is_some(),
        "无匹配必须提供清除过滤动作"
    );
}

/// 过滤索引构建失败显示错误与重试；重试成功后回到同一查询的无匹配态。
#[gpui::test]
fn explorer_filter_index_failure_offers_retry(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("index-failure");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("only.txt"), "body").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("zzz", cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("explorer-filter-empty").is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "无匹配索引必须先建立");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| {
            view.explorer_inject_filter_index_failure_for_test(cx);
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("explorer-index-error").is_some(),
        "索引失败必须显示错误态"
    );
    assert!(
        window.debug_bounds("explorer-index-retry").is_some(),
        "索引失败必须提供重试"
    );
    assert!(
        window.debug_bounds("explorer-filter-empty").is_none(),
        "索引失败不得伪装成无匹配"
    );

    let retry = window.debug_bounds("explorer-index-retry").unwrap();
    window.simulate_click(retry.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("explorer-filter-empty").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "重试必须重建索引并回到无匹配空态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn wait_filter_ready(
    explorer: &Entity<super::super::side_view::SideView>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        window.run_until_parked();
        draw_frame(window);
        if explorer.read_with(cx, |view, _| view.explorer_filter_ready_for_test()) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "过滤索引必须进入就绪态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 过滤隐藏当前行后选中立即清空，键盘动作对隐藏行零副作用。
#[gpui::test]
fn explorer_filter_hidden_selected_row_clears_selection_and_actions_are_inert(
    cx: &mut TestAppContext,
) {
    use super::explorer::click_visible;

    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("hidden-selection");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "a\n").unwrap();
    std::fs::write(project.join("b.txt"), "b\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    click_visible(&mut window, "explorer-row-a.txt");
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_selected().is_some()),
        "单击必须选中文件"
    );
    window.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".to_owned()));
    });

    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("b.txt", cx));
    });
    wait_filter_ready(&explorer, &mut window, cx);
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_selected().is_none()),
        "过滤隐藏当前行后必须清空选中"
    );
    assert!(
        window.debug_bounds("explorer-row-b.txt").is_some(),
        "命中行必须渲染"
    );
    window.update(|window, cx| {
        if let Some(handle) = explorer.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("enter");
    window.simulate_keystrokes("f2");
    window.simulate_keystrokes("delete");
    window.simulate_keystrokes("ctrl-c");
    draw_frame(&mut window);
    window.run_until_parked();
    explorer.read_with(cx, |view, _| {
        assert!(
            view.explorer_inline_edit_input().is_none(),
            "F2 不得作用于隐藏行"
        );
    });
    assert!(
        window.debug_bounds("explorer-delete-dialog").is_none(),
        "Delete 不得作用于隐藏行"
    );
    assert!(
        root.read_with(cx, |root, _| root.snapshot().documents().count()) == 0,
        "Enter 不得打开隐藏选中文件"
    );
    assert_eq!(
        window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("sentinel".to_owned()),
        "Ctrl+C 不得复制隐藏选中文件"
    );
}

/// 过滤索引条目数恰等于上限且无未请求目录时不误报截断。
#[gpui::test]
fn explorer_filter_index_exactly_at_limit_is_not_truncated(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("limit-exact");
    std::fs::create_dir_all(&project).unwrap();
    for index in 0..4_000 {
        std::fs::File::create(project.join(format!("f{index:04}.txt"))).unwrap();
    }
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("zzz-no-match", cx));
    });
    wait_filter_ready(&explorer, &mut window, cx);
    assert!(
        !explorer.read_with(cx, |view, _| view.explorer_filter_truncated_for_test()),
        "恰好 4000 条且无未请求目录不得标记截断"
    );
}

/// 达到上限后仍有未请求目录可产生条目时必须标记截断。
#[gpui::test]
fn explorer_filter_index_with_unrequested_directory_at_limit_is_truncated(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("limit-truncated");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    for index in 0..3_999 {
        std::fs::File::create(project.join(format!("f{index:04}.txt"))).unwrap();
    }
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_filter("zzz-no-match", cx));
    });
    wait_filter_ready(&explorer, &mut window, cx);
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_filter_truncated_for_test()),
        "上限处仍有未请求目录必须标记截断"
    );
}

/// 状态回执必须同时匹配项目、根与代次；任一不匹配不得改写当前视图状态。
#[gpui::test]
fn explorer_status_receipt_requires_matching_project_root_and_generation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("status-identity");
    std::fs::create_dir_all(&project).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    let (project_id_value, root_path, generation) = explorer
        .read_with(cx, |view, _| view.explorer_status_target())
        .expect("Explorer 必须有状态目标");
    window.update(|_, cx| {
        explorer.update(cx, |view, cx| view.explorer_set_status_error(false, cx));
    });
    let inject = |root: &Entity<AppRoot>,
                  window: &mut VisualTestContext,
                  project: ProjectId,
                  path: CanonicalPath,
                  generation: u64| {
        window.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.inject_explorer_status_failure_for_target_test(
                    project, path, generation, window, cx,
                );
            });
        });
    };
    inject(
        &root,
        &mut window,
        project_id_value,
        path("D:/work/stale-root"),
        generation,
    );
    inject(
        &root,
        &mut window,
        project_id(PROJECT_B),
        root_path.clone(),
        generation,
    );
    inject(
        &root,
        &mut window,
        project_id_value,
        root_path.clone(),
        generation.wrapping_add(1),
    );
    assert!(
        !explorer.read_with(cx, |view, _| view.explorer_status_error_for_test()),
        "项目/根/代次不匹配的回执不得写入当前视图"
    );
    inject(&root, &mut window, project_id_value, root_path, generation);
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_status_error_for_test()),
        "完整匹配的回执必须结算"
    );
}

/// 后台重命名失败必须关闭输入并投递可见通知，磁盘保持不变。
#[gpui::test]
fn explorer_rename_failure_surfaces_notice_without_changing_disk(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("rename-failure");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("old.txt"), "old").unwrap();
    std::fs::write(project.join("existing.txt"), "existing").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let explorer = open_explorer(&root, &mut window, cx);
    wait_explorer(&mut window);
    super::explorer::open_row_menu(&mut window, "explorer-row-old.txt");
    super::explorer::click_visible(&mut window, "explorer-menu-rename");
    let input = explorer
        .read_with(cx, |view, _| view.explorer_inline_edit_input())
        .expect("重命名必须出现输入框");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("existing.txt", window, cx);
        });
        explorer.update(cx, |view, cx| view.explorer_commit_inline_edit(window, cx));
    });
    assert!(
        explorer.read_with(cx, |view, _| view.explorer_inline_edit_input().is_none()),
        "提交后输入框必须关闭"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if explorer.read_with(cx, |view, _| view.explorer_notice_for_test().is_some()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "后台重命名失败必须投递可见通知"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_eq!(
        explorer.read_with(cx, |view, _| view.explorer_notice_for_test()),
        Some(crate::i18n::Message::ExplorerOpFailed),
        "目标已存在必须映射为封闭失败提示"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("old.txt")).unwrap(),
        "old"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("existing.txt")).unwrap(),
        "existing"
    );
}
