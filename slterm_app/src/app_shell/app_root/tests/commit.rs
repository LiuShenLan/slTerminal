//! Commit 视图：状态分组、共享 Document Diff 与固定版本打开。

use gpui::px;

use super::*;

use super::super::commit::CommitGroup;
use super::super::panel_host::PanelContent;

pub(super) fn open_commit(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.simulate_keystrokes("ctrl-shift-g");
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::Commit)
            .expect("Commit 必须已打开")
            .clone()
    })
}

/// 破坏性写必须先经唯一确认面；测试通过真实点击提交选择。
pub(super) fn click_commit_confirmation(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("确认面按钮必须渲染: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
}

fn activate_commit_row(
    commit: &Entity<super::super::side_view::SideView>,
    path: &CanonicalPath,
    window: &mut VisualTestContext,
) {
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_activate_row(path, window, cx));
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
}

#[gpui::test]
fn commit_long_filename_stays_within_row(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    let long_name =
        "very-long-file-name-that-must-not-overlap-the-next-commit-row-with-a-deep-path.txt";
    std::fs::write(repository.join(long_name), "base\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", long_name]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "add long file"]);
    std::fs::write(repository.join(long_name), "changed\n").unwrap();
    std::fs::write(repository.join("first.txt"), "changed first\n").unwrap();

    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let _commit = open_commit(&root, &mut window, cx);
    draw_frame(&mut window);

    let row_selector = format!("commit-row-{long_name}");
    let label_selector = format!("commit-row-idle-{long_name}");
    let row = window
        .debug_bounds(Box::leak(row_selector.into_boxed_str()))
        .expect("长文件名行必须渲染");
    let label = window
        .debug_bounds(Box::leak(label_selector.into_boxed_str()))
        .expect("长文件名标签必须渲染");
    assert!(
        label.size.height <= row.size.height + px(0.5),
        "标签高度 {} 超过行高 {}，会压到下一行",
        label.size.height,
        row.size.height
    );
}

#[gpui::test]
fn commit_opens_shared_document_diff(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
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
                "dirty draft\n",
                window,
                cx,
            );
        });
    });

    let commit = open_commit(&root, &mut window, cx);
    activate_commit_row(&commit, &file, &mut window);

    let diff = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| match &panel.content {
                PanelContent::Diff(view) => Some(view.clone()),
                _ => None,
            })
            .expect("modified 行必须打开 Diff")
    });
    diff.read_with(cx, |view, app| {
        assert_eq!(
            view.shared_identity_for_test(),
            document,
            "必须复用共享 Document"
        );
        assert_eq!(view.shared_text_for_test(app), "dirty draft\n");
        assert_eq!(view.head_bytes_for_test().as_ref(), b"fixed first\n");
    });
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        1,
        "不得为 Diff 另建第二份 Document"
    );
}

#[gpui::test]
fn commit_gitshow_fixed_version(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::remove_file(repository.join("first.txt")).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let file = CanonicalPath::new(repo_root.as_path().join("first.txt")).unwrap();
    let commit = open_commit(&root, &mut window, cx);
    activate_commit_row(&commit, &file, &mut window);

    let gitshow = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| match &panel.content {
                PanelContent::GitShow(view) => Some(view.clone()),
                _ => None,
            })
            .expect("deleted 行必须打开 GitShow")
    });
    gitshow.read_with(cx, |view, _| {
        assert_eq!(
            view.snapshot().unwrap().bytes.as_ref(),
            b"fixed first\n",
            "固定版本必须来自创建时的 HEAD"
        );
    });

    // HEAD 前进后固定面板不得改写为工作区或新提交内容。
    std::fs::write(repository.join("second.txt"), "second moved\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "second.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "move head"]);
    activate_commit_row(&commit, &file, &mut window);
    gitshow.read_with(cx, |view, _| {
        assert_eq!(
            view.snapshot().unwrap().bytes.as_ref(),
            b"fixed first\n",
            "HEAD 移动不得改变已打开固定版本"
        );
    });
}

