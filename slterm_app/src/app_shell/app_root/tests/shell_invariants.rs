//! 壳生命周期不变量：恢复闭合与聚焦组落点。

use std::str::FromStr as _;

use slterm_document::{DocumentId, RepoPath};
use slterm_path::ResolvedPath;
use slterm_workspace::ProjectRegistry;

use super::super::panel_host::PanelContent;

use super::*;

fn persist_snapshot(paths: &AppPaths, snapshot: &ProjectSnapshot) {
    let mut database = WorkspaceDatabase::open(paths).unwrap();
    database.save_project_snapshot(snapshot).unwrap();
}

fn canonical(path: &std::path::Path) -> CanonicalPath {
    CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap()
}

/// Settings-only 项目重启后默认焦点落点存在，且投影缺失时仍可新建终端。
#[gpui::test]
fn settings_only_project_restart_restores_focus_and_allows_new_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    std::fs::create_dir(&project_root).unwrap();
    let mut registry = ProjectRegistry::new();
    registry
        .add_project(project_id(PROJECT_A), canonical(&project_root))
        .unwrap();
    let settings_key = ViewKey::Settings {
        project_id: project_id(PROJECT_A),
    };
    let snapshot = ProjectSnapshot::restore(registry, Vec::new())
        .unwrap()
        .with_opened_view(
            project_id(PROJECT_A),
            group_id(GROUP_A),
            settings_key.clone(),
        )
        .unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    persist_snapshot(&paths, &snapshot);

    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);

    let restored = root.read_with(cx, |root, cx| {
        let panel = root
            .panel_for_view(project_id(PROJECT_A), &settings_key, cx)
            .expect("Settings 面板必须恢复");
        assert_eq!(
            root.projects[&project_id(PROJECT_A)].read(cx).focused_panel,
            Some(panel),
            "Settings-only 布局必须产生默认聚焦面板"
        );
        panel
    });
    let _ = restored;

    // 聚焦投影暂缺时 focused_group 必须回退到仍有 PanelHost 的首组。
    root.update(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].update(cx, |project, _| project.focused_panel = None);
    });
    let created = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::NewTerminal,
                CommandSource::Keyboard,
                CommandTarget::Focused,
                Some(CommandParameters::NewTerminal {
                    shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
                    project_root: None,
                    cwd: None,
                }),
                window,
                cx,
            )
        })
    });
    assert!(
        matches!(created, Ok(CommandOutcome::TerminalPanel(_))),
        "Settings-only 重启后新建终端必须成功: {created:?}"
    );
    assert_eq!(state.borrow().attempts, 1);
    root.read_with(cx, |root, cx| {
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        assert_eq!(project.panels.len(), 2);
        let layout = root
            .snapshot
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .layout();
        for view in layout.view_keys() {
            assert!(
                project.panels.values().any(|panel| panel.view_key == view),
                "布局视图 {view:?} 缺少 PanelHost"
            );
            assert!(
                root.panel_for_view(project_id(PROJECT_A), &view, cx)
                    .is_ok(),
                "布局视图 {view:?} 必须可定位 PanelHost"
            );
        }
    });
}

