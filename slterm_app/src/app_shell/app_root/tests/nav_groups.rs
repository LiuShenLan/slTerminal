//! Agent 历史路径分组：零项目分组、排序、展开持久化与搜索展开。

use super::*;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

fn session_home(temp: &Path) -> std::path::PathBuf {
    let home = temp.join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    home
}

fn claude_dir(home: &Path) -> std::path::PathBuf {
    home.join(".claude").join("projects").join("D--project")
}

/// 写一条带真实修改时间的 claude 会话；cwd 原样写入记录。
fn write_session(dir: &Path, name: &str, title: &str, cwd: Option<&str>, modified_secs: u64) {
    let mut body = serde_json::json!({"type": "summary", "summary": title});
    if let Some(cwd) = cwd {
        body["cwd"] = serde_json::json!(cwd);
    }
    let path = dir.join(name);
    std::fs::write(&path, body.to_string() + "\n").unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(modified_secs))
        .unwrap();
}

fn row_index(root: &Entity<AppRoot>, cx: &TestAppContext, title: &str) -> usize {
    root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == title)
            .expect("历史行必须被扫描")
    })
}

fn row_group_key(root: &Entity<AppRoot>, cx: &TestAppContext, title: &str) -> String {
    root.read_with(cx, |root, _| {
        let row = root
            .agent_history
            .iter()
            .find(|row| row.title == title)
            .expect("历史行必须被扫描");
        slterm_path::lexical_key(
            row.group_root
                .as_ref()
                .expect("带 cwd 的会话必须带分组根")
                .as_path(),
        )
    })
}

fn row_selector(index: usize) -> &'static str {
    Box::leak(format!("agent-history-row-{index}").into_boxed_str())
}

fn path_group_selector(key: &str) -> &'static str {
    Box::leak(format!("agent-history-path-{key}").into_boxed_str())
}

fn pump(window: &mut VisualTestContext, cx: &TestAppContext) {
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(window);
}

/// 零项目时按仓库根形成路径分组；路径未知固定末尾且默认展开。
#[gpui::test]
fn history_without_projects_groups_by_repo_root_with_unknown_last(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let claude = claude_dir(&home);
    let alpha = temp.path().join("alpha");
    std::fs::create_dir_all(alpha.join(".git")).unwrap();
    let alpha_cwd = alpha.join("src");
    std::fs::create_dir_all(&alpha_cwd).unwrap();
    let beta = temp.path().join("beta");
    std::fs::create_dir_all(beta.join(".git")).unwrap();
    let beta_cwd = beta.join("src");
    std::fs::create_dir_all(&beta_cwd).unwrap();
    write_session(
        &claude,
        "alpha.jsonl",
        "阿尔法",
        Some(alpha_cwd.to_str().unwrap()),
        2_000,
    );
    write_session(
        &claude,
        "beta.jsonl",
        "贝塔",
        Some(beta_cwd.to_str().unwrap()),
        3_000,
    );
    write_session(&claude, "unknown.jsonl", "未知目录", None, 1_000);

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);

    let alpha_key = row_group_key(&root, cx, "阿尔法");
    let beta_key = row_group_key(&root, cx, "贝塔");
    assert_ne!(alpha_key, beta_key, "不同仓库根必须是不同分组");
    let alpha_header = path_group_selector(&alpha_key);
    let beta_header = path_group_selector(&beta_key);
    let alpha_bounds = window.debug_bounds(alpha_header).expect("仓库分组必须渲染");
    let beta_bounds = window.debug_bounds(beta_header).expect("仓库分组必须渲染");
    assert!(
        beta_bounds.origin.y < alpha_bounds.origin.y,
        "路径分组必须按组内最近会话时间降序"
    );
    let unknown_bounds = window
        .debug_bounds("agent-history-path-unknown")
        .expect("路径未知分组必须渲染");
    assert!(
        unknown_bounds.origin.y > alpha_bounds.origin.y,
        "路径未知分组固定在末尾"
    );
    let alpha_row = row_selector(row_index(&root, cx, "阿尔法"));
    assert!(
        window.debug_bounds(alpha_row).is_some(),
        "路径分组首次出现必须默认展开"
    );
    assert!(
        window
            .debug_bounds(row_selector(row_index(&root, cx, "未知目录")))
            .is_some(),
        "路径未知分组首次出现必须默认展开"
    );

    click_selector(&mut window, alpha_header);
    view.read_with(cx, |view, _| {
        let slterm_sidebar::SideViewState::AgentHistory(state) = &view.state else {
            panic!("历史视图必须持有 AgentHistory 状态");
        };
        assert!(
            !state
                .path(&alpha_key)
                .expect("折叠必须写入路径分区")
                .expanded(),
            "点击路径分组标题必须持久化折叠状态"
        );
    });
    assert!(
        window.debug_bounds(alpha_row).is_none(),
        "折叠后的路径分组不得渲染行"
    );
}

