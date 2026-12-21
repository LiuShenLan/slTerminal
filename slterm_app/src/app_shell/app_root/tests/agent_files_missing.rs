//! Agent 文件「未发现」组、重扫与缺失根分区保留。

use super::*;

use crate::agent_dirs::AgentGlobalDir;
use slterm_settings::AgentRootId;

fn toggle_agent_files(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Option<Entity<super::super::side_view::SideView>> {
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.activate_side_view(SideViewId::AgentFiles, window, cx)
        });
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::AgentFiles).cloned()
    })
}

fn open_agent_files(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    toggle_agent_files(root, window, cx).expect("AgentFiles 必须已打开")
}

fn agent_root_id() -> AgentRootId {
    AgentRootId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c").unwrap()
}

fn second_agent_root_id() -> AgentRootId {
    AgentRootId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d").unwrap()
}

fn agent_dir(
    cli_id: &str,
    root_id: AgentRootId,
    display_name: &str,
    path: &std::path::Path,
    exists: bool,
) -> AgentGlobalDir {
    AgentGlobalDir {
        cli_id: cli_id.to_owned(),
        root_id,
        display_name: display_name.to_owned(),
        path: path.to_path_buf(),
        exists,
    }
}

fn root_identity_for(
    root_id: AgentRootId,
    directory: &std::path::Path,
) -> slterm_sidebar::AgentRootIdentity {
    let path = directory.to_str().unwrap().to_owned();
    slterm_sidebar::AgentRootIdentity::new(
        root_id,
        slterm_sidebar::AgentRootPath::new(path).unwrap(),
    )
}

fn scan_from(
    dirs: Vec<AgentGlobalDir>,
    roots: Vec<slterm_settings::AgentRoot>,
    error: Option<crate::agent_root_service::AgentRootLoadError>,
) -> crate::agent_root_service::AgentRootsScan {
    let (registry, unresolved, missing_roots) =
        crate::agent_root_service::build_agent_root_registry(&dirs, &roots);
    crate::agent_root_service::AgentRootsScan {
        dirs,
        roots,
        builtin_writes: std::collections::BTreeMap::new(),
        unresolved,
        missing_roots,
        registry,
        error,
    }
}

/// 缺失根只进「未发现」组：不读取、不选中；过滤命中自动展开且不改写瞬态状态。
#[gpui::test]
fn agent_files_missing_roots_are_grouped_filtered_and_rescan_is_visible(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("missing-project");
    let existing = temp.path().join("agent-existing");
    let missing = temp.path().join("agent-missing");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&existing).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(vec![
            agent_dir("claude", agent_root_id(), "Alpha", &existing, true),
            agent_dir("codex", second_agent_root_id(), "Beta", &missing, false),
        ]);
    });
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_visible_roots_for_test(), vec!["Alpha"]);
    });
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_missing_names_for_test(),
            vec!["Beta".to_owned()]
        );
        assert!(!view.agent_files_missing_expanded_for_test());
        assert_eq!(
            view.agent_files_root_status_for_test(second_agent_root_id()),
            None,
            "缺失根不得进入文件树读取"
        );
    });
    assert!(
        window.debug_bounds("agent-files-missing-group").is_some(),
        "未发现组必须渲染"
    );
    assert!(
        window
            .debug_bounds("agent-files-missing-row-0-Beta")
            .is_none(),
        "未发现组默认折叠"
    );
    assert!(window.debug_bounds("agent-files-rescan").is_some());
    root.read_with(cx, |root, _| {
        use super::super::super::watcher_service::WatchRoot;
        let roots = root.watcher_service.keys();
        assert!(
            roots.contains(&WatchRoot::Tree(slterm_sidebar::FileTreeRoot::Agent(
                agent_root_id()
            ))),
            "存在根必须登记 watcher"
        );
        assert!(
            !roots.contains(&WatchRoot::Tree(slterm_sidebar::FileTreeRoot::Agent(
                second_agent_root_id()
            ))),
            "缺失根不得登记 watcher"
        );
    });

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("Beta", cx));
    });
    draw_frame(&mut window);
    window.run_until_parked();
    assert!(
        window
            .debug_bounds("agent-files-missing-row-0-Beta")
            .is_some(),
        "过滤命中时自动展开未发现组"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("", cx));
    });
    draw_frame(&mut window);
    window.run_until_parked();
    assert!(
        window
            .debug_bounds("agent-files-missing-row-0-Beta")
            .is_none(),
        "清空过滤恢复瞬态折叠状态"
    );

    let group = window
        .debug_bounds("agent-files-missing-group")
        .expect("未发现组头必须存在");
    window.simulate_click(group.center(), Modifiers::default());
    draw_frame(&mut window);
    window.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.agent_files_missing_expanded_for_test());
    });
    assert!(
        window
            .debug_bounds("agent-files-missing-row-0-Beta")
            .is_some()
    );
}