/// 清空 ViewState 后恢复 Diff／Settings／GitShow：布局与 PanelHost 必须闭合，缺绑定 Diff 回退占位。
#[gpui::test]
fn restored_layout_keeps_panel_host_closure_without_view_states(cx: &mut TestAppContext) {
    let (temp, repository, binding) = super::gitshow::repository();
    let file = repository.join("first.txt");
    let location = ResolvedPath::new(
        canonical(&file),
        Some(crate::atomic_file::file_identity(&std::fs::File::open(&file).unwrap()).unwrap()),
    );
    let document = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e3a").unwrap();
    let profile_root = canonical(&repository);
    let mut registry = ProjectRegistry::new();
    registry
        .add_project(project_id(PROJECT_A), profile_root)
        .unwrap();
    let diff_key = ViewKey::Diff {
        project_id: project_id(PROJECT_A),
        document_id: document,
    };
    let settings_key = ViewKey::Settings {
        project_id: project_id(PROJECT_A),
    };
    let git_key = ViewKey::GitShow {
        project_id: project_id(PROJECT_A),
        repository_binding: Box::new(binding.clone()),
        commit_id: binding.head().clone(),
        repo_path: RepoPath::from_str("first.txt").unwrap(),
    };
    let snapshot = ProjectSnapshot::restore(registry, Vec::new())
        .unwrap()
        .with_opened_document(project_id(PROJECT_A), group_id(GROUP_A), document, location)
        .unwrap()
        .0
        .with_opened_view(project_id(PROJECT_A), group_id(GROUP_A), diff_key.clone())
        .unwrap()
        .with_opened_view(
            project_id(PROJECT_A),
            group_id(GROUP_A),
            settings_key.clone(),
        )
        .unwrap()
        .with_opened_view(project_id(PROJECT_A), group_id(GROUP_A), git_key)
        .unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    persist_snapshot(&paths, &snapshot);
    let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    raw.execute("DELETE FROM view_states", []).unwrap();

    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);

    root.read_with(cx, |root, cx| {
        let project = root.projects[&project_id(PROJECT_A)].read(cx);
        let layout = root
            .snapshot
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .layout();
        assert_eq!(
            layout.view_keys().len(),
            4,
            "Editor 随之打开形成四个布局视图"
        );
        for key in [&diff_key, &settings_key] {
            assert!(
                layout.view_keys().iter().any(|view| view == key),
                "测试布局必须包含 {key:?}"
            );
        }
        let dump = project
            .panels
            .values()
            .map(|panel| format!("{:?}", panel.view_key))
            .collect::<Vec<_>>();
        assert_eq!(
            project.panels.len(),
            layout.view_keys().len(),
            "不得留下布局外孤儿 PanelHost: {dump:?} layout={:?}",
            layout.view_keys()
        );
        for view in layout.view_keys() {
            assert!(
                project.panels.values().any(|panel| panel.view_key == view),
                "布局视图 {view:?} 缺少 PanelHost"
            );
            assert!(
                root.panel_for_view(project_id(PROJECT_A), &view, cx)
                    .is_ok(),
                "布局视图 {view:?} 必须可定位 PanelHost"
            );
        }
        let diff_panel = root
            .panel_for_view(project_id(PROJECT_A), &diff_key, cx)
            .unwrap();
        assert!(
            matches!(
                project.panels[&diff_panel].content,
                PanelContent::Recovery(_)
            ),
            "缺少固定绑定的 Diff 必须回退恢复占位"
        );
        assert!(project.panels.values().any(|panel| {
            panel.view_key == settings_key && matches!(panel.content, PanelContent::Settings(_))
        }));
        assert!(
            project
                .panels
                .values()
                .any(|panel| matches!(panel.content, PanelContent::GitShow(_)))
        );
    });
}

/// 单个面板渲染 panic 被隔离为错误占位，壳与其余面板继续工作。
#[gpui::test]
fn panel_render_panic_is_isolated_and_shell_continues(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_generated_terminal(&root, &mut window);
    draw_frame(&mut window);
    assert!(!root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].read(cx).panels[&panel].render_failed_for_test()
    }));

    root.update(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].update(cx, |project, _| {
            project.panels[&panel].request_render_panic_for_test();
        });
    });
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].read(cx).panels[&panel].render_failed_for_test()
    }));
    assert!(
        window.debug_bounds("panel-render-failed").is_some(),
        "故障面板必须渲染错误占位"
    );

    // 窗口事件循环与命令目录继续可用；新面板正常渲染。
    let another = new_generated_terminal(&root, &mut window);
    draw_frame(&mut window);
    assert_eq!(state.borrow().attempts, 2);
    assert!(
        window.debug_bounds("panel-render-failed").is_none(),
        "切换激活到健康面板后不得再显示故障占位"
    );
    assert!(root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].read(cx).panels[&panel].render_failed_for_test()
    }));
    assert!(root.read_with(cx, |root, cx| root.panel_count(project_id(PROJECT_A), cx)) == 2);
    assert_ne!(panel, another);
}

/// 命令动作回调 panic 被隔离，返回封闭错误且命令目录与壳继续可用。
#[gpui::test]
fn command_callback_panic_is_isolated_and_shell_continues(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    root.update(cx, |root, _| {
        root.panic_next_command_for_test = Some(CommandId::NewTerminal);
    });
    let failed = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::NewTerminal,
                CommandSource::Keyboard,
                CommandTarget::Focused,
                Some(CommandParameters::NewTerminal {
                    shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
                    project_root: None,
                    cwd: None,
                }),
                window,
                cx,
            )
        })
    });
    assert!(
        matches!(failed, Err(AppRootError::CallbackPanicked)),
        "panic 必须转为封闭错误: {failed:?}"
    );
    assert_eq!(state.borrow().attempts, 0);

    let panel = new_generated_terminal(&root, &mut window);
    draw_frame(&mut window);
    assert_eq!(state.borrow().attempts, 1);
    assert_eq!(
        root.read_with(cx, |root, cx| root.panel_count(project_id(PROJECT_A), cx)),
        1
    );
    let _ = panel;
}
