//! 侧栏导航与历史恢复不变量：回退提示、越界拒绝、重复请求、焦点与删除收敛。

use super::harness::{open_agent_history, open_root_with_windows};
use super::nav::open_nav;
use super::*;
use gpui::Focusable as _;

fn language_text(cx: &TestAppContext, message: crate::i18n::Message) -> String {
    cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    })
}

fn write_claude_session(home: &std::path::Path, name: &str, title: &str, cwd: &std::path::Path) {
    let directory = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join(name),
        serde_json::json!({
            "type": "summary",
            "summary": title,
            "cwd": cwd.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
}

fn wait_history_row(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    title: &str,
) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(window);
        if let Some(index) = root.read_with(cx, |root, _| {
            root.agent_history.iter().position(|row| row.title == title)
        }) {
            return index;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "历史扫描必须发现会话: {title}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn wait_terminals(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    expected: usize,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(window);
        if root.read_with(cx, |root, _| root.snapshot().terminals().count()) >= expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "历史恢复必须完成终端创建"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn restore_row_by_enter(window: &mut VisualTestContext, index: usize) {
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let bounds = window.debug_bounds(selector).expect("历史行必须渲染");
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
    window.simulate_keystrokes("enter");
}

fn poll_notices(root: &Entity<AppRoot>, window: &mut VisualTestContext, cx: &TestAppContext) {
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
        window.update(|_, app| {
            root.update(app, |root, cx| root.poll_in_app_notices(cx));
        });
        draw_frame(window);
    }
}

fn has_notice(root: &Entity<AppRoot>, cx: &TestAppContext, message: crate::i18n::Message) -> bool {
    let expected = language_text(cx, message);
    root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .any(|notice| notice.text == expected)
    })
}

/// cwd 失效时回退项目根并明确提示，不得伪装成功或重定位文案。
#[gpui::test]
fn history_restore_missing_cwd_falls_back_to_project_root_with_warning(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let gone_cwd = project_dir.join("deleted-cwd");
    let home = temp.path().join("home");
    write_claude_session(&home, "missing-cwd.jsonl", "回退会话", &gone_cwd);
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    let project_root = root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .root()
            .clone()
    });
    let _view = open_agent_history(&root, &mut window, cx);
    let index = wait_history_row(&root, &mut window, cx, "回退会话");
    restore_row_by_enter(&mut window, index);
    wait_terminals(&root, &mut window, cx, 1);
    poll_notices(&root, &mut window, cx);

    root.read_with(cx, |root, _| {
        let terminal = root
            .snapshot()
            .terminals()
            .find(|terminal| terminal.project_id() == project_id(PROJECT_A))
            .expect("回退必须创建终端");
        assert_eq!(terminal.cwd(), &project_root, "cwd 失效必须回退真实项目根");
    });
    assert!(
        has_notice(&root, cx, crate::i18n::Message::NotifyTerminalCwdFallback),
        "回退项目根必须明确提示"
    );
    assert!(
        !has_notice(
            &root,
            cx,
            crate::i18n::Message::NotifyAgentHistoryRestoreSucceeded
        ),
        "回退不得伪装为成功恢复"
    );
}

#[cfg(windows)]
fn create_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("必须调用 cmd 创建 NTFS junction");
    assert!(status.success(), "Windows 必须能创建临时目录 junction");
}

#[cfg(windows)]
fn remove_junction(link: &std::path::Path) {
    let _ = std::fs::remove_dir(link);
}

/// 项目根内 junction 指向根外时历史恢复必须回退项目根，不得启动越界 cwd。
#[cfg(windows)]
#[gpui::test]
fn history_restore_rejects_junction_escape_from_project_root(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = project_dir.join("escape");
    create_junction(&link, &outside);
    let home = temp.path().join("home");
    write_claude_session(&home, "junction.jsonl", "越界会话", &link);
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    let project_root = root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .root()
            .clone()
    });
    let _view = open_agent_history(&root, &mut window, cx);
    let index = wait_history_row(&root, &mut window, cx, "越界会话");
    restore_row_by_enter(&mut window, index);
    wait_terminals(&root, &mut window, cx, 1);
    poll_notices(&root, &mut window, cx);

    root.read_with(cx, |root, _| {
        let terminal = root
            .snapshot()
            .terminals()
            .find(|terminal| terminal.project_id() == project_id(PROJECT_A))
            .expect("回退必须创建终端");
        assert_eq!(
            terminal.cwd(),
            &project_root,
            "junction 越界 cwd 必须回退项目根"
        );
        let outside_canonical = dunce::canonicalize(&outside).unwrap();
        assert_ne!(terminal.cwd().as_path(), outside_canonical);
    });
    assert!(
        has_notice(&root, cx, crate::i18n::Message::NotifyTerminalCwdFallback),
        "越界回退必须明确提示"
    );
    remove_junction(&link);
}

