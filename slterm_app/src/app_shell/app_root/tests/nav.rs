//! 导航视图：项目列表、激活与统一移除守卫。

use super::*;

pub(super) fn open_nav(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.activate_side_view(SideViewId::Nav, window, cx)
        });
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::Nav).cloned().unwrap()
    })
}

#[gpui::test]
fn navigation_project_remove_uses_workspace_guard(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("nav-a");
    let project_b = temp.path().join("nav-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    let view = open_nav(&root, &mut window, cx);
    assert!(
        window.debug_bounds("nav-panel").is_some(),
        "导航视图必须真实渲染"
    );
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.nav.as_ref().map(|nav| nav.projects.len()),
            Some(2),
            "导航必须列出全部项目"
        );
    });

    let (first, second) = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let first = root.handle_nav_remove(project_id(PROJECT_A), window, cx);
            let second = root.handle_nav_remove(project_id(PROJECT_A), window, cx);
            (first, second)
        })
    });
    assert!(first.is_ok(), "首次导航移除必须打开二次确认: {first:?}");
    assert!(second.is_ok(), "重复移除只聚焦既有确认面: {second:?}");
    window
        .update(|window, cx| root.update(cx, |root, cx| root.accept_nav_remove_confirm(window, cx)))
        .expect("确认后必须进入统一关闭链");
    root.read_with(cx, |root, _| {
        assert!(
            !root.project_closes.is_empty(),
            "确认后必须登记未完成关闭事实"
        );
        assert!(
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .is_some(),
            "关闭在途时项目必须保留"
        );
    });
}

/// 导航项目行菜单是根重定位的真实入口：目录选择与真实解析走端口。
#[gpui::test]
fn nav_project_menu_relocates_to_picked_real_directory(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(Some(new.clone()));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    add_project(&root, &mut window, PROJECT_A, old.to_str().unwrap());
    let _view = open_nav(&root, &mut window, cx);

    let bounds = window.debug_bounds("nav-project-0").unwrap();
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-project-menu").is_some(),
        "右键项目行必须打开重定位菜单"
    );

    // 单项目时上移/下移禁用，键盘顺序为：重命名、定位、重定位、移除。
    for _ in 0..3 {
        window.simulate_keystrokes("down");
    }
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    cx.run_until_parked();

    let expected = CanonicalPath::new(dunce::canonicalize(&new).unwrap()).unwrap();
    assert_eq!(
        project_root(&root, cx, project_id(PROJECT_A)),
        expected,
        "菜单入口必须把项目根改绑到选定的真实目录"
    );
    assert_eq!(
        root.read_with(cx, |root, _| {
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .unwrap()
                .root_status()
        }),
        slterm_workspace::ProjectRootStatus::Ready
    );
}

fn project_root(root: &Entity<AppRoot>, cx: &TestAppContext, id: ProjectId) -> CanonicalPath {
    root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(id)
            .expect("项目必须存在")
            .root()
            .clone()
    })
}

/// 目录选择取消：项目根与状态不变。
#[gpui::test]
fn nav_project_menu_relocation_cancel_keeps_root(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    std::fs::create_dir_all(&old).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(None);
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    add_project(&root, &mut window, PROJECT_A, old.to_str().unwrap());
    let before = project_root(&root, cx, project_id(PROJECT_A));

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_project_relocation(project_id(PROJECT_A), window, cx);
        });
    });
    for _ in 0..3 {
        window.run_until_parked();
        cx.run_until_parked();
    }

    assert_eq!(project_root(&root, cx, project_id(PROJECT_A)), before);
    root.read_with(cx, |root, _| {
        assert!(root.pending_project_relocation.is_none());
        assert!(root.project_relocation_in_flight.is_none());
    });
}

/// 导航历史扫描：会话 cwd 词法归属到最深项目根。
#[gpui::test]
fn nav_history_scan_attributes_sessions_to_projects(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("history-session.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "历史任务",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }

    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-history-panel").is_some(),
        "历史行必须出现在导航树中"
    );
    root.read_with(cx, |root, _| {
        let row = root
            .agent_history
            .iter()
            .find(|row| row.title == "历史任务")
            .expect("扫描必须发现历史会话");
        let attributed = row.cwd.as_ref().and_then(|cwd| {
            super::super::navigation::deepest_project_for_cwd(
                root.snapshot()
                    .registry()
                    .projects()
                    .iter()
                    .map(|project| (project.id(), project.root())),
                cwd,
            )
        });
        assert_eq!(attributed, Some(project_id(PROJECT_A)));
        assert_eq!(
            row.cwd.as_ref().map(|cwd| cwd.as_path()),
            Some(project_dir.as_path())
        );
        assert!(row.resume.is_some(), "可恢复会话必须带恢复命令");
    });
}

/// 历史恢复生产入口：已归属会话在目标项目建终端并注入恢复命令。
#[gpui::test]
fn nav_history_restore_opens_terminal_with_resume_command(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("restore-session.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "恢复目标",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let _view = open_agent_history(&root, &mut window, cx);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "恢复目标")
            .expect("扫描必须发现历史会话")
    });

    let row_selector: &'static str =
        Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let row = window.debug_bounds(row_selector).expect("扫描行必须渲染");
    window.simulate_click(row.center(), Modifiers::default());
    draw_frame(&mut window);
    window.simulate_keystrokes("enter");
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }

    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.snapshot().registry().active(),
            Some(project_id(PROJECT_A))
        );
        let terminals = root
            .snapshot()
            .terminals()
            .filter(|terminal| terminal.project_id() == project_id(PROJECT_A))
            .collect::<Vec<_>>();
        assert_eq!(terminals.len(), 1, "恢复必须创建终端");
        assert_eq!(
            terminals[0].cwd().as_path(),
            project_dir.as_path(),
            "历史 cwd 可用时必须沿用"
        );
        let terminal_id = terminals[0].id();
        let (_, view) = root
            .terminal_panel(project_id(PROJECT_A), terminal_id, cx)
            .expect("恢复终端面板必须存在");
        view.read_with(cx, |view, _| {
            assert!(
                view.has_pending_agent_command_for_test(),
                "恢复命令必须在提示符或超时后注入"
            );
        });
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let expected = language_text(cx, crate::i18n::Message::NotifyAgentHistoryRestoreSucceeded);
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "终端创建且命令排队后必须立即反馈成功"
    );
}

