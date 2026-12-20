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