/// 手动重扫与自动请求共用单任务；失败保留上次成功根基准并显示专用错误。
#[gpui::test]
fn agent_files_manual_rescan_merges_and_keeps_roots_on_failure(cx: &mut TestAppContext) {
    use std::sync::{Arc, Mutex};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("rescan-project");
    let agent_dir_path = temp.path().join("rescan-agent");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&agent_dir_path).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(vec![agent_dir(
            "claude",
            agent_root_id(),
            "Alpha",
            &agent_dir_path,
            false,
        )]);
    });
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();

    let scans = Arc::new(Mutex::new(std::collections::VecDeque::from([
        scan_from(
            vec![agent_dir(
                "claude",
                agent_root_id(),
                "Alpha",
                &agent_dir_path,
                true,
            )],
            Vec::new(),
            None,
        ),
        scan_from(
            vec![agent_dir(
                "claude",
                agent_root_id(),
                "Alpha",
                &agent_dir_path,
                false,
            )],
            Vec::new(),
            Some(crate::agent_root_service::AgentRootLoadError::Invalid),
        ),
    ])));
    let scans_for_hook = scans.clone();
    root.update(cx, |root, _| {
        root.set_agent_roots_scan_for_test(Arc::new(move || {
            scans_for_hook
                .lock()
                .unwrap()
                .pop_front()
                .expect("测试扫描队列必须就绪")
        }));
    });

    root.update(cx, |root, cx| root.start_agent_roots_scan(true, cx));
    window.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_visible_roots_for_test(), vec!["Alpha"]);
    });
    view.read_with(cx, |view, _| {
        assert!(view.agent_files_missing_names_for_test().is_empty());
        assert!(!view.agent_files_scan_failed_for_test());
        assert!(!view.agent_files_roots_error_for_test());
    });

    root.update(cx, |root, cx| root.start_agent_roots_scan(true, cx));
    window.run_until_parked();
    // 失败扫描保留上一次成功根基准，只显示专用错误。
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_visible_roots_for_test(), vec!["Alpha"]);
    });
    view.read_with(cx, |view, _| {
        assert!(view.agent_files_scan_failed_for_test());
        assert!(view.agent_files_roots_error_for_test());
    });
}