fn scan_unowned_session(
    cx: &mut TestAppContext,
) -> (Entity<AppRoot>, VisualTestContext, tempfile::TempDir) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    let unowned = temp.path().join("unowned");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::create_dir_all(&unowned).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--unowned");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("unowned-session.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "未归属任务",
            "cwd": unowned.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let _ = open_agent_history(&root, &mut window, cx);
    (root, window, temp)
}

/// 真实导航删除入口：来源哈希、隔离副本、持久批次与导航隐藏一次闭合。
#[gpui::test]
fn nav_history_delete_quarantines_and_hides_session(cx: &mut TestAppContext) {
    let (root, mut window, paths, _home, source, _runtime) = quarantine_fixture(cx);
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现待删除会话")
    });

    delete_via_history_menu(&root, &mut window, cx, index);

    assert!(
        root.read_with(cx, |root, _| !root.quarantine.records.is_empty()),
        "删除入口必须形成持久隔离批次"
    );
    assert!(!source.exists(), "删除必须移走来源");
    let records = WorkspaceDatabase::open(&paths)
        .unwrap()
        .quarantine_records()
        .unwrap();
    assert_eq!(records.len(), 1, "删除必须写入持久批次记录");
    assert_eq!(
        records[0].status,
        crate::history_quarantine::BatchStatus::Completed
    );
    assert!(
        root.read_with(cx, |root, _| root
            .agent_history
            .iter()
            .all(|row| row.source_path != source)),
        "已隔离会话必须从导航隐藏"
    );
    assert!(
        window
            .debug_bounds("agent-history-quarantine-open")
            .is_some(),
        "存在批次时必须显示已删除会话入口"
    );
    assert!(
        std::fs::read_dir(paths.local_root().join("history-quarantine"))
            .unwrap()
            .next()
            .is_some(),
        "隔离根必须保留清单与副本"
    );
    let _ = paths;
}

/// 隔离区撤销：真实副本恢复来源，导航不再隐藏，持久状态推进为已撤销。
#[gpui::test]
fn nav_quarantine_undo_restores_deleted_session(cx: &mut TestAppContext) {
    let (root, mut window, paths, _home, source, _runtime) = quarantine_fixture(cx);
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现待删除会话")
    });
    invoke_delete(&root, &mut window, cx, index);
    open_quarantine(&root, &mut window, cx);
    assert!(
        selector_exists(&mut window, "nav-quarantine-undo-0"),
        "可撤销批次必须渲染撤销入口"
    );
    click_selector(&mut window, "nav-quarantine-undo-0");
    settle(&root, &mut window, cx);

    assert!(source.exists(), "撤销必须恢复来源");
    assert!(
        root.read_with(cx, |root, _| root
            .agent_history
            .iter()
            .any(|row| row.source_path == source)),
        "撤销后会话必须重新出现在导航"
    );
    let records = WorkspaceDatabase::open(&paths)
        .unwrap()
        .quarantine_records()
        .unwrap();
    assert_eq!(
        records[0].status,
        crate::history_quarantine::BatchStatus::Undone
    );
}

/// 永久删除必须经显式确认：点击删除只进入确认面，确认后才移除材料与记录。
#[gpui::test]
fn nav_quarantine_permanent_delete_requires_confirmation(cx: &mut TestAppContext) {
    let (root, mut window, paths, _home, source, _runtime) = quarantine_fixture(cx);
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现待删除会话")
    });
    invoke_delete(&root, &mut window, cx, index);
    // 模拟撤销窗口已过：到期后永久删除入口才允许出现。
    root.update(cx, |root, cx| {
        root.quarantine.records[0].completed_at =
            Some(std::time::SystemTime::now() - std::time::Duration::from_secs(10));
        root.sync_nav_quarantine(cx);
    });
    open_quarantine(&root, &mut window, cx);
    assert!(
        selector_exists(&mut window, "nav-quarantine-delete-0"),
        "到期批次必须渲染永久删除入口"
    );
    click_selector(&mut window, "nav-quarantine-delete-0");
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-quarantine-confirm").is_some(),
        "永久删除必须先显示确认面"
    );
    assert_eq!(quarantine_file_count(&paths), 2, "确认前不得移除清单或副本");

    click_selector(&mut window, "nav-quarantine-delete-confirm");
    settle(&root, &mut window, cx);

    assert_eq!(quarantine_file_count(&paths), 0, "确认后必须移除隔离材料");
    assert!(
        WorkspaceDatabase::open(&paths)
            .unwrap()
            .quarantine_records()
            .unwrap()
            .is_empty(),
        "确认后必须移除持久批次记录"
    );
}