/// 历史恢复在途重复请求回报忙碌且无额外终端；根改绑后旧回执按陈旧拒绝。
#[gpui::test]
fn history_restore_duplicate_reports_busy_and_stale_receipt_is_rejected(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_b = temp.path().join("project-b");
    let project_b_new = temp.path().join("project-b-new");
    let project_a = temp.path().join("project-a");
    for dir in [&project_b, &project_b_new, &project_a] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let home = temp.path().join("home");
    write_claude_session(&home, "busy.jsonl", "忙碌会话", &project_b);
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    let _view = open_agent_history(&root, &mut window, cx);
    let index = wait_history_row(&root, &mut window, cx, "忙碌会话");
    let new_root = CanonicalPath::new(dunce::canonicalize(&project_b_new).unwrap()).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(index, window, cx).unwrap();
            assert_eq!(
                root.snapshot().registry().active(),
                Some(project_id(PROJECT_B)),
                "首次恢复必须激活目标项目"
            );
            root.handle_nav_restore_history(index, window, cx).unwrap();
            root.relocate_project_from_request(project_id(PROJECT_B), new_root.clone(), false, cx)
                .unwrap();
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        poll_notices(&root, &mut window, cx);
        let busy = has_notice(
            &root,
            cx,
            crate::i18n::Message::NotifyAgentHistoryRestoreBusy,
        );
        let stale = has_notice(
            &root,
            cx,
            crate::i18n::Message::NotifyAgentHistoryRestoreStale,
        );
        if busy && stale {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "重复请求必须提示忙碌，根改绑后的旧回执必须按陈旧拒绝"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        0,
        "陈旧回执不得创建终端"
    );
    assert!(
        !has_notice(
            &root,
            cx,
            crate::i18n::Message::NotifyAgentHistoryRestoreSucceeded
        ),
        "陈旧回执不得伪装成功"
    );
}

/// 过滤隐藏焦点行后焦点清空，Shift+F10 不得打开隐藏项目菜单。
#[gpui::test]
fn nav_filter_hiding_focused_row_clears_focus_and_blocks_menu(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    let view = open_nav(&root, &mut window, cx);
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("down");
    draw_frame(&mut window);
    view.read_with(cx, |view, _| {
        assert!(
            view.nav.as_ref().is_some_and(|nav| nav.focus.is_some()),
            "Down 必须建立项目焦点行"
        );
    });
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter("Beta".to_owned(), cx));
    });
    draw_frame(&mut window);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.nav.as_ref().and_then(|nav| nav.focus),
            None,
            "过滤隐藏焦点行后必须清空焦点"
        );
    });
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            window.focus(&handle, cx);
        }
    });
    window.simulate_keystrokes("shift-f10");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-project-menu").is_none(),
        "隐藏焦点不得打开项目菜单"
    );
}

/// 过滤输入聚焦时快捷键与行导航不得抢占输入。
#[gpui::test]
fn nav_input_focus_blocks_shortcuts_and_row_navigation(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    let view = open_nav(&root, &mut window, cx);
    let input = view
        .read_with(cx, |view, _| view.nav_filter_input())
        .expect("过滤输入必须存在");
    window.update(|window, cx| {
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    let active_before = root.read_with(cx, |root, _| root.snapshot().registry().active());
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    window.simulate_keystrokes("shift-f10");
    window.simulate_keystrokes("f5");
    draw_frame(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .nav
            .as_ref()
            .is_some_and(|nav| nav.focus.is_none())),
        "输入聚焦时方向键不得移动项目焦点"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        active_before,
        "输入聚焦时 Enter 不得激活项目"
    );
    assert!(
        window.debug_bounds("nav-project-menu").is_none(),
        "输入聚焦时 Shift+F10 不得打开菜单"
    );
    window.update(|window, cx| {
        assert!(
            input.read(cx).focus_handle(cx).is_focused(window),
            "快捷键不得抢走输入焦点"
        );
    });

    // 重命名输入聚焦时不抢占行导航与菜单。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_nav_rename(project_id(PROJECT_A), window, cx)
                .unwrap();
        });
    });
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("shift-f10");
    draw_frame(&mut window);
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input().is_some()),
        "重命名输入必须保留草稿"
    );
    assert!(
        view.read_with(cx, |view, _| view
            .nav
            .as_ref()
            .is_some_and(|nav| nav.focus.is_none())),
        "重命名输入聚焦时方向键不得移动项目焦点"
    );
    assert!(
        window.debug_bounds("nav-project-menu").is_none(),
        "重命名输入聚焦时 Shift+F10 不得打开菜单"
    );
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.finish_nav_rename(cx);
        });
    });
}

