//! Commit 反例回归：状态回执身份、写后及时刷新、根外可用态、失败反馈与索引原子性。

use std::sync::Arc;

use super::commit::{
    FakeRecycleBin, clear_commit_notices, click_commit_confirmation, delete_repository,
    has_commit_notice, open_commit, poll_commit_notices,
};
use super::*;
use crate::app_shell::app_root::task_service::TaskId;

fn status_snapshot_with_entry(path: &str, worktree: char) -> Arc<crate::git::StatusSnapshot> {
    Arc::new(crate::git::StatusSnapshot {
        entries: vec![crate::git::StatusEntry {
            path: path.to_owned(),
            original: None,
            index: '.',
            worktree,
            conflict: false,
            ignored: false,
        }],
        ..Default::default()
    })
}

fn wait_for_commit_status_idle(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(window);
        if !root.read_with(cx, |root, _| root.tasks.is_registered(TaskId::CommitStatus)) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待 CommitStatus 回执超时"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Commit 回执必须同时匹配当前项目、根与单调代次，失配后触发当前根重投。
#[gpui::test]
fn commit_status_receipt_requires_matching_root_and_generation(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if commit.read_with(cx, |view, _| view.commit_visible_row_count_for_test()) > 0
            && !root.read_with(cx, |root, _| root.tasks.is_registered(TaskId::CommitStatus))
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待 Commit 首载超时");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (project, root_path, generation) =
        commit.read_with(cx, |view, _| view.commit_refresh_target().unwrap());
    let other_root = CanonicalPath::new(dunce::canonicalize(_temp.path()).unwrap()).unwrap();
    let stale = status_snapshot_with_entry("stale.txt", 'M');

    // 代次失配：旧回执不得写入当前 rows。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_commit_status(
                project,
                root_path.clone(),
                generation.wrapping_add(100),
                Ok(stale.clone()),
                window,
                cx,
            );
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-row-stale.txt").is_none(),
        "代次失配回执不得写入 rows"
    );
    assert!(window.debug_bounds("commit-row-first.txt").is_some());

    // 根失配：即使项目与代次一致，旧根回执也不得写入。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_commit_status(
                project,
                other_root.clone(),
                generation,
                Ok(stale.clone()),
                window,
                cx,
            );
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-row-stale.txt").is_none(),
        "根失配回执不得写入 rows"
    );
    assert!(window.debug_bounds("commit-row-first.txt").is_some());

    // 在途期间失配回执：丢弃旧结果后必须按当前根与代次重投。
    window.update(|_, cx| {
        commit.update(cx, |view, _| view.commit_defer_status(generation));
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.finish_commit_status(
                project,
                other_root.clone(),
                generation.wrapping_add(100),
                Ok(stale.clone()),
                window,
                cx,
            );
        });
    });
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-row-stale.txt").is_none(),
        "重投后仍不得显示旧根结果"
    );
    assert!(
        window.debug_bounds("commit-row-first.txt").is_some(),
        "失配必须立即重投当前根并恢复列表"
    );

    // 清空并重建同一根：代次必须单调递增，不得复位为 1。
    window.update(|window, cx| {
        commit.update(cx, |view, cx| {
            view.clear_commit_root(cx);
            view.sync_commit_root(project, root_path.clone(), window, cx);
        });
    });
    let next_generation =
        commit.read_with(cx, |view, _| view.commit_generation_for_refresh().unwrap());
    assert!(
        next_generation > generation,
        "清空重建后 Commit 代次必须单调递增"
    );
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-row-first.txt").is_some());
}

/// 写完成后立即刷新必须绕过写前短 TTL 缓存，不得重新显示旧行。
#[gpui::test]
fn commit_write_refresh_bypasses_previous_status_cache(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let file = repository.join("first.txt");
    std::fs::write(&file, "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("commit-row-first.txt").is_some()
            && !root.read_with(cx, |root, _| root.tasks.is_registered(TaskId::CommitStatus))
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待 Commit 首载超时");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&canonical, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        let idle = !root.read_with(cx, |root, _| {
            root.tasks.is_registered(TaskId::CommitRollback)
                || root.tasks.is_registered(TaskId::CommitStatus)
        });
        if idle {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待回滚与刷新结算超时"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    draw_frame(&mut window);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fixed first\n",
        "回滚必须恢复索引版本"
    );
    assert!(
        window.debug_bounds("commit-row-first.txt").is_none(),
        "写后刷新必须看到写后真实状态，不得命中旧缓存"
    );
    assert_eq!(
        commit.read_with(cx, |view, _| view.commit_visible_row_count_for_test()),
        0
    );
}