/// 导出入口：后台选择目标并原子写入 ZIP；导出不清除隔离材料。
#[gpui::test]
fn nav_quarantine_export_writes_zip_without_clearing_material(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let target = temp.path().join("quarantine-export.zip");
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    let (root, mut window) = open_root_with_windows(cx, persistence, windows);
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    let source = claude.join("export-session.jsonl");
    std::fs::write(
        &source,
        serde_json::json!({
            "type": "summary",
            "summary": "导出目标",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    settle(&root, &mut window, cx);
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现导出会话")
    });
    invoke_delete(&root, &mut window, cx, index);
    open_quarantine(&root, &mut window, cx);
    assert!(
        selector_exists(&mut window, "nav-quarantine-export-0"),
        "隔离批次必须渲染导出入口"
    );
    click_selector(&mut window, "nav-quarantine-export-0");
    settle(&root, &mut window, cx);

    let bytes = std::fs::read(&target).expect("导出目标必须存在");
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    assert_eq!(
        quarantine_file_count(&paths),
        2,
        "导出本身不得清除清单或副本"
    );
}

pub(super) fn quarantine_fixture(
    cx: &mut TestAppContext,
) -> (
    Entity<AppRoot>,
    VisualTestContext,
    AppPaths,
    tempfile::TempDir,
    std::path::PathBuf,
    WorkspaceWriterRuntime,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _launcher) = open_root_with_persistence(cx, persistence);
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    let source = claude.join("delete-session.jsonl");
    std::fs::write(
        &source,
        serde_json::json!({
            "type": "summary",
            "summary": "删除目标",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    settle(&root, &mut window, cx);
    root.read_with(cx, |root, _| {
        assert!(root.quarantine_root.is_some(), "生产恢复必须提供隔离根")
    });
    (root, window, paths, temp, source, runtime)
}

fn quarantine_file_count(paths: &AppPaths) -> usize {
    let root = paths.local_root().join("history-quarantine");
    match std::fs::read_dir(root) {
        Ok(entries) => entries.flatten().count(),
        Err(_) => 0,
    }
}

fn selector_exists(window: &mut VisualTestContext, selector: &'static str) -> bool {
    draw_frame(window);
    window.debug_bounds(selector).is_some()
}

/// 导航历史单行菜单：右键行后经真实菜单入口删除。
fn delete_via_history_menu(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    index: usize,
) {
    draw_frame(window);
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少历史行 {selector}"));
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw_frame(window);
    assert!(
        window.debug_bounds("nav-history-menu").is_some(),
        "历史行右键必须打开单行菜单"
    );
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    settle(root, window, cx);
}

/// 导航删除的生产入口：先证明删除控件已渲染，再调用同一 AppRoot 命令。
fn invoke_delete(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    index: usize,
) {
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    assert!(selector_exists(window, selector), "导航行必须渲染");
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_delete_history(index, window, cx).unwrap();
        });
    });
    settle(root, window, cx);
}

fn open_quarantine(root: &Entity<AppRoot>, window: &mut VisualTestContext, cx: &TestAppContext) {
    assert!(
        selector_exists(window, "agent-history-quarantine-open"),
        "存在批次时必须渲染已删除会话入口"
    );
    click_selector(window, "agent-history-quarantine-open");
    settle(root, window, cx);
}

fn language_text(cx: &TestAppContext, message: crate::i18n::Message) -> String {
    cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    })
}

fn settle(root: &Entity<AppRoot>, window: &mut VisualTestContext, cx: &TestAppContext) {
    for _ in 0..10 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(window);
    }
    let _ = root;
}

/// 未归属会话必须先显示目标根确认，不得静默落到活跃项目。
#[gpui::test]
fn unowned_history_requires_explicit_confirmation(cx: &mut TestAppContext) {
    let (root, mut window, _temp) = scan_unowned_session(cx);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "未归属任务")
            .expect("扫描必须发现未归属会话")
    });
    let projects_before = root.read_with(cx, |root, _| root.snapshot().registry().projects().len());
    let terminals_before = root.read_with(cx, |root, _| root.snapshot().terminals().count());

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(index, window, cx).unwrap();
        });
    });
    draw_frame(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.nav_restore_confirm.is_some()),
        "未归属会话必须打开确认面"
    );
    assert!(
        window.debug_bounds("nav-restore-confirm").is_some(),
        "确认面必须真实绘制"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        projects_before,
        "确认前不得创建项目"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        terminals_before,
        "确认前不得创建终端"
    );

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.cancel_nav_restore_confirm(window, cx).unwrap();
        });
    });
    assert!(root.read_with(cx, |root, _| root.nav_restore_confirm.is_none()));
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        projects_before,
        "取消不得创建项目"
    );
}

/// 确认后才创建项目与终端，并注入恢复命令。
#[gpui::test]
fn unowned_history_confirm_creates_project_and_terminal(cx: &mut TestAppContext) {
    let (root, mut window, temp) = scan_unowned_session(cx);
    let unowned = temp.path().join("unowned");
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "未归属任务")
            .expect("扫描必须发现未归属会话")
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(index, window, cx).unwrap();
        });
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.accept_nav_restore_confirm(window, cx).unwrap();
        });
    });
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }

    root.read_with(cx, |root, cx| {
        let project = root
            .snapshot()
            .registry()
            .projects()
            .iter()
            .find(|project| project.root().as_path() == unowned.as_path())
            .expect("确认后必须创建目标根项目");
        let terminal = root
            .snapshot()
            .terminals()
            .find(|terminal| terminal.project_id() == project.id())
            .expect("确认后必须创建终端");
        assert_eq!(terminal.cwd().as_path(), unowned.as_path());
        let (_, view) = root
            .terminal_panel(project.id(), terminal.id(), cx)
            .expect("恢复终端面板必须存在");
        view.read_with(cx, |view, _| {
            assert!(
                view.has_pending_agent_command_for_test(),
                "未归属恢复同样必须注入恢复命令"
            );
        });
    });
}