/// 暂时缺失根的分区在普通保存中保留；重扫发现后按原分区恢复展开态。
#[gpui::test]
fn agent_files_missing_root_partition_survives_save_and_restores_on_discovery(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let project_root = temp.path().join("partition-project");
    let root_a_dir = temp.path().join("partition-a");
    let root_b_dir = temp.path().join("partition-b");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&root_a_dir).unwrap();
    std::fs::create_dir_all(&root_b_dir).unwrap();

    let identity_a = root_identity_for(agent_root_id(), &root_a_dir);
    let identity_b = root_identity_for(second_agent_root_id(), &root_b_dir);
    let mut state = slterm_sidebar::AgentFilesState::default();
    state.set_root(&identity_a, true, Vec::new());
    state.set_root(&identity_b, false, Vec::new());
    let registry = super::super::side_view::workspace_view_state_registry();
    let stored = slterm_sidebar::SideViewState::AgentFiles(state)
        .to_view_state(&registry)
        .unwrap();
    {
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::AgentFiles,
                },
                &stored,
            )
            .unwrap();
    }
    let persistence = AppRootPersistence::load_with_previous_run(&paths, None, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    // B 目录真实存在，但本快照声明缺失：分区必须保留而不是被删除。
    let dirs = vec![
        agent_dir("claude", agent_root_id(), "Alpha", &root_a_dir, true),
        agent_dir("codex", second_agent_root_id(), "Beta", &root_b_dir, false),
    ];
    root.update(cx, |root, _| root.replace_agent_global_dirs_for_test(dirs));
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();
    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.agent_files_toggle_root(agent_root_id(), cx);
            view.checkpoint_agent_files_state();
        });
    });
    view.read_with(cx, |view, _| {
        let slterm_sidebar::SideViewState::AgentFiles(state) = &view.state else {
            panic!("必须是 AgentFiles 状态");
        };
        assert_eq!(
            state
                .partitions()
                .find(|(candidate, _, _)| *candidate == identity_a)
                .map(|(_, expanded, _)| expanded),
            Some(false)
        );
        assert_eq!(
            state
                .partitions()
                .find(|(candidate, _, _)| *candidate == identity_b)
                .map(|(_, expanded, _)| expanded),
            Some(false),
            "暂时缺失根的分区必须保留"
        );
    });

    // 重扫发现目录存在后，按原分区恢复展开态。
    let discovered = vec![
        agent_dir("claude", agent_root_id(), "Alpha", &root_a_dir, true),
        agent_dir("codex", second_agent_root_id(), "Beta", &root_b_dir, true),
    ];
    root.update(cx, |root, _| {
        root.set_agent_roots_scan_for_test(std::sync::Arc::new(move || {
            scan_from(discovered.clone(), Vec::new(), None)
        }));
    });
    root.update(cx, |root, cx| root.start_agent_roots_scan(true, cx));
    window.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_visible_roots_for_test(),
            vec!["Alpha".to_owned(), "Beta".to_owned()]
        );
    });
    view.read_with(cx, |view, _| {
        assert!(view.agent_files_missing_names_for_test().is_empty());
        assert!(!view.agent_files_expanded_for_test(second_agent_root_id()));
    });
}

/// 首次读取失败仍保留内置根占位，并显示专用错误；不把损坏配置伪装成空根。
#[gpui::test]
fn agent_files_initial_scan_failure_keeps_builtin_roots(cx: &mut TestAppContext) {
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("initial-error-project");
    let agent_dir_path = temp.path().join("initial-error-agent");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&agent_dir_path).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let dirs = vec![agent_dir(
        "claude",
        agent_root_id(),
        "Alpha",
        &agent_dir_path,
        true,
    )];
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(dirs.clone());
        root.set_agent_roots_scan_for_test(Arc::new(move || {
            scan_from(
                dirs.clone(),
                Vec::new(),
                Some(crate::agent_root_service::AgentRootLoadError::Io),
            )
        }));
        // 模拟首帧加载：重置完成标记后走同一扫描入口。
        root.agent_roots_loaded = false;
    });
    let view = open_agent_files(&root, &mut window, cx);
    root.update(cx, |root, cx| root.start_agent_roots_scan(false, cx));
    window.run_until_parked();
    draw_frame(&mut window);
    window.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_visible_roots_for_test(), vec!["Alpha"]);
        assert!(view.agent_files_roots_error_for_test());
        assert!(
            !view.agent_files_scan_failed_for_test(),
            "自动重扫失败不产生手动失败提示"
        );
    });
    assert!(window.debug_bounds("agent-files-roots-error").is_some());
}