/// 大小写、斜杠方向与末尾分隔符差异不得分裂路径分组。
#[gpui::test]
fn history_path_groups_merge_case_and_separator_variants(cx: &mut TestAppContext) {
    if !cfg!(windows) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let claude = claude_dir(&home);
    let repo = temp.path().join("Repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("Sub")).unwrap();
    let mixed = format!("{}/Sub", repo.display());
    let lowered = format!("{}\\sub", repo.display().to_string().to_lowercase());
    write_session(&claude, "mixed.jsonl", "混合写法", Some(&mixed), 2_000);
    write_session(&claude, "lower.jsonl", "小写写法", Some(&lowered), 1_000);

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);

    let mixed_key = row_group_key(&root, cx, "混合写法");
    let lower_key = row_group_key(&root, cx, "小写写法");
    assert_eq!(mixed_key, lower_key, "词法差异必须归一到同一路径分组键");
    assert!(
        window
            .debug_bounds(path_group_selector(&mixed_key))
            .is_some(),
        "归一后的路径分组必须渲染"
    );
    assert!(
        window
            .debug_bounds(row_selector(row_index(&root, cx, "混合写法")))
            .is_some()
            && window
                .debug_bounds(row_selector(row_index(&root, cx, "小写写法")))
                .is_some(),
        "同一分组下的两行都必须渲染"
    );
}

/// 项目归属优先于路径分组，项目分组跟随导航顺序。
#[gpui::test]
fn history_projects_precede_path_groups_in_navigation_order(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let claude = claude_dir(&home);
    let project_a = temp.path().join("project-a");
    let project_b = temp.path().join("project-b");
    std::fs::create_dir_all(project_a.join("src")).unwrap();
    std::fs::create_dir_all(project_b.join("src")).unwrap();
    write_session(
        &claude,
        "a.jsonl",
        "项目甲",
        Some(project_a.join("src").to_str().unwrap()),
        2_000,
    );
    write_session(
        &claude,
        "b.jsonl",
        "项目乙",
        Some(project_b.join("src").to_str().unwrap()),
        3_000,
    );

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    pump(&mut window, cx);
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);

    let group_a: &'static str =
        Box::leak(format!("agent-history-group-{}", project_id(PROJECT_A)).into_boxed_str());
    let group_b: &'static str =
        Box::leak(format!("agent-history-group-{}", project_id(PROJECT_B)).into_boxed_str());
    let a_bounds = window.debug_bounds(group_a).expect("项目甲分组必须渲染");
    let b_bounds = window.debug_bounds(group_b).expect("项目乙分组必须渲染");
    assert!(
        a_bounds.origin.y < b_bounds.origin.y,
        "项目分组必须跟随导航顺序"
    );
    let key_a = row_group_key(&root, cx, "项目甲");
    assert!(
        window.debug_bounds(path_group_selector(&key_a)).is_none(),
        "已归属项目的会话不得再形成路径分组"
    );
}

/// 搜索归一斜杠与大小写，并强制展开命中的路径分组。
#[gpui::test]
fn history_search_forces_path_group_expansion_and_matches_normalized_paths(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let claude = claude_dir(&home);
    let repo = temp.path().join("SearchRepo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let deep = repo.join("Nested");
    std::fs::create_dir_all(&deep).unwrap();
    write_session(
        &claude,
        "search.jsonl",
        "搜索目标",
        Some(deep.to_str().unwrap()),
        2_000,
    );

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    let key = row_group_key(&root, cx, "搜索目标");
    let header = path_group_selector(&key);
    click_selector(&mut window, header);

    let row = row_selector(row_index(&root, cx, "搜索目标"));
    assert!(window.debug_bounds(row).is_none(), "折叠后的分组不得显示行");
    let query = key.replace('/', "\\").to_uppercase();
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_history_set_filter(&query, cx);
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds(row).is_some(),
        "搜索必须强制展开命中的路径分组并归一斜杠与大小写"
    );
}

/// 路径分组恢复确认以仓库根建项目，会话 cwd 只作为终端目录。
#[gpui::test]
fn history_path_group_restore_confirms_repo_root_and_opens_session_cwd(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let home = session_home(temp.path());
    let claude = claude_dir(&home);
    let repo = temp.path().join("RestoreRepo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let cwd = repo.join("src");
    std::fs::create_dir_all(&cwd).unwrap();
    write_session(
        &claude,
        "restore-repo.jsonl",
        "恢复仓库",
        Some(cwd.to_str().unwrap()),
        2_000,
    );

    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    let _view = open_agent_history(&root, &mut window, cx);
    pump(&mut window, cx);
    let index = row_index(&root, cx, "恢复仓库");
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(index, window, cx).unwrap();
        });
    });
    draw_frame(&mut window);

    let (project_root, session_cwd) = root
        .read_with(cx, |root, _| root.nav_restore_confirm_roots_for_test())
        .expect("未归属路径分组必须打开确认面");
    let expected_repo = CanonicalPath::new(dunce::canonicalize(&repo).unwrap()).unwrap();
    let expected_cwd = CanonicalPath::new(dunce::canonicalize(&cwd).unwrap()).unwrap();
    assert_eq!(
        project_root, expected_repo,
        "确认面目标根必须是仓库根而不是会话 cwd"
    );
    assert_eq!(session_cwd, expected_cwd);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.accept_nav_restore_confirm(window, cx).unwrap();
        });
    });
    pump(&mut window, cx);
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    root.read_with(cx, |root, _| {
        let project = root
            .snapshot()
            .registry()
            .projects()
            .iter()
            .find(|project| project.root() == &expected_repo)
            .expect("确认后必须创建仓库根项目");
        let terminal = root
            .snapshot()
            .terminals()
            .find(|terminal| terminal.project_id() == project.id())
            .expect("确认后必须创建终端");
        assert_eq!(
            terminal.cwd(),
            &expected_cwd,
            "终端 cwd 必须保留会话真实目录"
        );
    });
}