/// 点击项目 × 只移除该项目，不得把项目激活事件一并派发。
#[gpui::test]
fn nav_remove_does_not_activate_project(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("nav-a");
    let project_b = temp.path().join("nav-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    let _view = open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        Some(project_id(PROJECT_B)),
        "前置活跃项目必须是最后添加的项目"
    );

    let remove = window
        .debug_bounds("nav-remove-0")
        .expect("项目移除按钮必须渲染");
    window.simulate_mouse_down(remove.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(remove.center(), MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        Some(project_id(PROJECT_B)),
        "点击 × 必须隔离项目行激活事件"
    );
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

/// Agent 历史是独立侧栏视图，不再混入项目导航。
#[gpui::test]
fn agent_history_is_a_registered_side_view(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let _view = open_agent_history(&root, &mut window, cx);
    assert!(
        window.debug_bounds("agent-history-panel").is_some(),
        "历史视图必须真实渲染"
    );
    assert!(
        window.debug_bounds("nav-history").is_none(),
        "项目导航不得再渲染历史行"
    );
}

/// 历史按项目分组并提供未归属节点，搜索只过滤展示。
#[gpui::test]
fn agent_history_groups_by_project_with_unassigned_node(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let unowned_dir = temp.path().join("unowned");
    std::fs::create_dir_all(&unowned_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    for (name, title, cwd) in [
        ("project-session.jsonl", "项目会话", project_dir.as_path()),
        ("unowned-session.jsonl", "未归属会话", unowned_dir.as_path()),
    ] {
        std::fs::write(
            claude.join(name),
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
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);

    let project_selector: &'static str =
        Box::leak(format!("agent-history-group-{}", project_id(PROJECT_A)).into_boxed_str());
    assert!(
        window.debug_bounds(project_selector).is_some(),
        "项目分组必须渲染"
    );
    let project_row = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "项目会话")
            .expect("项目会话必须被扫描")
    });
    let logo_selector: &'static str =
        Box::leak(format!("agent-history-logo-{project_row}").into_boxed_str());
    let detail_selector: &'static str =
        Box::leak(format!("agent-history-detail-{project_row}").into_boxed_str());
    let time_selector: &'static str =
        Box::leak(format!("agent-history-time-{project_row}").into_boxed_str());
    assert!(
        window.debug_bounds(logo_selector).is_some(),
        "历史行必须显示 logo"
    );
    assert!(
        window.debug_bounds(detail_selector).is_some(),
        "历史行第二行必须显示项目与 CLI"
    );
    assert!(
        window.debug_bounds(time_selector).is_some(),
        "历史行必须显示相对时间"
    );
    let status_selector: &'static str =
        Box::leak(format!("agent-history-status-{project_row}-unknown").into_boxed_str());
    assert!(
        window.debug_bounds(status_selector).is_none(),
        "历史行不得渲染运行态状态点"
    );
    click_selector(&mut window, project_selector);
    view.read_with(cx, |view, _| {
        let slterm_sidebar::SideViewState::AgentHistory(state) = &view.state else {
            panic!("历史视图必须持有 AgentHistory 状态");
        };
        assert!(
            !state
                .project(project_id(PROJECT_A))
                .expect("项目分组必须已持久")
                .expanded(),
            "点击分组标题必须把折叠状态写入唯一 ViewState"
        );
    });
    let (unassigned_row, unassigned_key) = root.read_with(cx, |root, _| {
        let index = root
            .agent_history
            .iter()
            .position(|row| {
                row.cwd.as_ref().is_none_or(|cwd| {
                    super::super::navigation::deepest_project_for_cwd(
                        root.snapshot()
                            .registry()
                            .projects()
                            .iter()
                            .map(|project| (project.id(), project.root())),
                        cwd,
                    )
                    .is_none()
                })
            })
            .expect("未归属会话必须被扫描");
        let key = slterm_path::lexical_key(
            root.agent_history[index]
                .group_root
                .as_ref()
                .expect("未归属会话必须带分组根")
                .as_path(),
        );
        (index, key)
    });
    let unassigned_header: &'static str =
        Box::leak(format!("agent-history-path-{unassigned_key}").into_boxed_str());
    let unassigned_selector: &'static str =
        Box::leak(format!("agent-history-row-{unassigned_row}").into_boxed_str());
    assert!(
        window.debug_bounds(unassigned_header).is_some(),
        "未归属会话必须形成路径分组"
    );
    assert!(
        window.debug_bounds(unassigned_selector).is_some(),
        "路径分组首次出现默认展开"
    );

    click_selector(&mut window, unassigned_header);
    assert!(
        window.debug_bounds(unassigned_selector).is_none(),
        "折叠路径分组后必须隐藏历史行"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_history_set_filter("项目会话", cx);
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds(unassigned_header).is_none(),
        "搜索必须隐藏不匹配的路径分组"
    );
    assert!(
        window.debug_bounds(project_selector).is_some(),
        "匹配的项目分组必须保留"
    );
}

/// 双击历史行直接走恢复入口。
#[gpui::test]
fn agent_history_double_click_restores_row(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--project");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("double-session.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "双击恢复",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home.clone()));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "双击恢复")
            .expect("扫描必须发现历史会话")
    });
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let bounds = window.debug_bounds(selector).expect("历史行必须渲染");
    window.simulate_event(gpui::MouseDownEvent {
        position: bounds.center(),
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position: bounds.center(),
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().terminals().count()),
        1,
        "双击必须恢复会话终端"
    );
}