#[gpui::test]
fn commit_view_state_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (_repo_temp, repository, _binding) = super::gitshow::repository();
    for index in 0..60 {
        std::fs::write(repository.join(format!("filler-{index:02}.txt")), "x\n").unwrap();
    }
    super::gitshow::git(&repository, &["add", "--", "filler-00.txt"]);
    for name in (0..60).map(|index| format!("filler-{index:02}.txt")) {
        super::gitshow::git(&repository, &["add", "--", name.as_str()]);
    }
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "fillers"]);
    for index in 0..60 {
        std::fs::write(
            repository.join(format!("filler-{index:02}.txt")),
            "changed\n",
        )
        .unwrap();
    }
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|_, cx| {
        commit.update(cx, |view, cx| {
            view.commit_set_show_ignored(true, cx);
            view.commit_toggle_group(CommitGroup::Unversioned, cx);
            view.commit_set_filter("filler", cx);
        });
    });
    draw_frame(&mut window);
    let max_offset = commit.read_with(cx, |view, _| {
        view.commit_scroll_handle().unwrap().max_offset().y.as_f32()
    });
    window.update(|_, cx| {
        commit.update(cx, |view, _| {
            view.commit_scroll_handle()
                .unwrap()
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-40.0)));
        });
    });

    let (before_close, before_visible) = commit.read_with(cx, |view, _| {
        (
            view.commit_scroll_handle().unwrap().offset().y.as_f32(),
            view.commit_visible_row_count_for_test(),
        )
    });
    let status = super::gitshow::git(&repository, &["status", "--porcelain"]);
    let status_text = String::from_utf8_lossy(&status.stdout);
    assert!(
        before_visible >= 60,
        "close_before visible={before_visible} status={status_text}"
    );
    assert!(
        (-before_close - 40.0).abs() < 1.0,
        "close_before offset={before_close} max={max_offset}"
    );
    window.simulate_keystrokes("ctrl-shift-n");
    window.run_until_parked();
    super::close::flush_when_ready(&runtime.client());
    let store = WorkspaceDatabase::open(&paths).unwrap();
    let key = ViewKey::SideView {
        side_view_id: slterm_workspace::SideViewId::Commit,
    };
    let stored = store
        .view_state(
            &key,
            &super::super::side_view::workspace_view_state_registry(),
        )
        .unwrap()
        .expect("Commit ViewState 必须已持久化");
    assert_eq!(
        stored.state.state()["scroll"].as_f64(),
        Some(40.0),
        "checkpoint 必须写入滚动"
    );
    let commit = open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();
    draw_frame(&mut window);
    let after_open = commit.read_with(cx, |view, _| {
        view.commit_scroll_handle().unwrap().offset().y.as_f32()
    });
    assert!(
        (-after_open - 40.0).abs() < 1.0,
        "after_open offset={after_open}"
    );
    commit.read_with(cx, |view, _| {
        assert!(view.commit_show_ignored(), "忽略开关必须恢复");
        assert!(
            view.commit_group_collapsed(CommitGroup::Unversioned),
            "分组折叠必须恢复"
        );
        assert!(
            (-view.commit_scroll_handle().unwrap().offset().y.as_f32() - 40.0).abs() < 1.0,
            "滚动位置必须恢复"
        );
        assert!(view.commit_filter().is_empty(), "过滤必须清除");
    });
}

fn staged_and_unstaged_repository(temp: &tempfile::TempDir) -> (std::path::PathBuf, CanonicalPath) {
    let repository = temp.path().join("repo");
    std::fs::create_dir(&repository).unwrap();
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("tracked.txt"), "base\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "tracked.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    std::fs::write(repository.join("tracked.txt"), "staged\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "tracked.txt"]);
    std::fs::write(repository.join("tracked.txt"), "worktree\n").unwrap();
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("tracked.txt")).unwrap()).unwrap();
    (repository, file)
}

#[gpui::test]
fn integration_commit_rollback(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, file) = staged_and_unstaged_repository(&temp);
    let index_before = super::gitshow::git(&repository, &["ls-files", "-s", "--", "tracked.txt"]);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert_eq!(
        std::fs::read_to_string(repository.join("tracked.txt")).unwrap(),
        "staged\n",
        "回滚必须只放弃未暂存变化"
    );
    let staged = super::gitshow::git(&repository, &["diff", "--cached", "--stat"]);
    assert!(!staged.stdout.is_empty(), "staged 差异必须保留");
    let unstaged = super::gitshow::git(&repository, &["diff", "--stat"]);
    assert!(unstaged.stdout.is_empty(), "未暂存差异必须被放弃");
    let index_after = super::gitshow::git(&repository, &["ls-files", "-s", "--", "tracked.txt"]);
    assert_eq!(
        index_before.stdout, index_after.stdout,
        "回滚不得改变索引 blob"
    );
}

#[gpui::test]
fn commit_rollback_document_guard(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, file) = staged_and_unstaged_repository(&temp);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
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
                "dirty draft\n",
                window,
                cx,
            );
        });
    });
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_some(),
        "脏 Document 必须进入唯一决定面"
    );
    assert!(
        window.debug_bounds("commit-confirm-save").is_some()
            && window.debug_bounds("commit-confirm-discard").is_some(),
        "脏 Document 必须提供保存与丢弃"
    );
    assert!(
        window.debug_bounds("commit-confirm-execute").is_none(),
        "脏 Document 不得静默执行"
    );
    click_commit_confirmation(&mut window, "commit-confirm-cancel");

    assert_eq!(
        std::fs::read_to_string(repository.join("tracked.txt")).unwrap(),
        "worktree\n",
        "取消后不得执行 Git 回滚"
    );
    assert_eq!(
        editor.read_with(cx, |view, _| view.input_text_for_test()),
        "dirty draft\n",
        "脏正文必须保留"
    );
    assert!(root.read_with(cx, |root, _| {
        root.documents.session(document).unwrap().is_dirty()
    }));
}