/// 重命名草稿与焦点注册同生命周期：隐藏、项目刷新与重复进入都不泄漏注册。
#[gpui::test]
fn nav_rename_draft_and_focus_registration_share_lifecycle(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/Alpha");
    add_project(&root, &mut window, PROJECT_B, "D:/work/Beta");
    let view = open_nav(&root, &mut window, cx);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_nav_rename(project_id(PROJECT_A), window, cx)
                .unwrap();
        });
    });
    assert!(
        root.read_with(cx, |root, _| root.nav_rename_focus.is_some()),
        "进入重命名必须注册焦点节点"
    );
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input().is_some()),
        "进入重命名必须创建草稿"
    );
    // 重复进入不得覆盖旧注册：先清理旧注册再建立新注册。
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_nav_rename(project_id(PROJECT_B), window, cx)
                .unwrap();
        });
    });
    assert!(
        root.read_with(cx, |root, _| root.nav_rename_focus.is_some()),
        "重复进入后仍只应有一个焦点注册"
    );
    // 过滤隐藏重命名草稿并清理焦点注册。
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter("Alpha".to_owned(), cx));
    });
    window.run_until_parked();
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input().is_none()),
        "过滤隐藏草稿后重命名必须取消"
    );
    assert!(
        root.read_with(cx, |root, _| root.nav_rename_focus.is_none()),
        "取消草稿后焦点注册必须清理"
    );

    // 清除过滤后重新进入，项目刷新移除项目同样取消草稿并清理注册。
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter(String::new(), cx));
    });
    draw_frame(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.begin_nav_rename(project_id(PROJECT_A), window, cx)
                .unwrap();
        });
    });
    assert!(root.read_with(cx, |root, _| root.nav_rename_focus.is_some()));
    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_projects(Vec::new(), cx));
    });
    window.run_until_parked();
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input().is_none()),
        "项目刷新移除重命名目标必须取消草稿"
    );
    assert!(
        root.read_with(cx, |root, _| root.nav_rename_focus.is_none()),
        "项目刷新取消草稿后焦点注册必须清理"
    );
}

/// 历史删除只按来源身份移除行，并按当前过滤可见顺序重选相邻行。
#[gpui::test]
fn history_delete_removes_source_identity_and_reselects_visible_neighbor(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let view = open_agent_history(&root, &mut window, cx);
    let row = |index: usize, title: &str| super::super::agent_history::AgentHistoryRow {
        title: title.to_owned(),
        kind: crate::ai_agents::AgentKind::Claude,
        session_id: format!("session-{index}"),
        cwd: Some(CanonicalPath::new("D:/work/a").unwrap()),
        group_root: None,
        resume: None,
        modified: std::time::SystemTime::UNIX_EPOCH,
        source_path: std::path::PathBuf::from(format!("C:/sessions/delete-{index}.jsonl")),
    };
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.agent_history = vec![row(0, "Hidden"), row(1, "Keep A"), row(2, "Keep B")];
            root.sync_agent_history(cx);
        });
        view.update(cx, |view, cx| view.agent_history_set_filter("keep", cx));
    });
    draw_frame(&mut window);
    let keep_a = window
        .debug_bounds("agent-history-row-1")
        .expect("命中行必须渲染");
    window.simulate_click(keep_a.center(), Modifiers::default());
    draw_frame(&mut window);
    assert_eq!(
        view.read_with(cx, |view, _| view.agent_history_selected_for_test()),
        Some(std::path::PathBuf::from("C:/sessions/delete-1.jsonl"))
    );
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.finish_nav_history_delete_for_test(
                std::path::PathBuf::from("C:/sessions/delete-1.jsonl"),
                Ok(()),
                cx,
            );
        });
    });
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root
            .agent_history
            .iter()
            .map(|row| row.source_path.clone())
            .collect::<Vec<_>>()),
        vec![
            std::path::PathBuf::from("C:/sessions/delete-0.jsonl"),
            std::path::PathBuf::from("C:/sessions/delete-2.jsonl"),
        ],
        "删除只能按来源路径移除对应行"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.agent_history_selected_for_test()),
        Some(std::path::PathBuf::from("C:/sessions/delete-2.jsonl")),
        "重选必须落到当前过滤可见的相邻行"
    );
}