/// 空项目导航与空历史各自渲染 typed 空态。
#[gpui::test]
fn empty_nav_and_agent_history_render_typed_empty_states(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.set_session_home_for_test(temp.path().to_path_buf());
    });
    open_nav(&root, &mut window, cx);
    assert!(
        window.debug_bounds("nav-empty").is_some(),
        "无项目时导航必须显示空态"
    );

    open_agent_history(&root, &mut window, cx);
    for _ in 0..20 {
        window.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        window.debug_bounds("agent-history-empty").is_some(),
        "无历史会话时必须显示空态"
    );
}

/// 空导航提供居中空态、添加按钮与快捷键提示。
#[gpui::test]
fn nav_empty_state_offers_add_entry_and_shortcut_hint(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    draw_frame(&mut window);
    let panel = window.debug_bounds("nav-panel").expect("导航必须渲染");
    let empty = window.debug_bounds("nav-empty").expect("空态必须渲染");
    assert!(
        window.debug_bounds("nav-empty-add").is_some(),
        "空态必须提供添加项目入口"
    );
    assert!(
        window.debug_bounds("nav-empty-hint").is_some(),
        "空态必须显示快捷键提示"
    );
    assert!(
        (f32::from(empty.center().x) - f32::from(panel.center().x)).abs() < 1.0,
        "空态必须在可用内容区水平居中"
    );
    assert!(
        f32::from(empty.size.height) > f32::from(panel.size.height) * 0.5,
        "空态必须占据头部以下的可用内容区"
    );
    assert!(root.read_with(cx, |root, _| {
        root.snapshot().registry().projects().is_empty()
    }));
}

/// 空态快捷键提示只显示当前生效绑定；解绑后不再展示任何键位。
#[gpui::test]
fn nav_empty_state_hides_shortcut_hint_after_unbind(cx: &mut TestAppContext) {
    use super::super::keybind_config::{KeybindConfig, KeybindRuntime};

    let (root, mut window, _) = open_root(cx);
    cx.set_global(KeybindRuntime {
        config: KeybindConfig::from_pairs(&[(
            "unbound".to_owned(),
            "unbind:command.add-project".to_owned(),
        )]),
        ..Default::default()
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-empty").is_some(),
        "无项目时导航必须显示空态"
    );
    assert!(
        window.debug_bounds("nav-empty-add").is_some(),
        "解绑快捷键不隐藏添加项目入口"
    );
    assert!(
        window.debug_bounds("nav-empty-hint").is_none(),
        "解绑后不得继续提示默认键位"
    );
    assert!(root.read_with(cx, |root, _| {
        root.snapshot().registry().projects().is_empty()
    }));
}

/// 添加项目走原生目录选择与真实解析，只建空项目并激活。
#[gpui::test]
fn add_project_command_picks_directory_and_activates_empty_project(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("picked");
    std::fs::create_dir_all(&target).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(Some(target.clone()));
    let (root, mut window) =
        open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    draw_frame(&mut window);

    let add = window.debug_bounds("nav-empty-add").expect("空态添加按钮");
    window.simulate_click(add.center(), Modifiers::default());
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(&mut window);
    }

    let expected = CanonicalPath::new(dunce::canonicalize(&target).unwrap()).unwrap();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.snapshot().registry().active().map(|id| root
                .snapshot()
                .registry()
                .project(id)
                .unwrap()
                .root()
                .clone()),
            Some(expected)
        );
        assert_eq!(root.snapshot().registry().projects().len(), 1);
        assert_eq!(
            root.snapshot().terminals().count(),
            0,
            "添加项目不得创建终端"
        );
        assert!(!root.project_add_in_flight);
    });
    assert_eq!(windows.folder_pick_calls(), 1);
}

/// 目录选择与 FIFO 提交期间共享在途守卫：重复请求不再打开选择器。
#[gpui::test]
fn add_project_ignores_duplicate_requests_while_in_flight(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("picked");
    std::fs::create_dir_all(&target).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(Some(target));
    let (root, mut window) =
        open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    draw_frame(&mut window);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_add_project(window, cx);
            assert!(root.project_add_in_flight);
            root.start_add_project(window, cx);
        });
    });
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(&mut window);
    }
    assert_eq!(windows.folder_pick_calls(), 1, "在途守卫必须阻止重复选择");
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        1
    );
}

/// 行内重命名：Enter 提交，Escape 取消并保留原名。
#[gpui::test]
fn nav_inline_rename_commits_on_enter_and_cancels_on_escape(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("project");
    std::fs::create_dir_all(&dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, dir.to_str().unwrap());
    let view = open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let row = window.debug_bounds("nav-project-0").unwrap();
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    cx.run_until_parked();
    draw_frame(&mut window);
    let input = view
        .read_with(cx, |view, _| view.nav_rename_input())
        .expect("菜单必须进入行内重命名");
    use gpui::Focusable as _;
    let focused = window.update(|window, cx| {
        let handle = input.read(cx).focus_handle(cx);
        window.focused(cx) == Some(handle)
    });
    assert!(focused, "行内编辑输入框必须持有焦点");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("Renamed".to_owned(), window, cx)
        });
    });
    window.simulate_keystrokes("enter");
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input())
            .is_none(),
        "Enter 必须结束行内编辑"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root
            .snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .display_name()
            .to_owned()),
        "Renamed"
    );
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input())
            .is_none()
    );

    // Escape 取消：再次进入编辑，输入新值后取消，名称保持不变。
    let row = window.debug_bounds("nav-project-0").unwrap();
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_keystrokes("down");
    window.simulate_keystrokes("enter");
    draw_frame(&mut window);
    let input = view
        .read_with(cx, |view, _| view.nav_rename_input())
        .expect("必须再次进入行内重命名");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("Discarded".to_owned(), window, cx)
        });
    });
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(
        view.read_with(cx, |view, _| view.nav_rename_input())
            .is_none()
    );
    assert_eq!(
        root.read_with(cx, |root, _| root
            .snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .display_name()
            .to_owned()),
        "Renamed"
    );
}