#[gpui::test]
fn commit_rechecks_state_before_rollback(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, file) = staged_and_unstaged_repository(&temp);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    // 列表快照仍显示未暂存修改；执行前外部把文件删除，形态不再是 modified。
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    std::fs::remove_file(repository.join("tracked.txt")).unwrap();
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert!(
        !repository.join("tracked.txt").exists(),
        "写前重检发现形态变化必须中止恢复"
    );
}

#[gpui::test]
fn commit_deleted_restores_index_version(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    std::fs::create_dir(&repository).unwrap();
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("gone.txt"), "indexed\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "gone.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    std::fs::remove_file(repository.join("gone.txt")).unwrap();
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let file = CanonicalPath::new(repo_root.as_path().join("gone.txt")).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert_eq!(
        std::fs::read_to_string(repository.join("gone.txt")).unwrap(),
        "indexed\n",
        "删除回滚必须从索引恢复"
    );
}

#[gpui::test]
fn commit_rollback_capability_union(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, _file) = staged_and_unstaged_repository(&temp);
    let project = repository.join("nested/project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("inside.txt"), "inside\n").unwrap();
    let outside =
        CanonicalPath::new(dunce::canonicalize(repository.join("tracked.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    clear_commit_notices(&root, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&outside, window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_none(),
        "项目根外目标没有写能力，不得打开确认面"
    );
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitWriteOutsideProject
    ));

    assert_eq!(
        std::fs::read_to_string(repository.join("tracked.txt")).unwrap(),
        "worktree\n",
        "项目根外目标没有写能力，不得回滚"
    );
}

#[gpui::test]
fn commit_unstaged_rename_rollback(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    std::fs::create_dir(&repository).unwrap();
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("old.txt"), "shared\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "old.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    std::fs::rename(repository.join("old.txt"), repository.join("new.txt")).unwrap();
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let old = CanonicalPath::new(repo_root.as_path().join("old.txt")).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&old, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert_eq!(
        std::fs::read_to_string(repository.join("old.txt")).unwrap(),
        "shared\n",
        "旧路径必须从索引恢复"
    );
    assert!(
        !repository.join("new.txt").exists(),
        "新路径工作区条目必须清除"
    );
    let status = super::gitshow::git(&repository, &["status", "--porcelain"]);
    assert!(
        status.stdout.is_empty(),
        "索引不得改变且工作区应回到干净状态"
    );
}

/// 回滚未暂存删除时，同内容镜像只在同一父目录内才可视为改名目标。
#[gpui::test]
fn unstaged_delete_rollback_never_removes_same_content_files_outside_the_parent(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    std::fs::create_dir(&repository).unwrap();
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(
        repository.join("old.txt"),
        "shared
",
    )
    .unwrap();
    super::gitshow::git(&repository, &["add", "--", "old.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    std::fs::remove_file(repository.join("old.txt")).unwrap();
    std::fs::create_dir(repository.join("sub")).unwrap();
    std::fs::write(
        repository.join("sub").join("new.txt"),
        "shared
",
    )
    .unwrap();
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let old = CanonicalPath::new(repo_root.as_path().join("old.txt")).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&old, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert_eq!(
        std::fs::read_to_string(repository.join("old.txt")).unwrap(),
        "shared
",
        "旧路径必须从索引恢复"
    );
    assert!(
        repository.join("sub").join("new.txt").exists(),
        "跨目录同内容文件不是改名目标，不得被回滚删除"
    );
}

/// 删除前必须经统一写授权：项目根外的同目录镜像不得被触碰。
#[gpui::test]
fn unstaged_delete_rollback_keeps_mirrors_outside_the_write_root(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::remove_file(repository.join("base.txt")).unwrap();
    let repo_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let base = CanonicalPath::new(repo_root.as_path().join("base.txt")).unwrap();
    // 项目根 = 仓库内的子目录；仓库根不在写授权内。
    let project = repository.join("project");
    std::fs::create_dir(&project).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    clear_commit_notices(&root, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&base, window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_none(),
        "项目根外目标没有写能力，不得打开确认面"
    );
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitWriteOutsideProject
    ));
    assert!(
        !repository.join("base.txt").exists(),
        "项目根外目标没有写能力，不得回滚"
    );
}

pub(super) struct FakeRecycleBin {
    pub(super) dir: std::path::PathBuf,
    pub(super) fail: bool,
}

