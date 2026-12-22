//! Commit 反例回归：状态回执身份、写后及时刷新、根外可用态、失败反馈与索引原子性。

use super::commit_support::{
    FakeRecycleBin, clear_commit_notices, click_commit_confirmation, delete_repository,
    has_commit_notice, open_commit, poll_commit_notices,
};
use super::*;
use crate::app_shell::app_root::task_service::TaskId;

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

/// 后台回滚写前重检失败必须投递 typed 应用内通知。
#[gpui::test]
fn commit_rollback_background_failure_notifies(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let file = repository.join("first.txt");
    std::fs::write(&file, "changed\n").unwrap();
    let canonical = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, &repository);
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    entity_update(&mut window, &commit, |view, window, cx| {
        view.commit_rollback(&canonical, window, cx)
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-execute").is_some());
    std::fs::remove_file(&file).unwrap();
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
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
    add_project(&root, &mut window, PROJECT_A, &repository);
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    entity_update(&mut window, &commit, |view, window, cx| {
        view.commit_delete_row(&canonical, window, cx)
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-execute").is_some());
    // 确认后目标变为 staged added，写前重检必须拒绝并反馈。
    super::gitshow::git(&repository, &["add", "--", "untracked.txt"]);
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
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
    add_project(&root, &mut window, PROJECT_A, &repository);
    let commit = open_commit(&root, &mut window, cx);
    wait_for_commit_status_idle(&root, &mut window, cx);
    draw_frame(&mut window);
    entity_update(&mut window, &commit, |view, window, cx| {
        view.commit_delete_row(&canonical, window, cx)
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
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