/// 移除入口始终先进入二次确认；取消零副作用，确认后才进入关闭链。
#[gpui::test]
fn project_remove_requires_confirmation_with_terminal_count(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("project");
    std::fs::create_dir_all(&dir).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, dir.to_str().unwrap());
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let remove = window.debug_bounds("nav-remove-0").expect("行内移除按钮");
    window.simulate_click(remove.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-remove-confirm").is_some(),
        "移除必须先显示二次确认"
    );
    root.read_with(cx, |root, _| {
        assert!(
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .is_some()
        );
    });

    let cancel = window.debug_bounds("nav-remove-cancel").unwrap();
    window.simulate_click(cancel.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("nav-remove-confirm").is_none());
    root.read_with(cx, |root, _| {
        assert!(
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .is_some()
        );
        assert!(root.project_closes.is_empty());
    });

    let remove = window.debug_bounds("nav-remove-0").unwrap();
    window.simulate_click(remove.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("nav-remove-accept").is_some());
    let confirmation = window.update(|window, cx| {
        root.update(cx, |root, cx| root.accept_nav_remove_confirm(window, cx))
    });
    assert!(confirmation.is_ok(), "确认必须进入关闭链: {confirmation:?}");
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(&mut window);
    }
    assert!(
        root.read_with(cx, |root, _| {
            !root.project_closes.is_empty()
                || root
                    .snapshot
                    .registry()
                    .project(project_id(PROJECT_A))
                    .is_none()
        }),
        "确认后必须进入统一关闭链（在途或已完成）"
    );
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// 项目菜单「在资源管理器中显示」只经平台端口定位真实根。
#[gpui::test]
fn nav_project_menu_shows_root_in_explorer_via_port(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("project");
    std::fs::create_dir_all(&dir).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) =
        open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    add_project(&root, &mut window, PROJECT_A, dir.to_str().unwrap());
    open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let row = window.debug_bounds("nav-project-0").unwrap();
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    // 单项目时上移/下移禁用：顺序为重命名、定位、重定位、移除。
    for _ in 0..2 {
        window.simulate_keystrokes("down");
    }
    window.simulate_keystrokes("enter");
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let expected = dunce::canonicalize(&dir).unwrap();
    assert_eq!(
        windows.take_revealed(),
        vec![expected],
        "菜单必须把项目根交给平台定位端口"
    );
}

/// 项目菜单上移/下移复用统一排序转换，边界项禁用。
#[gpui::test]
fn nav_project_menu_moves_project_between_neighbors(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, a.to_str().unwrap());
    add_project(&root, &mut window, PROJECT_B, b.to_str().unwrap());
    open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let row = window.debug_bounds("nav-project-1").unwrap();
    window.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw_frame(&mut window);
    // 顺序：重命名、上移、下移（边界禁用）、定位、重定位、移除。
    for _ in 0..2 {
        window.simulate_keystrokes("down");
    }
    window.simulate_keystrokes("enter");
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    assert_eq!(
        root.read_with(cx, |root, _| root
            .snapshot()
            .registry()
            .projects()
            .iter()
            .map(|project| project.id())
            .collect::<Vec<_>>()),
        vec![project_id(PROJECT_B), project_id(PROJECT_A)],
        "上移必须改变导航顺序且不影响身份"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        Some(project_id(PROJECT_B)),
        "排序不得改变活跃项目"
    );
}

/// 历史归属按项目快照代次实时派生：重命名与移除无需重扫即生效。
#[test]
fn agent_history_attribution_tracks_project_changes_by_generation() {
    let project_root = CanonicalPath::new("C:/work/attribution-project").unwrap();
    let cwd = CanonicalPath::new("C:/work/attribution-project/src").unwrap();
    let row = super::super::agent_history::AgentHistoryRow {
        title: "会话".to_owned(),
        kind: crate::ai_agents::AgentKind::Claude,
        session_id: "session-0".to_owned(),
        cwd: Some(cwd),
        group_root: None,
        resume: None,
        modified: std::time::SystemTime::UNIX_EPOCH,
        source_path: std::path::PathBuf::from("C:/sessions/a.jsonl"),
    };
    let mut cache = super::super::agent_history::AgentHistoryAttributionCache::default();

    let entries = cache.derive(
        1,
        std::slice::from_ref(&row),
        &[(
            project_id(PROJECT_A),
            project_root.clone(),
            "Old".to_owned(),
        )],
    );
    assert_eq!(entries[0].project(), Some(project_id(PROJECT_A)));
    assert_eq!(entries[0].group_label(), "Old");

    let entries = cache.derive(
        2,
        std::slice::from_ref(&row),
        &[(
            project_id(PROJECT_A),
            project_root.clone(),
            "Renamed".to_owned(),
        )],
    );
    assert_eq!(
        entries[0].group_label(),
        "Renamed",
        "项目重命名必须立即反映"
    );

    let entries = cache.derive(3, std::slice::from_ref(&row), &[]);
    assert_eq!(entries[0].project(), None);
    assert_eq!(entries[0].group_label(), "", "项目移除后不再归属任何项目");
}