impl crate::app_shell::file_operation_service::RecycleBin for FakeRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> std::io::Result<()> {
        if self.fail {
            return Err(std::io::Error::other("回收站不可用"));
        }
        std::fs::create_dir_all(&self.dir)?;
        let name = path.file_name().unwrap();
        std::fs::rename(path, self.dir.join(name))
    }
}

pub(super) fn delete_repository(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let repository = temp.path().join("repo");
    std::fs::create_dir(&repository).unwrap();
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("base.txt"), "base\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "base.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    repository
}

#[gpui::test]
fn commit_staged_added_delete_sequence(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::write(repository.join("added.txt"), "added\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "added.txt"]);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("added.txt")).unwrap()).unwrap();
    let recycle = temp.path().join("recycle");
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_file_operations_for_test(
            crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
                std::sync::Arc::new(FakeRecycleBin {
                    dir: recycle.clone(),
                    fail: false,
                }),
            ),
        );
    });
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_delete_row(&file, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");

    assert!(!repository.join("added.txt").exists(), "文件必须移入回收站");
    assert!(recycle.join("added.txt").exists(), "回收站必须收到文件");
    let indexed = super::gitshow::git(&repository, &["ls-files", "--", "added.txt"]);
    assert!(indexed.stdout.is_empty(), "取消暂存必须先于删除");
    let status = super::gitshow::git(&repository, &["status", "--porcelain"]);
    assert!(status.stdout.is_empty(), "删除后工作区应干净");
}

/// 删除必须先确认；取消零修改且不留下待永久确认状态。
#[gpui::test]
fn commit_delete_requires_confirmation_and_cancel_keeps_file(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::write(repository.join("untracked.txt"), "loose\n").unwrap();
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("untracked.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_delete_row(&file, window, cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_some(),
        "删除必须先显示确认面"
    );
    assert!(
        window.debug_bounds("commit-confirm-execute").is_some(),
        "干净目标使用执行按钮"
    );
    click_commit_confirmation(&mut window, "commit-confirm-cancel");
    assert!(
        repository.join("untracked.txt").exists(),
        "取消不得删除文件"
    );
    assert!(
        commit.read_with(cx, |view, _| view.commit_pending_permanent_path().is_none()),
        "取消不得留下永久删除确认"
    );
}

/// 脏 Document 选择“不保存并继续”：只执行已确认 Git 写，正文保留。
#[gpui::test]
fn commit_rollback_dirty_document_can_continue_without_saving(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, file) = staged_and_unstaged_repository(&temp);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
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
                "dirty draft\n",
                window,
                cx,
            );
        });
    });
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    draw_frame(&mut window);
    click_commit_confirmation(&mut window, "commit-confirm-discard");
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(repository.join("tracked.txt")).unwrap(),
        "staged\n",
        "不保存并继续必须执行回滚"
    );
    assert_eq!(
        editor.read_with(cx, |view, _| view.input_text_for_test()),
        "dirty draft\n",
        "未保存正文必须仍在编辑器中"
    );
}

/// 脏 Document 选择“保存并继续”：保存回执后才执行 Git 写。
#[gpui::test]
fn commit_rollback_dirty_document_saves_before_execution(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (repository, file) = staged_and_unstaged_repository(&temp);
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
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
                "dirty draft\n",
                window,
                cx,
            );
        });
    });
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_rollback(&file, window, cx));
    });
    draw_frame(&mut window);
    click_commit_confirmation(&mut window, "commit-confirm-save");
    for _ in 0..8 {
        window.run_until_parked();
        draw_frame(&mut window);
    }

    assert_eq!(
        std::fs::read_to_string(repository.join("tracked.txt")).unwrap(),
        "staged\n",
        "保存完成后回滚必须执行并恢复索引版本"
    );
    assert!(
        root.read_with(cx, |root, _| {
            root.documents
                .session(document)
                .is_some_and(|session| !session.is_dirty())
        }),
        "保存回执后才允许继续 Git 写，文档此时已清脏"
    );
}

/// 永久删除仍走统一计划/执行体：目录不得被递归删除，形态失配不得被
/// 当成可升级的回收站失败。
#[test]
fn permanent_delete_never_bypasses_the_shared_operation_executor() {
    use crate::app_shell::app_root::git_changes::{DeleteChangeKind, GitChangeError};
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::create_dir(repository.join("loose-dir")).unwrap();
    std::fs::write(
        repository.join("loose-dir").join("file.txt"),
        "x
",
    )
    .unwrap();
    let write_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let service = crate::app_shell::file_operation_service::FileOperationService::default();
    let result = crate::app_shell::app_root::git_changes::delete_change(
        &crate::git::GitFacade::default(),
        &write_root,
        &write_root,
        PROJECT_A.parse::<ProjectId>().unwrap(),
        &service,
        "loose-dir",
        DeleteChangeKind::Untracked,
        true,
        "test",
        crate::app_shell::authorization::current_generation(),
    );
    assert_eq!(result, Err(GitChangeError::Precondition));
    assert!(
        repository.join("loose-dir").join("file.txt").exists(),
        "永久删除不得递归移除目录"
    );
}