/// 设置中删除根时视图未打开也清理对应分区。
#[gpui::test]
fn agent_files_settings_removal_cleans_partition_without_open_view(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let project_root = temp.path().join("closed-cleanup-project");
    let custom_dir = temp.path().join("closed-cleanup-root");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();
    let custom = slterm_settings::AgentRoot::custom(
        agent_root_id(),
        "Custom".to_owned(),
        custom_dir.to_string_lossy().into_owned(),
    )
    .unwrap();
    let identity = root_identity_for(agent_root_id(), &custom_dir);
    let mut state = slterm_sidebar::AgentFilesState::default();
    state.set_root(&identity, false, Vec::new());
    let registry = super::super::side_view::workspace_view_state_registry();
    let stored = slterm_sidebar::SideViewState::AgentFiles(state)
        .to_view_state(&registry)
        .unwrap();
    {
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::AgentFiles,
                },
                &stored,
            )
            .unwrap();
    }
    let persistence = AppRootPersistence::load_with_previous_run(&paths, None, None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    // 视图从未打开；设置删除根仍必须清理持久分区。
    assert!(root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::AgentFiles).is_none()
    }));
    let (empty_registry, unresolved, missing_roots) =
        crate::agent_root_service::build_agent_root_registry(&[], &[]);
    assert!(unresolved.is_empty() && missing_roots.is_empty());
    root.update(cx, |root, cx| {
        root.apply_custom_agent_root_change(
            Vec::new(),
            Vec::new(),
            empty_registry,
            Vec::new(),
            Vec::new(),
            cx,
        );
    });
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    view.read_with(cx, |view, _| {
        let slterm_sidebar::SideViewState::AgentFiles(state) = &view.state else {
            panic!("必须是 AgentFiles 状态");
        };
        assert_eq!(
            state
                .partitions()
                .find(|(candidate, _, _)| *candidate == identity)
                .map(|(_, expanded, _)| expanded),
            None,
            "视图关闭时删除根也必须清理分区"
        );
    });
}

/// 缺失根在视图可见期间低频自动复核；目录出现后登记并显示，隐藏时跳过。
#[gpui::test]
fn agent_files_missing_root_is_auto_rediscovered_while_visible(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("auto-project");
    let missing = temp.path().join("agent-late");
    std::fs::create_dir_all(&project_root).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let scans = Arc::new(Mutex::new(std::collections::VecDeque::from([
        scan_from(
            vec![agent_dir(
                "claude",
                agent_root_id(),
                "Alpha",
                &missing,
                false,
            )],
            Vec::new(),
            None,
        ),
        scan_from(
            vec![agent_dir(
                "claude",
                agent_root_id(),
                "Alpha",
                &missing,
                true,
            )],
            Vec::new(),
            None,
        ),
    ])));
    let scans_for_hook = scans.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_hook = calls.clone();
    root.update(cx, |root, _| {
        root.set_agent_roots_scan_for_test(Arc::new(move || {
            calls_for_hook.fetch_add(1, Ordering::SeqCst);
            scans_for_hook
                .lock()
                .unwrap()
                .pop_front()
                .expect("测试扫描队列必须就绪")
        }));
    });
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_missing_names_for_test(), vec!["Alpha"]);
    });

    std::fs::create_dir_all(&missing).unwrap();
    window.update(|_, cx| {
        root.update(cx, |root, cx| root.recheck_agent_roots_if_visible(cx));
    });
    window.run_until_parked();
    draw_frame(&mut window);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_visible_roots_for_test(),
            vec!["Alpha"],
            "目录出现后必须登记为可见根"
        );
        assert!(view.agent_files_missing_names_for_test().is_empty());
    });

    let scanned_before_hide = calls.load(Ordering::SeqCst);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.toggle_sidebar(window, cx).unwrap();
            root.recheck_agent_roots_if_visible(cx);
        });
    });
    window.run_until_parked();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        scanned_before_hide,
        "侧栏隐藏时不得自动复核"
    );
}