/// 项目根是仓库子目录时，仓库兄弟行菜单禁用带原因，键盘与执行入口均提示且不弹确认面。
#[gpui::test]
fn commit_sibling_rows_disable_actions_with_typed_reason(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let project = repository.join("nested/project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("inside.txt"), "inside\n").unwrap();
    let outside =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    let row = window
        .debug_bounds("commit-row-first.txt")
        .expect("仓库兄弟行必须渲染");
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-menu-rollback-reason").is_some(),
        "根外行回滚必须显示禁用原因"
    );
    assert!(
        window.debug_bounds("commit-menu-delete-reason").is_some(),
        "根外行删除必须显示禁用原因"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    window.simulate_click(row.center(), Modifiers::default());
    draw_frame(&mut window);
    for key in ["delete", "ctrl-r"] {
        clear_commit_notices(&root, cx);
        window.simulate_keystrokes(key);
        draw_frame(&mut window);
        assert!(
            window.debug_bounds("commit-confirm-dialog").is_none(),
            "根外行 {key} 不得打开确认面"
        );
        poll_commit_notices(&root, cx);
        assert!(
            has_commit_notice(&root, cx, crate::i18n::Message::CommitWriteOutsideProject),
            "根外行 {key} 必须给出 typed 原因"
        );
    }
    clear_commit_notices(&root, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_delete_row(&outside, window, cx));
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-dialog").is_none());
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitWriteOutsideProject
    ));
}

/// 后台回滚写前重检失败必须投递 typed 应用内通知。
#[gpui::test]
fn commit_rollback_background_failure_notifies(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let file = repository.join("first.txt");
    std::fs::write(&file, "changed\n").unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&canonical, window, cx));
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-execute").is_some());
    std::fs::remove_file(&file).unwrap();
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if !root.read_with(cx, |root, _| {
            root.tasks.is_registered(TaskId::CommitRollback)
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待回滚任务结算超时");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    poll_commit_notices(&root, cx);
    assert!(
        has_commit_notice(&root, cx, crate::i18n::Message::CommitActionFailed),
        "回滚后台失败必须投递 typed 通知"
    );
}

/// 后台删除形态失配失败必须投递 typed 应用内通知且不删除文件。
#[gpui::test]
fn commit_delete_background_failure_notifies(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    let file = repository.join("untracked.txt");
    std::fs::write(&file, "loose\n").unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| {
            view.commit_delete_row(&canonical, window, cx)
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-execute").is_some());
    // 确认后目标变为 staged added，写前重检必须拒绝并反馈。
    super::gitshow::git(&repository, &["add", "--", "untracked.txt"]);
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if !root.read_with(cx, |root, _| root.tasks.is_registered(TaskId::CommitDelete)) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待删除任务结算超时");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    poll_commit_notices(&root, cx);
    assert!(
        has_commit_notice(&root, cx, crate::i18n::Message::CommitActionFailed),
        "删除后台失败必须投递 typed 通知"
    );
    assert!(file.exists(), "写前重检失败不得删除文件");
}

/// staged added 删除失败（回收站不可用）必须保持文件与索引 A 状态一致。
#[gpui::test]
fn commit_staged_added_delete_failure_preserves_index(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    let file = repository.join("added.txt");
    std::fs::write(&file, "added\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "added.txt"]);
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_file_operations_for_test(
            crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
                Arc::new(FakeRecycleBin {
                    dir: temp.path().join("recycle"),
                    fail: true,
                }),
            ),
        );
    });
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| {
            view.commit_delete_row(&canonical, window, cx)
        });
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if !root.read_with(cx, |root, _| root.tasks.is_registered(TaskId::CommitDelete)) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待删除任务结算超时");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(file.exists(), "回收站失败不得删除文件");
    let status = super::gitshow::git(&repository, &["status", "--porcelain"]);
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.lines().any(|line| line == "A  added.txt"),
        "删除失败后索引必须保持 staged added: {status}"
    );
    assert!(
        !status.lines().any(|line| line == "?? added.txt"),
        "不得留下已取消暂存的中间态: {status}"
    );
}