/// 回收站失败与形态失配必须分开归类：只有前者允许升级确认。
#[test]
fn recycle_unavailable_is_distinct_from_other_delete_failures() {
    use crate::app_shell::app_root::git_changes::{DeleteChangeKind, GitChangeError};
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::write(
        repository.join("loose.txt"),
        "loose
",
    )
    .unwrap();
    let write_root = CanonicalPath::new(dunce::canonicalize(&repository).unwrap()).unwrap();
    let service =
        crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
            std::sync::Arc::new(FakeRecycleBin {
                dir: temp.path().join("recycle"),
                fail: true,
            }),
        );
    let error = crate::app_shell::app_root::git_changes::delete_change(
        &crate::git::GitFacade::default(),
        &write_root,
        &write_root,
        PROJECT_A.parse::<ProjectId>().unwrap(),
        &service,
        "loose.txt",
        DeleteChangeKind::Untracked,
        false,
        "test",
        crate::app_shell::authorization::current_generation(),
    )
    .unwrap_err();
    assert_eq!(error, GitChangeError::RecycleUnavailable);
    assert!(repository.join("loose.txt").exists(), "失败不得删除文件");
    let error = crate::app_shell::app_root::git_changes::delete_change(
        &crate::git::GitFacade::default(),
        &write_root,
        &write_root,
        PROJECT_A.parse::<ProjectId>().unwrap(),
        &service,
        "missing.txt",
        DeleteChangeKind::Untracked,
        false,
        "test",
        crate::app_shell::authorization::current_generation(),
    )
    .unwrap_err();
    assert_eq!(error, GitChangeError::Precondition);
}

/// 永久删除只允许由「回收站不可用」这一种失败升级；其他失败保留原因，
/// 不得借第二次确认绕过身份与授权复核。
#[test]
fn permanent_retry_is_offered_only_for_recycle_unavailable() {
    use crate::app_shell::app_root::git_changes::GitChangeError;
    let ok: Result<(), GitChangeError> = Ok(());
    assert!(!super::super::commit::offers_permanent_retry(&ok, false));
    for error in [
        GitChangeError::Precondition,
        GitChangeError::Unauthorized,
        GitChangeError::Failed,
    ] {
        assert!(
            !super::super::commit::offers_permanent_retry(&Err(error), false),
            "非回收站失败不得升级为永久删除: {error:?}"
        );
    }
    assert!(super::super::commit::offers_permanent_retry(
        &Err(GitChangeError::RecycleUnavailable),
        false
    ));
    assert!(
        !super::super::commit::offers_permanent_retry(
            &Err(GitChangeError::RecycleUnavailable),
            true
        ),
        "已是永久删除时不得再次升级"
    );
}