/// 同代次内嵌套根必须选最深根；根索引不应改变既有归属语义。
#[test]
fn agent_history_attribution_uses_deepest_nested_root_within_generation() {
    let outer = CanonicalPath::new("C:/work/outer").unwrap();
    let inner = CanonicalPath::new("C:/work/outer/nested").unwrap();
    let cwd = CanonicalPath::new("C:/work/outer/nested/src").unwrap();
    let row = super::super::agent_history::AgentHistoryRow {
        title: "嵌套".to_owned(),
        kind: crate::ai_agents::AgentKind::Claude,
        session_id: "session-1".to_owned(),
        cwd: Some(cwd),
        group_root: None,
        resume: None,
        modified: std::time::SystemTime::UNIX_EPOCH,
        source_path: std::path::PathBuf::from("C:/sessions/nested.jsonl"),
    };
    let mut cache = super::super::agent_history::AgentHistoryAttributionCache::default();
    let projects = [
        (project_id(PROJECT_A), outer, "Outer".to_owned()),
        (project_id(PROJECT_B), inner, "Inner".to_owned()),
    ];

    let entries = cache.derive(7, std::slice::from_ref(&row), &projects);
    assert_eq!(entries[0].project(), Some(project_id(PROJECT_B)));
    assert_eq!(entries[0].group_label(), "Inner");

    // 同代次重复派生命中 cwd 记忆化，结果不得翻转。
    let entries = cache.derive(7, std::slice::from_ref(&row), &projects);
    assert_eq!(entries[0].project(), Some(project_id(PROJECT_B)));
    assert_eq!(entries[0].group_label(), "Inner");
}

/// 目录不可用时按真实阶段提示，不伪装成项目根重定位失败。
#[gpui::test]
fn agent_history_restore_reports_path_unavailable(cx: &mut TestAppContext) {
    let (root, mut window, temp) = scan_unowned_session(cx);
    let unowned = temp.path().join("unowned");
    std::fs::remove_dir_all(&unowned).unwrap();
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.title == "未归属任务")
            .expect("扫描必须发现未归属会话")
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(index, window, cx).unwrap();
        });
    });
    draw_frame(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.accept_nav_restore_confirm(window, cx).unwrap();
        });
    });
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let expected = language_text(
        cx,
        crate::i18n::Message::NotifyAgentHistoryRestorePathUnavailable,
    );
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "目录不可用必须给出 typed 提示"
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        1,
        "失败不得创建项目"
    );
}

/// 扫描行已被刷新淘汰时给出陈旧提示并触发刷新，不静默失败。
#[gpui::test]
fn agent_history_restore_reports_stale_row(cx: &mut TestAppContext) {
    let (root, mut window, _temp) = scan_unowned_session(cx);
    window.update(|window, cx| {
        let result = root.update(cx, |root, cx| {
            root.handle_nav_restore_history(usize::MAX, window, cx)
        });
        assert!(result.is_err(), "陈旧行不能静默成功");
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let expected = language_text(cx, crate::i18n::Message::NotifyAgentHistoryRestoreStale);
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "陈旧行必须给出 typed 提示"
    );
}

/// 项目重命名后历史分组名立即跟随当前项目事实。
#[gpui::test]
fn agent_history_attribution_follows_project_rename(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("rename-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let home = temp.path().join("home");
    let claude = home.join(".claude").join("projects").join("D--rename");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("rename-session.jsonl"),
        serde_json::json!({
            "type": "summary",
            "summary": "重命名会话",
            "cwd": project_dir.to_str().unwrap(),
        })
        .to_string()
            + "
",
    )
    .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    root.update(cx, |root, _| root.set_session_home_for_test(home));
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    let view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let old_name = root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .display_name()
            .to_owned()
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.agent_history_group_labels_for_test()
                .iter()
                .any(|name| name == &old_name),
            "初始分组名必须来自当前项目"
        );
    });

    root.update(cx, |root, cx| {
        root.rename_project_from_request(project_id(PROJECT_A), "Renamed".to_owned(), cx)
            .unwrap();
    });
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
        draw_frame(&mut window);
    }
    view.read_with(cx, |view, _| {
        let names = view.agent_history_group_labels_for_test();
        assert!(
            names.iter().any(|name| name == "Renamed"),
            "项目重命名必须立即反映: {names:?}"
        );
        assert!(!names.iter().any(|name| name == &old_name));
    });
}

/// 无恢复命令时以终端创建且项目激活为成功，不等待注入回执。
#[gpui::test]
fn agent_history_restore_without_resume_succeeds_on_terminal_creation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("no-resume-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    root.update(cx, |root, _| {
        root.agent_history = vec![super::super::agent_history::AgentHistoryRow {
            title: "无恢复命令".to_owned(),
            kind: crate::ai_agents::AgentKind::Claude,
            session_id: "session-2".to_owned(),
            cwd: Some(CanonicalPath::new(dunce::canonicalize(&project_dir).unwrap()).unwrap()),
            group_root: None,
            resume: None,
            modified: std::time::SystemTime::now(),
            source_path: project_dir.join("session.jsonl"),
        }];
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_nav_restore_history(0, window, cx).unwrap();
        });
    });
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.snapshot()
                .terminals()
                .filter(|terminal| terminal.project_id() == project_id(PROJECT_A))
                .count(),
            1,
            "无恢复命令也必须创建终端"
        );
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let expected = language_text(cx, crate::i18n::Message::NotifyAgentHistoryRestoreSucceeded);
    assert!(
        root.read_with(cx, |root, _| {
            root.in_app_notices
                .iter()
                .any(|notice| notice.text == expected)
        }),
        "终端创建且项目激活后立即反馈成功"
    );
}