/// AgentFiles 过滤只匹配根显示名：目录路径命中不得伪装成文件搜索结果。
#[gpui::test]
fn agent_files_filter_matches_root_names_only_and_can_clear(cx: &mut TestAppContext) {
    use std::sync::{Arc, Mutex};
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("filter-project");
    let root_dir = temp.path().join("agent-needle");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&root_dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let scans = Arc::new(Mutex::new(std::collections::VecDeque::from([scan_from(
        vec![agent_dir(
            "claude",
            agent_root_id(),
            "Alpha",
            &root_dir,
            true,
        )],
        Vec::new(),
        None,
    )])));
    let scans_for_hook = scans.clone();
    root.update(cx, |root, _| {
        root.set_agent_roots_scan_for_test(Arc::new(move || {
            scans_for_hook
                .lock()
                .unwrap()
                .pop_front()
                .expect("测试扫描队列必须就绪")
        }));
    });
    let view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();
    draw_frame(&mut window);

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.agent_files_set_filter("needle", cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-files-filter-empty").is_some(),
        "目录路径命中不得被当作根过滤结果"
    );
    assert!(
        window.debug_bounds("agent-files-filter-clear").is_some(),
        "根过滤无匹配必须提供清除动作"
    );
    assert!(
        window.debug_bounds("agent-files-empty").is_none(),
        "根过滤无匹配不得复用空根文案"
    );

    let clear = window.debug_bounds("agent-files-filter-clear").unwrap();
    window.simulate_click(clear.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        view.read_with(cx, |view, _| view.agent_files_visible_roots_for_test()) == vec!["Alpha"],
        "清除过滤后根必须恢复"
    );
}

/// 扫描失败必须保留上次成功运行快照、授权注册表与代次，不只保留展示基准。
#[gpui::test]
fn agent_roots_failed_rescan_preserves_runtime_snapshot_and_grants(cx: &mut TestAppContext) {
    use std::sync::{Arc, Mutex};

    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("snapshot-project");
    let custom_dir = temp.path().join("snapshot-custom");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&custom_dir).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
    });
    let _view = open_agent_files(&root, &mut window, cx);
    window.run_until_parked();

    let custom = slterm_settings::AgentRoot::custom(
        agent_root_id(),
        "CustomSnapshot".to_owned(),
        custom_dir.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities {
        write: true,
        terminal: true,
    });
    let scans = Arc::new(Mutex::new(std::collections::VecDeque::from([
        scan_from(Vec::new(), vec![custom.clone()], None),
        scan_from(
            Vec::new(),
            Vec::new(),
            Some(crate::agent_root_service::AgentRootLoadError::Invalid),
        ),
    ])));
    let scans_for_hook = scans.clone();
    root.update(cx, |root, _| {
        root.set_agent_roots_scan_for_test(Arc::new(move || {
            scans_for_hook
                .lock()
                .unwrap()
                .pop_front()
                .expect("测试扫描队列必须就绪")
        }));
    });

    root.update(cx, |root, cx| root.start_agent_roots_scan(true, cx));
    window.run_until_parked();
    let generation = crate::app_shell::authorization::current_generation();
    let probe = slterm_path::CanonicalPath::new(custom_dir.join("file.txt")).unwrap();
    root.read_with(cx, |root, _| {
        assert_eq!(root.custom_agent_roots, vec![custom.clone()]);
        assert!(
            root.agent_root_registry
                .as_ref()
                .unwrap()
                .capability_union_at(&probe)
                .is_some_and(|caps| caps.write && caps.terminal),
            "成功扫描后自定义根必须授予写与终端"
        );
    });

    root.update(cx, |root, cx| root.start_agent_roots_scan(true, cx));
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.custom_agent_roots,
            vec![custom.clone()],
            "失败扫描不得清空自定义根"
        );
        assert!(
            root.agent_root_registry
                .as_ref()
                .unwrap()
                .capability_union_at(&probe)
                .is_some_and(|caps| caps.write && caps.terminal),
            "失败扫描不得撤销已授予的根能力"
        );
        assert_eq!(
            root.agent_root_identities.len(),
            1,
            "根身份集合必须保持上次成功快照"
        );
        assert!(
            root.agent_roots_base
                .existing
                .iter()
                .any(|view| view.display_name == "CustomSnapshot")
        );
        assert!(root.agent_roots_error.is_some(), "手动重扫失败必须可见错误");
        assert!(root.agent_roots_loaded);
    });
    assert_eq!(
        crate::app_shell::authorization::current_generation(),
        generation,
        "失败扫描未改变授权事实，不得推进代次"
    );
}