#[gpui::test]
fn commit_untracked_permanent_delete_requires_confirmation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let repository = delete_repository(&temp);
    std::fs::write(repository.join("untracked.txt"), "loose\n").unwrap();
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("untracked.txt")).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_file_operations_for_test(
            crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
                std::sync::Arc::new(FakeRecycleBin {
                    dir: temp.path().join("recycle"),
                    fail: true,
                }),
            ),
        );
    });
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.update(|window, cx| {
        commit.update(cx, |view, cx| view.commit_delete_row(&file, window, cx));
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    assert!(
        repository.join("untracked.txt").exists(),
        "回收站不可用时不得静默永久删除"
    );
    let pending = window.update(|_, cx| {
        commit
            .read(cx)
            .commit_pending_permanent_path()
            .map(|path| path.as_path().to_path_buf())
    });
    assert_eq!(
        pending.as_deref(),
        Some(file.as_path()),
        "回收站失败必须记录待永久确认目标"
    );

    window.update(|window, cx| {
        commit.update(cx, |view, cx| {
            view.commit_force_delete_row(&file, window, cx);
        });
    });
    click_commit_confirmation(&mut window, "commit-confirm-execute");
    assert!(
        !repository.join("untracked.txt").exists(),
        "显式确认后永久删除"
    );
}

/// Commit 行单选必须有可见选中态，Enter 必须走同一行激活链。
#[gpui::test]
fn commit_selected_row_is_visible_and_enter_opens(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    let row = window
        .debug_bounds("commit-row-first.txt")
        .expect("Commit 行必须渲染");
    window.simulate_click(row.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_some(),
        "单击行必须显示选中态"
    );

    window.simulate_keystrokes("enter");
    window.run_until_parked();
    draw_frame(&mut window);
    root.read_with(cx, |root, cx| {
        assert!(
            root.projects[&project_id(PROJECT_A)]
                .read(cx)
                .panels
                .values()
                .any(|panel| matches!(panel.content, PanelContent::Diff(_))),
            "Enter 必须打开选中行的 Diff"
        );
    });
}

/// 行菜单锚定指针、Escape 收合，并为不可回滚行显示禁用原因。
#[gpui::test]
fn commit_row_menu_exposes_actions_with_reasons(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(
        repository.join("first.txt"),
        "changed
",
    )
    .unwrap();
    std::fs::write(
        repository.join("untracked.txt"),
        "new
",
    )
    .unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    let row = window
        .debug_bounds("commit-row-untracked.txt")
        .expect("未跟踪行必须渲染");
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    let menu = window
        .debug_bounds("commit-menu")
        .expect("右键必须打开行菜单");
    assert!(
        menu.origin.x >= row.center().x - px(2.0)
            && menu.origin.x <= row.center().x + px(2.0)
            && menu.origin.y >= row.center().y - px(2.0)
            && menu.origin.y <= row.center().y + px(2.0),
        "菜单必须锚定右键指针: pointer={:?} menu={menu:?}",
        row.center()
    );
    assert!(
        window.debug_bounds("commit-menu-rollback-reason").is_some(),
        "不可回滚行必须就近说明原因"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-menu").is_none(),
        "Escape 必须收合行菜单"
    );
}

/// 启用项不得误渲染原因；不可回滚/删除行仍就近说明原因。
#[gpui::test]
fn commit_menu_renders_reasons_only_for_disabled_items(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    std::fs::write(repository.join("untracked.txt"), "new\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    let untracked = window
        .debug_bounds("commit-row-untracked.txt")
        .expect("未跟踪行必须渲染");
    window.simulate_mouse_down(untracked.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(untracked.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    for selector in [
        "commit-menu-open",
        "commit-menu-delete",
        "commit-menu-copy-path",
        "commit-menu-copy-relative-path",
        "commit-menu-refresh",
    ] {
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
    assert!(
        window.debug_bounds("commit-menu-rollback-reason").is_some(),
        "不可回滚行必须显示原因"
    );
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    let modified = window
        .debug_bounds("commit-row-first.txt")
        .expect("修改行必须渲染");
    window.simulate_mouse_down(modified.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(modified.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    for selector in [
        "commit-menu-open",
        "commit-menu-rollback",
        "commit-menu-copy-path",
        "commit-menu-copy-relative-path",
        "commit-menu-refresh",
    ] {
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
    assert!(
        window.debug_bounds("commit-menu-delete-reason").is_some(),
        "不可删除行必须显示原因"
    );
}

pub(super) fn clear_commit_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

pub(super) fn poll_commit_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
}

pub(super) fn has_commit_notice(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    message: crate::i18n::Message,
) -> bool {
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

/// Commit 键盘动作与菜单共用可用态：不可用时阻断并投递同因 typed 提示。
#[gpui::test]
fn commit_keyboard_blocked_actions_notify_and_do_nothing(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    std::fs::write(repository.join(".git/info/exclude"), "ignored.txt\n").unwrap();
    std::fs::write(repository.join("ignored.txt"), "ignored\n").unwrap();
    std::fs::write(repository.join("untracked.txt"), "untracked\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let _commit = open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    // 未跟踪行不可回滚：Ctrl+R 阻断并提示，但 Delete 可用。
    let untracked = window
        .debug_bounds("commit-row-untracked.txt")
        .expect("未跟踪行必须渲染");
    window.simulate_click(untracked.center(), Modifiers::default());
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    window.simulate_keystrokes("ctrl-r");
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-dialog").is_none());
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitRollbackDisabled
    ));
    clear_commit_notices(&root, cx);
    window.simulate_keystrokes("delete");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_some(),
        "未跟踪行 Delete 仍可用"
    );
    click_commit_confirmation(&mut window, "commit-confirm-cancel");

    // 已跟踪修改行不可删除：Delete 阻断并提示。
    let modified = window
        .debug_bounds("commit-row-first.txt")
        .expect("修改行必须渲染");
    window.simulate_click(modified.center(), Modifiers::default());
    draw_frame(&mut window);
    clear_commit_notices(&root, cx);
    window.simulate_keystrokes("delete");
    draw_frame(&mut window);
    assert!(window.debug_bounds("commit-confirm-dialog").is_none());
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitMenuDisabled
    ));
    clear_commit_notices(&root, cx);
    window.simulate_keystrokes("ctrl-r");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-confirm-dialog").is_some(),
        "可回滚行 Ctrl+R 仍打开确认面"
    );
    click_commit_confirmation(&mut window, "commit-confirm-cancel");

    // 忽略行不可打开：Enter 阻断并提示，不产生 Diff 面板。
    let show_ignored = window
        .debug_bounds("commit-show-ignored")
        .expect("忽略开关必须渲染");
    window.simulate_click(show_ignored.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();
    let ignored = window
        .debug_bounds("commit-row-ignored.txt")
        .expect("忽略行必须渲染");
    window.simulate_click(ignored.center(), Modifiers::default());
    draw_frame(&mut window);
    let panels_before = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter(|panel| matches!(panel.content, PanelContent::Diff(_)))
            .count()
    });
    clear_commit_notices(&root, cx);
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();
    let panels_after = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .filter(|panel| matches!(panel.content, PanelContent::Diff(_)))
            .count()
    });
    assert_eq!(panels_after, panels_before, "忽略行 Enter 不得打开 Diff");
    poll_commit_notices(&root, cx);
    assert!(has_commit_notice(
        &root,
        cx,
        crate::i18n::Message::CommitMenuDisabled
    ));
}