/// 历史行固定两行信息布局，不再承载运行态状态点。
#[gpui::test]
fn agent_history_rows_use_two_line_layout_without_status_dot(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("layout-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    let _view = open_agent_history(&root, &mut window, cx);
    window.run_until_parked();
    root.update(cx, |root, cx| {
        root.agent_history = vec![super::super::agent_history::AgentHistoryRow {
            title: "布局会话".to_owned(),
            kind: crate::ai_agents::AgentKind::Claude,
            session_id: "session-3".to_owned(),
            cwd: Some(CanonicalPath::new(dunce::canonicalize(&project_dir).unwrap()).unwrap()),
            group_root: None,
            resume: None,
            modified: std::time::SystemTime::now(),
            source_path: project_dir.join("layout.jsonl"),
        }];
        root.sync_agent_history_rows(cx);
    });
    draw_frame(&mut window);
    for selector in [
        "agent-history-logo-0",
        "agent-history-detail-0",
        "agent-history-time-0",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "两行布局元素必须渲染: {selector}"
        );
    }
    assert!(
        window
            .debug_bounds("agent-history-status-0-unknown")
            .is_none(),
        "历史行不得渲染运行态状态点"
    );
}

/// 缺失根项目行显示状态徽标与直接重定位按钮；按钮走既有重定位链。
#[gpui::test]
fn nav_row_shows_root_status_and_direct_relocate_action(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let gone = temp.path().join("gone");
    let new = temp.path().join("new");
    std::fs::create_dir_all(&gone).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut snapshot = ProjectSnapshot::default();
    snapshot
        .registry_mut()
        .add_project(
            project_id(PROJECT_A),
            CanonicalPath::new(gone.clone()).unwrap(),
        )
        .unwrap();
    save_terminal_recovery_snapshot(&paths, &snapshot);
    std::fs::remove_dir_all(&gone).unwrap();

    let persistence = AppRootPersistence::load_for_production(&paths, None, None, None);
    assert_eq!(persistence.domain_recovery_failure(), None);
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(Some(new.clone()));
    let (root, mut window) = open_root_with_windows(cx, persistence, windows);
    window.run_until_parked();
    let _view = open_nav(&root, &mut window, cx);

    assert!(
        window.debug_bounds("nav-root-status-0").is_some(),
        "非就绪根必须显示状态徽标"
    );
    assert!(
        window.debug_bounds("nav-relocate-0").is_some(),
        "非就绪根必须提供直接重定位按钮"
    );

    let relocate = window.debug_bounds("nav-relocate-0").unwrap();
    window.simulate_click(relocate.center(), Modifiers::default());
    window.run_until_parked();
    cx.run_until_parked();
    draw_frame(&mut window);

    let expected = CanonicalPath::new(dunce::canonicalize(&new).unwrap()).unwrap();
    assert_eq!(
        project_root(&root, cx, project_id(PROJECT_A)),
        expected,
        "直接按钮必须走既有重定位链"
    );
    assert_eq!(
        root.read_with(cx, |root, _| {
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .unwrap()
                .root_status()
        }),
        slterm_workspace::ProjectRootStatus::Ready
    );
    assert!(
        window.debug_bounds("nav-root-status-0").is_none(),
        "根就绪后徽标必须消失"
    );
}

/// Delete 键与右键共用同一隔离删除链；删除后行从视图消失。
#[gpui::test]
fn nav_history_delete_key_uses_quarantine_chain(cx: &mut TestAppContext) {
    let (root, mut window, _paths, _home, source, _runtime) = quarantine_fixture(cx);
    let _view = open_agent_history(&root, &mut window, cx);
    draw_frame(&mut window);
    let index = root.read_with(cx, |root, _| {
        root.agent_history
            .iter()
            .position(|row| row.source_path == source)
            .expect("扫描必须发现待删除会话")
    });
    let selector: &'static str = Box::leak(format!("agent-history-row-{index}").into_boxed_str());
    let row = window.debug_bounds(selector).expect("历史行必须渲染");
    window.simulate_click(row.center(), Modifiers::default());
    draw_frame(&mut window);

    window.simulate_keystrokes("delete");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while source.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "Delete 必须走真实隔离删除"
        );
        window.run_until_parked();
        draw_frame(&mut window);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        root.read_with(cx, |root, _| !root.quarantine.records.is_empty()),
        "Delete 必须形成隔离批次"
    );
    assert!(
        root.read_with(cx, |root, _| root
            .agent_history
            .iter()
            .all(|row| row.source_path != source)),
        "已删除行不得残留在历史模型"
    );
}

/// 运行期根状态复核：徽标随目录出现/消失，但不改写持久根与快照状态。
#[gpui::test]
fn nav_root_status_recheck_is_runtime_projection(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("probe-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project_dir.to_str().unwrap());
    let _view = open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    window.run_until_parked();
    assert!(
        window.debug_bounds("nav-root-status-0").is_none(),
        "目录存在时不得显示根异常徽标"
    );

    std::fs::remove_dir_all(&project_dir).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.refresh_navigation_runtime(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("nav-root-status-0").is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "目录消失后复核必须显示根状态徽标"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    root.read_with(cx, |root, _| {
        let project = root
            .snapshot
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap();
        assert_eq!(
            project.root_status(),
            slterm_workspace::ProjectRootStatus::Ready,
            "运行期复核不得写回 ProjectSnapshot 状态"
        );
        assert_eq!(
            project.root().as_path(),
            dunce::canonicalize(&project_dir).unwrap_or_else(|_| project_dir.clone()),
            "运行期复核不得改写持久根"
        );
    });

    std::fs::create_dir_all(&project_dir).unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.refresh_navigation_runtime(window, cx));
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        draw_frame(&mut window);
        if window.debug_bounds("nav-root-status-0").is_none() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "目录恢复后徽标必须同步消失"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}