/// Up/Down 在可见行间移动选中，视觉选中态与 Enter 共用同一选中事实。
#[gpui::test]
fn commit_arrow_keys_move_selection(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    std::fs::write(repository.join("second.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    draw_frame(&mut window);

    let first = window
        .debug_bounds("commit-row-first.txt")
        .expect("Commit 行必须渲染");
    window.simulate_click(first.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_some(),
        "单击后 first.txt 选中"
    );

    window.simulate_keystrokes("down");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-second.txt")
            .is_some(),
        "Down 必须移到下一可见行"
    );

    window.simulate_keystrokes("up");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_some(),
        "Up 必须回到上一可见行"
    );
}

/// 非仓库项目没有变更时显示 typed 空态，而不是停在加载态。
#[gpui::test]
fn commit_empty_project_renders_typed_empty_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    open_commit(&root, &mut window, cx);
    for _ in 0..20 {
        window.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        window.debug_bounds("commit-empty").is_some(),
        "无变更时必须显示空态"
    );
    assert!(
        window.debug_bounds("commit-loading").is_none(),
        "读取结算后不得残留加载态"
    );
}

/// 首载失败必须显示错误与重试，不得伪装成「无变更」；重试走同一刷新入口。
#[gpui::test]
fn commit_initial_failure_shows_error_and_retry(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    window.update(|_, cx| {
        commit.update(cx, |view, cx| {
            view.inject_commit_status_failure_for_test(true, cx);
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-status-error").is_some(),
        "首载失败必须显示错误态"
    );
    assert!(
        window.debug_bounds("commit-status-retry").is_some(),
        "失败态必须提供重试入口"
    );
    assert!(
        window.debug_bounds("commit-empty").is_none(),
        "失败不得显示「无变更」"
    );

    let retry = window.debug_bounds("commit-status-retry").unwrap();
    window.simulate_click(retry.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("commit-row-first.txt").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "重试必须重新读取并显示真实行"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        window.debug_bounds("commit-status-error").is_none(),
        "重试成功后错误态必须消失"
    );
}

/// 旧数据读取失败保留列表并显示 stale 与刷新入口。
#[gpui::test]
fn commit_stale_status_exposes_refresh_entry(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    window.update(|_, cx| {
        commit.update(cx, |view, cx| {
            view.inject_commit_status_failure_for_test(false, cx);
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-stale").is_some(),
        "有旧数据时读取失败必须标记过期"
    );
    assert!(
        window.debug_bounds("commit-stale-retry").is_some(),
        "过期标记必须提供刷新入口"
    );
    assert!(
        window.debug_bounds("commit-row-first.txt").is_some(),
        "失败不得清空旧列表"
    );

    let retry = window.debug_bounds("commit-stale-retry").unwrap();
    window.simulate_click(retry.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("commit-stale").is_none() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "刷新成功后过期标记必须消失"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 过滤无结果显示 typed 无匹配与清除动作，不显示空分组；清除后恢复行。
#[gpui::test]
fn commit_filter_no_match_shows_typed_empty_state(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    let commit = open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    let input = commit
        .read_with(cx, |view, _| view.commit_filter_input())
        .expect("过滤输入必须存在");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("zzz-no-match".to_owned(), window, cx);
        });
        commit.update(cx, |view, cx| view.commit_set_filter("zzz-no-match", cx));
    });
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-filter-empty").is_some(),
        "过滤无结果必须显示 typed 空态"
    );
    assert!(
        window.debug_bounds("commit-group-0").is_none(),
        "过滤无结果不得显示空分组"
    );
    assert!(
        window.debug_bounds("commit-empty").is_none(),
        "过滤无结果不得复用「无变更」空态"
    );

    let clear = window.debug_bounds("commit-filter-clear").unwrap();
    window.simulate_click(clear.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-filter-empty").is_none(),
        "清除过滤后空态必须消失"
    );
    assert!(
        window.debug_bounds("commit-row-first.txt").is_some(),
        "清除过滤后行必须恢复"
    );
}

/// Home/End/PageUp/PageDown 在可见行间移动选中。
#[gpui::test]
fn commit_home_end_and_page_keys_move_selection(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    std::fs::write(repository.join("second.txt"), "changed\n").unwrap();
    std::fs::write(repository.join("third.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    let first = window.debug_bounds("commit-row-first.txt").unwrap();
    window.simulate_click(first.center(), Modifiers::default());
    draw_frame(&mut window);

    window.simulate_keystrokes("end");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-third.txt")
            .is_some(),
        "End 必须移到末行"
    );

    window.simulate_keystrokes("home");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_some(),
        "Home 必须移到首行"
    );

    window.simulate_keystrokes("pagedown");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_none(),
        "PageDown 必须离开首行"
    );

    window.simulate_keystrokes("pageup");
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("commit-row-selected-first.txt")
            .is_some(),
        "PageUp 必须回到首行"
    );
}

/// F5 刷新状态必须绕过短 TTL 缓存看到新文件。
#[gpui::test]
fn commit_f5_refreshes_status_and_bypasses_cache(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("commit-row-first.txt").is_some(),
        "初始状态必须有行"
    );

    std::fs::write(repository.join("fresh.txt"), "new\n").unwrap();
    window.simulate_keystrokes("f5");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("commit-row-fresh.txt").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "F5 必须刷新 Git 状态并显示新文件"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Commit 无就绪根时同样显示 typed 空态与动作。
#[gpui::test]
fn commit_no_ready_root_offers_navigation_and_refresh(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("commit-root-probe");
    std::fs::create_dir_all(&project).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    std::fs::remove_dir_all(&project).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.refresh_navigation_runtime(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("commit-no-ready-root").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "根失效后 Commit 必须显示无就绪根空态"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(window.debug_bounds("commit-no-ready-root-nav").is_some());
    assert!(
        window
            .debug_bounds("commit-no-ready-root-refresh")
            .is_some()
    );
}

/// 复制绝对路径使用 Windows 原生分隔符，复制相对路径保持仓库根相对。
#[gpui::test]
fn commit_copy_paths_use_native_absolute_and_repository_relative(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let expected_absolute =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap())
            .unwrap()
            .as_path()
            .to_string_lossy()
            .into_owned();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    let row = window
        .debug_bounds("commit-row-first.txt")
        .expect("Commit 行必须渲染");
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    let menu = window.debug_bounds("commit-menu").expect("行菜单必须渲染");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    draw_frame(&mut window);
    let copy_absolute = window
        .debug_bounds("commit-menu-copy-path")
        .expect("行菜单必须提供复制绝对路径");
    window.simulate_click(copy_absolute.center(), Modifiers::default());
    draw_frame(&mut window);
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some(expected_absolute.as_str()));
    assert!(
        window.debug_bounds("side-view-copy-feedback").is_some(),
        "Commit 复制路径成功必须显示确认"
    );

    let row = window
        .debug_bounds("commit-row-first.txt")
        .expect("Commit 行必须渲染");
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    let menu = window.debug_bounds("commit-menu").expect("行菜单必须渲染");
    window.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    draw_frame(&mut window);
    let copy_relative = window
        .debug_bounds("commit-menu-copy-relative-path")
        .expect("行菜单必须提供复制相对路径");
    window.simulate_click(copy_relative.center(), Modifiers::default());
    draw_frame(&mut window);
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("first.txt"));
}

/// Commit 行采用共享布局：分组 chevron 图标、类型图标列、名称与行尾状态字母。
#[gpui::test]
fn commit_rows_and_group_headers_use_shared_visual_layout(cx: &mut TestAppContext) {
    let (_temp, repository, _binding) = super::gitshow::repository();
    std::fs::write(repository.join("first.txt"), "changed\n").unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, repository.to_str().unwrap());
    open_commit(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    assert!(
        window.debug_bounds("commit-chevron-0").is_some(),
        "分组标题必须使用 chevron 图标"
    );
    let row = window
        .debug_bounds("commit-row-first.txt")
        .expect("Commit 行必须渲染");
    let icon = window
        .debug_bounds("commit-icon-first.txt")
        .expect("文件行必须渲染类型图标");
    let label = window
        .debug_bounds("commit-row-idle-first.txt")
        .expect("文件行名称区域必须渲染");
    let status = window
        .debug_bounds("commit-status-first.txt")
        .expect("状态字母必须在行尾独立渲染");
    let tolerance = px(0.6);
    assert!((icon.origin.x - row.origin.x - px(8.0)).abs() < tolerance);
    assert!((icon.size.width - px(16.0)).abs() < tolerance);
    assert!((label.origin.x - icon.origin.x - px(20.0)).abs() < tolerance);
    assert!(status.origin.x > label.origin.x, "状态字母必须位于名称之后");
}
