//! Agent 基础配置页与 Agent 文件树操作：从真实页面/树菜单进入生产链。

use std::sync::{Arc, Mutex};

use gpui::{Focusable as _, Modifiers, MouseButton};
use slterm_settings::{AgentDisplayMode, AgentFilesConfig, AgentRoot};
use slterm_workspace::SideViewId;

use super::*;
use crate::ai_agents::AgentKind;
use crate::app_shell::app_root::settings_agents;
use crate::app_shell::app_root::settings_overlay::SettingsView;
use crate::app_shell::file_operation_service::RecycleBin;

fn root_id(seed: u8) -> slterm_settings::AgentRootId {
    let mut bytes = *uuid::Uuid::now_v7().as_bytes();
    bytes[15] ^= seed;
    slterm_settings::AgentRootId::from_bytes(bytes).unwrap()
}

fn canonical(path: std::path::PathBuf) -> CanonicalPath {
    CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap()
}

pub(super) fn custom_root(
    seed: u8,
    name: &str,
    path: &std::path::Path,
    write: bool,
    terminal: bool,
) -> AgentRoot {
    AgentRoot::custom(
        root_id(seed),
        name.to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities { write, terminal })
}

#[derive(Default)]
struct TestRecycleBin {
    deleted: Mutex<Vec<std::path::PathBuf>>,
}

impl RecycleBin for TestRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> std::io::Result<()> {
        self.deleted.lock().unwrap().push(path.to_path_buf());
        if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    }
}

pub(super) fn draw(window: &mut VisualTestContext) {
    draw_frame(window);
    window.run_until_parked();
}

pub(super) fn wait_until(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    label: &str,
    mut predicate: impl FnMut(&AppRoot) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| predicate(root)) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待超时: {label}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn wait_for_entries(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    root_id: slterm_settings::AgentRootId,
    expected: &[String],
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        cx.run_until_parked();
        let view = root.read_with(cx, |root, _| {
            root.side_views
                .instance(SideViewId::AgentFiles)
                .cloned()
                .expect("AgentFiles 必须已打开")
        });
        let entries = view.read_with(cx, |view, _| {
            view.agent_files_visible_entries_for_test(root_id)
        });
        if entries == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待根层条目超时: actual={entries:?} expected={expected:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub(super) fn open_agent_files_view(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.activate_side_view(SideViewId::AgentFiles, window, cx)
        });
    });
    draw(window);
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::AgentFiles)
            .cloned()
            .expect("AgentFiles 必须已打开")
    })
}

fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// 等待根内某行出现并返回其可见行索引；目录读取是异步后台任务。
pub(super) fn wait_for_row(window: &mut VisualTestContext, root_index: usize, name: &str) -> usize {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        for index in 0..64 {
            let selector = selector(format!("agent-files-row-{root_index}-{index}-{name}"));
            if window.debug_bounds(selector).is_some() {
                return index;
            }
        }
        assert!(std::time::Instant::now() < deadline, "等待树行超时: {name}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// 等待调试元素出现；用于异步预检后才渲染的冲突面。
pub(super) fn wait_for_bounds(window: &mut VisualTestContext, selector: &'static str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        if window.debug_bounds(selector).is_some() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待元素超时: {selector}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

pub(super) fn click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少可点击元素: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    draw(window);
}

pub(super) fn right_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少右键目标: {selector}"));
    window.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::default());
    draw(window);
}

pub(super) fn open_agent_basic_page(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<SettingsView> {
    super::settings_pages::focus_workspace(root, window);
    super::settings_pages::open_settings(window);
    draw(window);
    click(window, "settings-page-agent-basic");
    root.read_with(cx, |root, _| {
        root.settings_overlay
            .as_ref()
            .expect("设置浮层必须已打开")
            .view
            .clone()
    })
}

pub(super) fn set_view_input(
    view: &Entity<SettingsView>,
    window: &mut VisualTestContext,
    which: fn(&SettingsView) -> Option<gpui::Entity<gpui_component::input::InputState>>,
    text: &str,
) {
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            let input = which(view).expect("输入实体必须存在");
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        });
    });
}

pub(super) fn custom_input(
    view: &SettingsView,
) -> Option<gpui::Entity<gpui_component::input::InputState>> {
    view.agent_custom_input.clone()
}

fn alias_input(view: &SettingsView) -> Option<gpui::Entity<gpui_component::input::InputState>> {
    view.agent_alias_input.clone()
}

fn runtime_input(view: &SettingsView) -> Option<gpui::Entity<gpui_component::input::InputState>> {
    view.agent_runtime_input.clone()
}

pub(super) fn saved_configs() -> (
    Arc<Mutex<Vec<AgentFilesConfig>>>,
    settings_agents::AgentFilesConfigSaveHook,
) {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&saved);
    let hook: settings_agents::AgentFilesConfigSaveHook =
        Arc::new(move |config: &AgentFilesConfig| {
            captured.lock().unwrap().push(config.clone());
            Ok(())
        });
    (saved, hook)
}

pub(super) fn seed_agent_files_config(
    root: &Entity<AppRoot>,
    cx: &mut TestAppContext,
    config: AgentFilesConfig,
) {
    root.update(cx, |root, _| {
        root.replace_agent_files_config_for_test(config);
    });
}

/// 展示模式、自定义名单、别名与内置根运行时清单都从真实页面保存。
#[gpui::test]
fn agent_basic_page_edits_display_filter_alias_and_runtime_list(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let (saved, hook) = saved_configs();
    root.update(cx, |root, _| root.set_agent_files_save_for_test(hook));
    let view = open_agent_basic_page(&root, &mut window, cx);

    click(&mut window, "settings-agent-display-custom");
    wait_until(&root, &mut window, cx, "display mode", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.display_mode == AgentDisplayMode::Custom)
    });

    set_view_input(&view, &mut window, custom_input, "skills");
    click(&mut window, "settings-agent-custom-add");
    let pending_value = view.read_with(cx, |view, cx| {
        view.agent_custom_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(
        pending_value.as_deref(),
        Some(""),
        "添加按钮必须消费输入并提交"
    );
    wait_until(&root, &mut window, cx, "custom name", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.custom_names == ["skills"])
    });

    set_view_input(&view, &mut window, alias_input, "claude-custom");
    click(&mut window, "settings-agent-alias-add");
    wait_until(&root, &mut window, cx, "alias", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.aliases == ["claude-custom"])
    });

    set_view_input(&view, &mut window, runtime_input, "settings.json");
    click(&mut window, "settings-agent-runtime-add");
    let claude_root = AgentKind::Claude.builtin_root_id();
    wait_until(&root, &mut window, cx, "runtime list", |root| {
        root.agent_files_config.runtime_names(claude_root) == ["settings.json"]
    });

    let saves = saved.lock().unwrap();
    let last = saves.last().expect("至少写盘一次");
    assert_eq!(
        last.cli("claude").map(|cli| cli.display_mode),
        Some(AgentDisplayMode::Custom)
    );
    assert_eq!(last.runtime_names(claude_root), ["settings.json"]);
}

/// 内置命令命名空间冲突在后台校验阶段拒绝，且不产生写盘。
#[gpui::test]
fn agent_basic_page_rejects_alias_conflict_without_writing(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let (saved, hook) = saved_configs();
    root.update(cx, |root, _| root.set_agent_files_save_for_test(hook));
    let view = open_agent_basic_page(&root, &mut window, cx);

    set_view_input(&view, &mut window, alias_input, "codex");
    click(&mut window, "settings-agent-alias-add");
    let pending_value = view.read_with(cx, |view, cx| {
        view.agent_alias_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(
        pending_value.as_deref(),
        Some(""),
        "别名添加按钮必须消费输入并提交"
    );
    wait_until(&root, &mut window, cx, "alias conflict", |root| {
        root.agent_files_config_error()
            == Some(settings_agents::AgentFilesConfigError::DuplicateAlias)
    });
    assert!(
        saved.lock().unwrap().is_empty(),
        "冲突别名不得进入统一设置写盘"
    );
}

/// 页级恢复默认只复位当前 CLI 与内置根清单，其他 CLI 与共享自定义根保留。
#[gpui::test]
fn agent_basic_page_reset_only_resets_current_cli_and_builtin_runtime(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let claude_root = AgentKind::Claude.builtin_root_id();
    let shared_root = root_id(9);
    let mut config = AgentFilesConfig::default();
    config.set_cli(
        "claude",
        slterm_settings::AgentCliConfig {
            display_mode: AgentDisplayMode::Custom,
            custom_names: vec!["skills".into()],
            aliases: vec!["claude-extra".into()],
            show_runtime_files: true,
        },
    );
    config.set_cli("codex", slterm_settings::AgentCliConfig::default());
    config.set_runtime_names(claude_root, vec!["settings.json".into()]);
    config.set_runtime_names(shared_root, vec!["cache".into()]);
    seed_agent_files_config(&root, cx, config);
    let (saved, hook) = saved_configs();
    root.update(cx, |root, _| root.set_agent_files_save_for_test(hook));
    let _view = open_agent_basic_page(&root, &mut window, cx);

    click(&mut window, "settings-reset-page");
    wait_until(&root, &mut window, cx, "page reset", |root| {
        root.agent_files_config.cli("claude").is_none()
            && root
                .agent_files_config
                .runtime_names(claude_root)
                .is_empty()
    });
    let config = saved.lock().unwrap().last().cloned().expect("必须写盘");
    assert!(config.cli("codex").is_some(), "其他 CLI 配置必须保留");
    assert_eq!(
        config.runtime_names(shared_root),
        ["cache"],
        "共享自定义根清单不得被页级恢复默认清除"
    );
}

/// 展示过滤配置立即作用于真实树：运行时清单隐藏、自定义模式只显示名单。
#[gpui::test]
fn agent_files_display_filter_hides_runtime_entries_and_custom_mode_lists_names(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("claude-home");
    std::fs::create_dir(&agent_dir).unwrap();
    for name in ["settings.json", "skills", "notes"] {
        std::fs::write(agent_dir.join(name), "x\n").unwrap();
    }
    let claude_root = AgentKind::Claude.builtin_root_id();
    let dirs = vec![crate::agent_dirs::AgentGlobalDir {
        cli_id: "claude".to_owned(),
        root_id: claude_root,
        display_name: "Claude Code".to_owned(),
        path: agent_dir.clone(),
        exists: true,
    }];
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(dirs);
    });
    let mut config = AgentFilesConfig::default();
    config.set_runtime_names(claude_root, vec!["settings.json".to_owned()]);
    seed_agent_files_config(&root, cx, config);
    let _view = open_agent_files_view(&root, &mut window, cx);
    wait_for_entries(
        &root,
        &mut window,
        cx,
        claude_root,
        &["notes".to_owned(), "skills".to_owned()],
    );

    let (_, hook) = saved_configs();
    root.update(cx, |root, _| root.set_agent_files_save_for_test(hook));
    let settings = open_agent_basic_page(&root, &mut window, cx);
    set_view_input(&settings, &mut window, custom_input, "skills");
    click(&mut window, "settings-agent-custom-add");
    wait_until(&root, &mut window, cx, "custom name saved", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.custom_names == ["skills"])
    });
    click(&mut window, "settings-agent-display-custom");
    wait_until(&root, &mut window, cx, "custom filter", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.display_mode == AgentDisplayMode::Custom)
    });
    wait_for_entries(&root, &mut window, cx, claude_root, &["skills".to_owned()]);
}

/// 新建、重命名与删除都从真实行菜单进入统一文件操作链。
#[gpui::test]
fn agent_files_tree_creates_renames_and_deletes_through_menu(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("ops-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(1, "Ops", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    let audit = crate::audit::test_support::capture_events();
    let recycle = Arc::new(TestRecycleBin::default());
    root.update(cx, |root, _| {
        root.replace_file_operations_for_test(
            crate::app_shell::file_operation_service::FileOperationService::with_recycle_bin_for_test(
                recycle.clone(),
            ),
        );
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    right_click(&mut window, "agent-files-row-0-0-box");
    assert!(window.debug_bounds("agent-files-menu").is_some());
    click(&mut window, "agent-files-menu-new-file");
    let input = view.read_with(cx, |view, _| {
        view.agent_files_menu_input_for_test().expect("输入态")
    });
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("a.txt", window, cx));
        view.update(cx, |view, cx| view.agent_files_commit_input(window, cx));
    });
    let created = agent_dir.join("box/a.txt");
    wait_until(&root, &mut window, cx, "new file", |_| created.exists());

    // 新建已展开目录，操作回投后直接刷新到新行。
    let row = wait_for_row(&mut window, 0, "a.txt");
    let row_selector = selector(format!("agent-files-row-0-{row}-a.txt"));
    right_click(&mut window, row_selector);
    click(&mut window, "agent-files-menu-rename");
    let input = view.read_with(cx, |view, _| {
        view.agent_files_menu_input_for_test()
            .expect("重命名输入态")
    });
    window.update(|window, cx| {
        input.update(cx, |state, cx| state.set_value("b.txt", window, cx));
        view.update(cx, |view, cx| view.agent_files_commit_input(window, cx));
    });
    let renamed = agent_dir.join("box/b.txt");
    wait_until(&root, &mut window, cx, "rename", |_| {
        renamed.exists() && !created.exists()
    });

    let row = wait_for_row(&mut window, 0, "b.txt");
    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{row}-b.txt")),
    );
    click(&mut window, "agent-files-menu-delete");
    assert!(
        window
            .debug_bounds("agent-files-menu-delete-target-0")
            .is_some(),
        "删除确认必须列出每个目标"
    );
    click(&mut window, "agent-files-menu-confirm");
    wait_until(&root, &mut window, cx, "delete", |_| !renamed.exists());
    assert_eq!(recycle.deleted.lock().unwrap().len(), 1, "删除必须经回收站");
    let audit = audit.text();
    for operation in [
        "agent_root_create",
        "agent_root_rename",
        "agent_root_delete",
    ] {
        assert!(audit.contains(operation), "缺少审计 {operation}: {audit}");
    }
    assert!(audit.contains("agent_files"), "{audit}");
    assert!(
        audit.contains("a.txt") && audit.contains("b.txt"),
        "{audit}"
    );
}

/// 只读根不提供写动作；点击禁用项不产生磁盘副作用。
#[gpui::test]
fn agent_files_read_only_root_denies_write_menu_actions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("readonly-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(2, "ReadOnly", &agent_dir, false, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    right_click(&mut window, "agent-files-row-0-0-box");
    assert!(
        window
            .debug_bounds("agent-files-menu-write-denied")
            .is_none(),
        "不得保留顶部伪状态条目"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-new-file-reason")
            .is_some(),
        "只读根新建必须逐项说明写入被拒"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-copy-reason")
            .is_none(),
        "只读根复制保持可用且不显示原因"
    );
    click(&mut window, "agent-files-menu-new-file");
    assert!(
        window.debug_bounds("agent-files-menu-input").is_none(),
        "禁用动作不得进入输入态"
    );
    assert_eq!(std::fs::read_dir(agent_dir.join("box")).unwrap().count(), 0);
}

/// 只读无终端根逐项显示真实禁用原因，不再插入顶部伪状态条目。
#[gpui::test]
fn agent_files_menu_uses_per_action_reasons_without_pseudo_entries(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("policy-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(21, "Policy", &agent_dir, false, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");

    right_click(&mut window, "agent-files-row-0-0-box");
    for selector in [
        "agent-files-menu-busy",
        "agent-files-menu-write-denied",
        "agent-files-menu-terminal-denied",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "不得保留顶部伪状态条目: {selector}"
        );
    }
    for selector in [
        "agent-files-menu-new-file-reason",
        "agent-files-menu-new-folder-reason",
        "agent-files-menu-rename-reason",
        "agent-files-menu-delete-reason",
        "agent-files-menu-paste-reason",
        "agent-files-menu-open-terminal-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "被禁用动作必须就近显示原因: {selector}"
        );
    }
    for selector in [
        "agent-files-menu-copy",
        "agent-files-menu-cut",
        "agent-files-menu-copy-path",
        "agent-files-menu-copy-relative-path",
        "agent-files-menu-refresh",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "菜单项必须渲染: {selector}"
        );
        let reason: &'static str = Box::leak(format!("{selector}-reason").into_boxed_str());
        assert!(
            window.debug_bounds(reason).is_none(),
            "启用项不得渲染禁用原因: {reason}"
        );
    }
    click(&mut window, "agent-files-menu-new-file");
    assert!(
        window.debug_bounds("agent-files-menu-input").is_none(),
        "禁用动作不得进入输入态"
    );
    assert_eq!(std::fs::read_dir(agent_dir.join("box")).unwrap().count(), 0);
}

/// 跨根复制经 PasteService 执行；跨根剪切被纯转换拒绝且不移动源。
#[gpui::test]
fn agent_files_copy_paste_across_roots_and_cross_root_cut_rejected(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let source_dir = temp.path().join("clip-a");
    let target_dir = temp.path().join("clip-b");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(target_dir.join("inbox")).unwrap();
    std::fs::write(source_dir.join("one.txt"), "one\n").unwrap();
    let source = custom_root(3, "Source", &source_dir, true, false);
    let target = custom_root(4, "Target", &target_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    let audit = crate::audit::test_support::capture_events();
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![source, target]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");

    right_click(&mut window, "agent-files-row-0-0-one.txt");
    click(&mut window, "agent-files-menu-copy");
    right_click(&mut window, "agent-files-row-1-0-inbox");
    click(&mut window, "agent-files-menu-paste");
    let copied = target_dir.join("inbox/one.txt");
    wait_until(&root, &mut window, cx, "cross root copy", |_| {
        copied.exists()
    });

    right_click(&mut window, "agent-files-row-0-0-one.txt");
    click(&mut window, "agent-files-menu-cut");
    right_click(&mut window, "agent-files-row-1-0-inbox");
    click(&mut window, "agent-files-menu-paste");
    // 跨根剪切在纯转换阶段拒绝：源保留、目标不变、提示可见。
    wait_for_bounds(&mut window, "agent-files-notice");
    let notice = view.read_with(cx, |view, _| view.agent_files_notice_for_test());
    assert_eq!(notice, Some(crate::i18n::Message::SidebarAgentOpFailed));
    assert!(source_dir.join("one.txt").exists(), "跨根剪切不得移动源");
    let audit = audit.text();
    assert!(
        audit.contains("agent_root_paste"),
        "粘贴必须写审计: {audit}"
    );
    assert!(audit.contains("one.txt"), "{audit}");
}

/// 冲突聚合：跳过保留既有目标并复制其他项；替换覆盖冲突目标。
#[gpui::test]
fn agent_files_paste_conflict_skip_and_replace_partial(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let source_dir = temp.path().join("paste-a");
    let target_dir = temp.path().join("paste-b");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(target_dir.join("inbox")).unwrap();
    std::fs::write(source_dir.join("one.txt"), "new\n").unwrap();
    std::fs::write(source_dir.join("two.txt"), "two\n").unwrap();
    std::fs::write(target_dir.join("inbox/one.txt"), "old\n").unwrap();
    let source = custom_root(5, "Source", &source_dir, true, false);
    let target = custom_root(6, "Target", &target_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![source, target]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");

    // Ctrl 多选两个源文件后复制；菜单命中多选集。
    for name in ["one.txt", "two.txt"] {
        let index = wait_for_row(&mut window, 0, name);
        let bounds = window
            .debug_bounds(selector(format!("agent-files-row-0-{index}-{name}")))
            .unwrap();
        window.simulate_click(
            bounds.center(),
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        );
        draw(&mut window);
    }
    right_click(&mut window, "agent-files-row-0-0-one.txt");
    click(&mut window, "agent-files-menu-copy");
    right_click(&mut window, "agent-files-row-1-0-inbox");
    click(&mut window, "agent-files-menu-paste");
    wait_for_bounds(&mut window, "agent-files-paste-dialog");
    assert!(
        window
            .debug_bounds("agent-files-paste-conflict-0")
            .is_some(),
        "冲突确认面必须逐项渲染目标"
    );
    let labels = root.read_with(cx, |root, cx| {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        super::super::agent_files_ops::paste_conflict_labels(
            root.agent_files_paste.as_ref().expect("冲突面必须存在"),
            language,
        )
    });
    assert_eq!(labels.len(), 1);
    assert!(
        labels[0].contains("one.txt") && labels[0].contains("inbox"),
        "冲突目标必须包含名称与所在目录: {labels:?}"
    );
    click(&mut window, "agent-files-paste-skip");
    let copied = target_dir.join("inbox/two.txt");
    wait_until(&root, &mut window, cx, "skip partial copy", |_| {
        copied.exists()
    });
    assert_eq!(
        std::fs::read_to_string(target_dir.join("inbox/one.txt")).unwrap(),
        "old\n",
        "跳过的冲突目标不得被覆盖"
    );

    right_click(&mut window, "agent-files-row-1-0-inbox");
    click(&mut window, "agent-files-menu-paste");
    wait_for_bounds(&mut window, "agent-files-paste-dialog");
    click(&mut window, "agent-files-paste-replace");
    wait_until(&root, &mut window, cx, "replace", |_| {
        std::fs::read_to_string(target_dir.join("inbox/one.txt"))
            .ok()
            .as_deref()
            == Some("new\n")
    });
}

/// “在终端中打开”经 AgentRoot 终端能力与 PathPolicy 校验后落在目标目录。
#[gpui::test]
fn agent_files_open_in_terminal_uses_agent_root_grant(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("terminal-root");
    let project_root = temp.path().join("terminal-project");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    std::fs::create_dir(&project_root).unwrap();
    let custom = custom_root(7, "Terminal", &agent_dir, false, true);
    let (root, mut window, state) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    activate_project(&root, &mut window, PROJECT_A);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let attempts = state.borrow().attempts;
    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-open-terminal");
    wait_until(&root, &mut window, cx, "terminal", |root| {
        root.snapshot().terminals().count() == 1
    });
    root.read_with(cx, |root, _| {
        let record = root.snapshot().terminals().next().unwrap();
        assert_eq!(
            record.cwd().as_path(),
            dunce::canonicalize(agent_dir.join("box")).unwrap(),
            "终端 cwd 必须是获准的 Agent 根目录"
        );
    });
    assert_eq!(state.borrow().attempts, attempts + 1);
}

/// 目录删除确认必须标注「目录及全部内容」范围。
#[gpui::test]
fn agent_files_delete_confirm_marks_directory_scope(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("scope");
    std::fs::create_dir_all(agent_dir.join("folder")).unwrap();
    std::fs::write(agent_dir.join("folder/a.txt"), "a\n").unwrap();
    let root_entry = custom_root(9, "Scope", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![root_entry]);
    });
    open_agent_files_view(&root, &mut window, cx);
    let row = wait_for_row(&mut window, 0, "folder");
    right_click(
        &mut window,
        selector(format!("agent-files-row-0-{row}-folder")),
    );
    click(&mut window, "agent-files-menu-delete");
    assert!(
        window
            .debug_bounds("agent-files-menu-delete-target-0")
            .is_some(),
        "目录删除必须列出目标"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-delete-dir-0")
            .is_some(),
        "目录删除必须标注目录范围"
    );
    click(&mut window, "agent-files-menu-cancel");
    assert!(agent_dir.join("folder/a.txt").exists(), "取消零副作用");
}

/// 行菜单锚定右键位置，不再固定渲染在侧栏顶部；Escape 收起。
#[gpui::test]
fn agent_files_menu_anchors_to_right_click_position(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("anchor-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(1, "Anchor", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let _view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    right_click(&mut window, "agent-files-row-0-0-box");

    let row = window
        .debug_bounds("agent-files-row-0-0-box")
        .expect("行必须绘制");
    let menu = window
        .debug_bounds("agent-files-menu")
        .expect("菜单必须绘制");
    assert!(
        menu.top() >= row.top(),
        "菜单必须锚定右键行而不是侧栏顶部: row={row:?} menu={menu:?}"
    );

    window.simulate_keystrokes("escape");
    window.run_until_parked();
    assert!(
        window.debug_bounds("agent-files-menu").is_none(),
        "Escape 必须收起菜单"
    );
}

fn focus_side_view(
    view: &Entity<super::super::side_view::SideView>,
    window: &mut VisualTestContext,
) {
    window.update(|window, cx| {
        if let Some(handle) = view.read(cx).focus_handle.clone() {
            handle.focus(window, cx);
        }
    });
}

fn selected_name(
    view: &Entity<super::super::side_view::SideView>,
    cx: &TestAppContext,
) -> Option<String> {
    view.read_with(cx, |view, _| view.agent_files_selected_text_for_test())
        .and_then(|text| {
            std::path::Path::new(&text)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
}

fn keyboard_fixture(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<AppRoot>,
    VisualTestContext,
    Entity<super::super::side_view::SideView>,
    CanonicalPath,
) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("keyboard-project");
    let agent_dir = temp.path().join("keyboard-root");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    std::fs::write(agent_dir.join("box/inner.txt"), "inner\n").unwrap();
    std::fs::write(agent_dir.join("note.txt"), "body\n").unwrap();
    let id = root_id(7);
    let custom = AgentRoot::custom(
        id,
        "Keys".to_owned(),
        agent_dir.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities {
        write: true,
        terminal: false,
    });
    let (root, mut window, _) = open_root(cx);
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
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    wait_for_row(&mut window, 0, "note.txt");
    let note = canonical(agent_dir.join("note.txt"));
    (temp, root, window, view, note)
}

/// Up/Down 在可见行间移动，Right/Left 展开折叠，Enter 打开文件。
#[gpui::test]
fn agent_files_keyboard_moves_selects_and_opens(cx: &mut TestAppContext) {
    let (_temp, root, mut window, view, _note) = keyboard_fixture(cx);
    focus_side_view(&view, &mut window);
    window.simulate_keystrokes("down");
    draw(&mut window);
    assert_eq!(
        selected_name(&view, cx).as_deref(),
        Some("box"),
        "首行必须选中 box（目录在前）"
    );
    window.simulate_keystrokes("down");
    draw(&mut window);
    assert_eq!(selected_name(&view, cx).as_deref(), Some("note.txt"));
    window.simulate_keystrokes("up");
    draw(&mut window);
    assert_eq!(selected_name(&view, cx).as_deref(), Some("box"));

    window.simulate_keystrokes("right");
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_row_visible_for_test("inner.txt")),
        "Right 必须展开目录并读到子行"
    );
    wait_for_row(&mut window, 0, "inner.txt");
    assert_eq!(
        selected_name(&view, cx).as_deref(),
        Some("box"),
        "展开后选中仍是目录本身"
    );
    window.simulate_keystrokes("right");
    draw(&mut window);
    assert_eq!(
        selected_name(&view, cx).as_deref(),
        Some("inner.txt"),
        "已展开目录的 Right 进入首个子行"
    );
    window.simulate_keystrokes("left");
    draw(&mut window);
    assert_eq!(
        selected_name(&view, cx).as_deref(),
        Some("box"),
        "文件行 Left 回到父级"
    );
    window.simulate_keystrokes("left");
    draw(&mut window);
    assert!(
        window
            .debug_bounds("agent-files-row-0-1-inner.txt")
            .is_none(),
        "已展开目录的 Left 必须折叠"
    );

    window.simulate_keystrokes("down");
    draw(&mut window);
    assert_eq!(selected_name(&view, cx).as_deref(), Some("note.txt"));
    window.simulate_keystrokes("enter");
    for _ in 0..8 {
        draw(&mut window);
        cx.run_until_parked();
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.documents.len()),
        1,
        "Enter 必须打开选中文件"
    );
}

/// F2 进入重命名、Delete 进入确认、Shift+F10 打开行菜单。
#[gpui::test]
fn agent_files_keyboard_rename_delete_and_menu(cx: &mut TestAppContext) {
    let (_temp, _root, mut window, view, _note) = keyboard_fixture(cx);
    focus_side_view(&view, &mut window);
    window.simulate_keystrokes("down");
    draw(&mut window);
    assert!(selected_name(&view, cx).is_some(), "Down 必须建立选中");

    let selected_path = view.read_with(cx, |view, _| view.agent_files_selected_path_for_test());
    assert!(
        selected_path
            .as_ref()
            .is_some_and(|path| { path.as_path().file_name().is_some_and(|name| name == "box") }),
        "选中必须指向 box: {selected_path:?}"
    );
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_some()),
        "F2 必须建立重命名输入态"
    );
    assert!(
        window.debug_bounds("agent-files-menu-input").is_some(),
        "F2 必须进入行内重命名"
    );
    window.simulate_keystrokes("escape");
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "Escape 必须关闭重命名输入态"
    );
    focus_side_view(&view, &mut window);
    draw(&mut window);

    window.simulate_keystrokes("delete");
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-menu-confirm").is_some(),
        "Delete 必须打开删除确认"
    );
    window.simulate_keystrokes("escape");
    draw(&mut window);
    focus_side_view(&view, &mut window);

    window.simulate_keystrokes("shift-f10");
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-menu").is_some(),
        "Shift+F10 必须打开行菜单"
    );
}

/// 根节点右键允许新建，但重命名与删除必须禁用并说明原因。
#[gpui::test]
fn agent_files_root_menu_allows_create_but_not_rename_or_delete(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("root-menu");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let custom = custom_root(9, "RootMenu", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");

    right_click(&mut window, "agent-files-root-0");
    assert!(
        window.debug_bounds("agent-files-menu-new-file").is_some(),
        "根节点必须允许新建"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-rename-reason")
            .is_some(),
        "根节点重命名必须禁用并说明原因"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-delete-reason")
            .is_some(),
        "根节点删除必须禁用并说明原因"
    );
    click(&mut window, "agent-files-menu-new-file");
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_some()),
        "根节点新建必须进入行内输入"
    );
}

/// 文件操作在途时菜单项禁用并显示忙碌原因；点击不再触发动作。
#[gpui::test]
fn agent_files_menu_disables_actions_while_a_file_operation_runs(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};

    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("busy-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(5, "Busy", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let _view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    root.update(cx, |root, cx| {
        root.tasks
            .register(
                TaskId::AgentFilesOperation,
                CancellationToken::new(),
                cx.spawn(async move |_, _| {}),
            )
            .unwrap();
    });

    right_click(&mut window, "agent-files-row-0-0-box");
    assert!(
        window.debug_bounds("agent-files-menu-busy").is_none(),
        "不得保留顶部忙碌伪状态条目"
    );
    for selector in [
        "agent-files-menu-new-file-reason",
        "agent-files-menu-rename-reason",
        "agent-files-menu-delete-reason",
        "agent-files-menu-copy-reason",
        "agent-files-menu-cut-reason",
        "agent-files-menu-paste-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "忙碌时被禁用动作必须就近显示忙碌原因: {selector}"
        );
    }
    click(&mut window, "agent-files-menu-delete");
    assert!(
        window.debug_bounds("agent-files-menu-confirm").is_none(),
        "忙碌时删除项必须禁用"
    );
}

/// 根扫描进行中显示行内加载占位，不显示无说明空白。
#[gpui::test]
fn agent_files_scanning_shows_loading_placeholder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("scan-root");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let custom = custom_root(3, "Scan", &agent_dir, false, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");

    view.update(cx, |view, cx| view.agent_files_set_scanning(true, cx));
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-loading-0").is_some(),
        "扫描中必须显示加载占位"
    );

    view.update(cx, |view, cx| view.agent_files_set_scanning(false, cx));
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-loading-0").is_none(),
        "扫描结束必须撤掉占位"
    );
}

/// 复制路径成功后 Agent 文件侧栏显示与 Explorer 相同的就地确认。
#[gpui::test]
fn agent_files_copy_path_shows_confirmation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("copy-root");
    std::fs::create_dir_all(agent_dir.join("box")).unwrap();
    let custom = custom_root(1, "Copy", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let _view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let expected_absolute = canonical(agent_dir.join("box"))
        .as_path()
        .to_string_lossy()
        .into_owned();
    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-copy-path");
    assert!(
        window.debug_bounds("agent-files-copy-feedback").is_some(),
        "复制路径成功后必须显示确认"
    );
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some(expected_absolute.as_str()));

    right_click(&mut window, "agent-files-row-0-0-box");
    click(&mut window, "agent-files-menu-copy-relative-path");
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("box"));
}

/// 根行没有相对路径：相对路径菜单禁用并显示原因，绝对路径仍可用。
#[gpui::test]
fn agent_files_root_copy_relative_is_disabled_with_reason(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("copy-root");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let custom = custom_root(2, "CopyRoot", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let _view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    window.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".to_owned()))
    });

    right_click(&mut window, "agent-files-root-0");
    assert!(
        window
            .debug_bounds("agent-files-menu-copy-relative-path-reason")
            .is_some(),
        "根行复制相对路径必须展示禁用原因"
    );
    click(&mut window, "agent-files-menu-copy-relative-path");
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("sentinel"));
    assert!(
        window.debug_bounds("agent-files-copy-feedback").is_none(),
        "禁用项不得产生成功反馈"
    );

    let expected_absolute = canonical(agent_dir.clone())
        .as_path()
        .to_string_lossy()
        .into_owned();
    right_click(&mut window, "agent-files-root-0");
    click(&mut window, "agent-files-menu-copy-path");
    let clipboard = window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some(expected_absolute.as_str()));
    assert!(window.debug_bounds("agent-files-copy-feedback").is_some());
}

#[gpui::test]
fn agent_files_inline_rename_focuses_input_and_commits_on_enter(cx: &mut TestAppContext) {
    let (temp, _root, mut window, view, _note) = keyboard_fixture(cx);
    focus_side_view(&view, &mut window);
    window.simulate_keystrokes("down");
    draw(&mut window);
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-files-menu-input").is_some(),
        "F2 必须进入行内重命名"
    );
    let input = view
        .read_with(cx, |view, _| view.agent_files_menu_input_for_test())
        .expect("重命名输入态必须存在");
    window.update(|window, cx| {
        input.update(cx, |state, cx| {
            state.set_value("renamed-dir".to_owned(), window, cx);
        });
    });
    let focused = window.update(|window, cx| input.read(cx).focus_handle(cx).is_focused(window));
    assert!(focused, "行内重命名输入必须持有键盘焦点");
    window.simulate_keystrokes("enter");
    wait_for_bounds(&mut window, "agent-files-row-0-0-renamed-dir");
    assert!(
        temp.path().join("keyboard-root/renamed-dir").exists(),
        "Enter 必须提交重命名并真实落盘"
    );
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "提交后必须退出输入态"
    );
}

/// AgentFiles 剪贴板快捷键与 Explorer 语义一致：Ctrl+C/X/A 共用应用剪贴板。
#[gpui::test]
fn agent_files_ctrl_clipboard_shortcuts_match_explorer(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("clipboard-root");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("note.txt"), "body").unwrap();
    let custom = custom_root(17, "Clipboard", &agent_dir, true, false);
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom]);
    });
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    let row_index = wait_for_row(&mut window, 0, "note.txt");
    let selector = selector(format!("agent-files-row-0-{row_index}-note.txt"));
    click(&mut window, selector);
    focus_side_view(&view, &mut window);
    draw(&mut window);

    window.simulate_keystrokes("ctrl-c");
    draw(&mut window);
    root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+C 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Copy);
    });

    window.simulate_keystrokes("ctrl-a");
    draw(&mut window);
    assert!(
        !view.read_with(cx, |view, _| view
            .agent_files_multi_selection_is_empty_for_test()),
        "Ctrl+A 必须选中可见行"
    );

    window.simulate_keystrokes("ctrl-x");
    draw(&mut window);
    root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+X 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Cut);
    });
}

fn ctrl_click(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 Ctrl 点击目标: {selector}"));
    window.simulate_click(
        bounds.center(),
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    draw(window);
}

fn clear_agent_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

fn poll_agent_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
}

fn has_agent_notice(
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

fn wait_for_agent_document(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    path: &CanonicalPath,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw(window);
        cx.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.snapshot()
                .documents()
                .any(|(_, location)| location.canonical_path() == path)
        }) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Agent 文档未打开: {path:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn agent_tree_fixture(
    cx: &mut TestAppContext,
    seed: u8,
    files: &[&str],
    dirs: &[&str],
    write: bool,
    terminal: bool,
) -> (
    tempfile::TempDir,
    Entity<AppRoot>,
    VisualTestContext,
    Entity<super::super::side_view::SideView>,
    std::path::PathBuf,
) {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("agent-tree");
    std::fs::create_dir_all(&agent_dir).unwrap();
    for dir in dirs {
        std::fs::create_dir_all(agent_dir.join(dir)).unwrap();
    }
    for file in files {
        std::fs::write(agent_dir.join(file), format!("{file}\n")).unwrap();
    }
    let custom = custom_root(seed, "AgentTree", &agent_dir, write, terminal);
    let project_root = temp.path().join("agent-tree-project");
    std::fs::create_dir_all(&project_root).unwrap();
    let (root, mut window, _) = open_root(cx);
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
    let view = open_agent_files_view(&root, &mut window, cx);
    wait_for_bounds(&mut window, "agent-files-root-0");
    for file in files {
        wait_for_row(&mut window, 0, file);
    }
    (temp, root, window, view, agent_dir)
}

/// Ctrl 单选 1 项按单选处理：当前行属于集合，F2/Enter/菜单可用。
#[gpui::test]
fn agent_files_ctrl_single_selection_uses_single_target_semantics(cx: &mut TestAppContext) {
    let (_temp, root, mut window, view, agent_dir) =
        agent_tree_fixture(cx, 31, &["a.txt", "b.txt"], &[], true, true);
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let row_b = wait_for_row(&mut window, 0, "b.txt");
    let a_selector = selector(format!("agent-files-row-0-{row_a}-a.txt"));
    let b_selector = selector(format!("agent-files-row-0-{row_b}-b.txt"));
    let b = canonical(agent_dir.join("b.txt"));
    click(&mut window, a_selector);
    ctrl_click(&mut window, b_selector);
    view.read_with(cx, |view, _| {
        let selection = view.agent_files_multi_selection_for_test();
        assert_eq!(selection, vec![b.clone()], "Ctrl 单选仅保留被点行");
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(b.clone()),
            "当前行必须属于集合"
        );
    });

    focus_side_view(&view, &mut window);
    draw(&mut window);
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_some()),
        "Ctrl 单选 1 项时 F2 必须进入重命名"
    );
    window.simulate_keystrokes("escape");
    draw(&mut window);

    right_click(&mut window, b_selector);
    assert!(window.debug_bounds("agent-files-menu-open").is_some());
    for selector in [
        "agent-files-menu-open-reason",
        "agent-files-menu-open-terminal-reason",
        "agent-files-menu-rename-reason",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "Ctrl 单选 1 项不得按多选禁用: {selector}"
        );
    }
    window.simulate_keystrokes("escape");
    draw(&mut window);

    focus_side_view(&view, &mut window);
    draw(&mut window);
    window.simulate_keystrokes("enter");
    wait_for_agent_document(&root, &mut window, cx, &b);

    // 空剪贴板 Ctrl+V 投递剪贴板为空原因。
    focus_side_view(&view, &mut window);
    draw(&mut window);
    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("ctrl-v");
    draw(&mut window);
    poll_agent_notices(&root, cx);
    assert!(
        has_agent_notice(&root, cx, crate::i18n::Message::SidebarAgentClipboardEmpty),
        "空剪贴板粘贴必须提示原因"
    );
    assert!(window.debug_bounds("agent-files-paste-dialog").is_none());

    // 根行按单选处理但重命名/删除命中通用不可用。
    right_click(&mut window, "agent-files-root-0");
    window.simulate_keystrokes("escape");
    draw(&mut window);
    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "根行 F2 必须禁用"
    );
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuDisabled
    ));
    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("delete");
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-delete-dialog").is_none());
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuDisabled
    ));
}

/// Ctrl+A 仅一个可见行时仍按单选处理。
#[gpui::test]
fn agent_files_select_all_with_single_visible_row_stays_single(cx: &mut TestAppContext) {
    let (_temp, root, mut window, view, agent_dir) =
        agent_tree_fixture(cx, 32, &["solo.txt"], &[], true, false);
    let solo = canonical(agent_dir.join("solo.txt"));
    focus_side_view(&view, &mut window);
    draw(&mut window);
    window.simulate_keystrokes("ctrl-a");
    draw(&mut window);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_multi_selection_for_test(),
            vec![solo.clone()]
        );
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(solo.clone())
        );
    });
    window.simulate_keystrokes("enter");
    wait_for_agent_document(&root, &mut window, cx, &solo);
}

/// 多选态动作整集排序去重；Enter/F2 阻断并投递通用提示。
#[gpui::test]
fn agent_files_multi_selection_invariants_and_keyboard_guards(cx: &mut TestAppContext) {
    let (_temp, root, mut window, view, agent_dir) =
        agent_tree_fixture(cx, 33, &["a.txt", "b.txt", "c.txt"], &["dest"], true, true);
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let row_b = wait_for_row(&mut window, 0, "b.txt");
    let row_c = wait_for_row(&mut window, 0, "c.txt");
    let a_selector = selector(format!("agent-files-row-0-{row_a}-a.txt"));
    let b_selector = selector(format!("agent-files-row-0-{row_b}-b.txt"));
    let c_selector = selector(format!("agent-files-row-0-{row_c}-c.txt"));
    let a = canonical(agent_dir.join("a.txt"));
    let b = canonical(agent_dir.join("b.txt"));
    let c = canonical(agent_dir.join("c.txt"));
    let dest = canonical(agent_dir.join("dest"));

    click(&mut window, a_selector);
    ctrl_click(&mut window, b_selector);
    ctrl_click(&mut window, c_selector);
    view.read_with(cx, |view, _| {
        let selection = view.agent_files_multi_selection_for_test();
        assert_eq!(selection, vec![b.clone(), c.clone()]);
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(c.clone()),
            "当前行必须属于集合"
        );
    });

    right_click(&mut window, b_selector);
    assert!(
        window.debug_bounds("agent-files-menu-open").is_none(),
        "多选不出现单目标打开项"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-open-terminal")
            .is_none(),
        "多选不出现终端打开项"
    );
    assert!(
        window
            .debug_bounds("agent-files-menu-rename-reason")
            .is_some(),
        "多选重命名必须禁用并显示原因"
    );
    view.read_with(cx, |view, _| {
        let selection = view.agent_files_multi_selection_for_test();
        assert_eq!(selection, vec![b.clone(), c.clone()]);
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(b.clone()),
            "右键集合内行设为当前行"
        );
    });
    if let Some(rename) = window.debug_bounds("agent-files-menu-rename") {
        window.simulate_click(rename.center(), Modifiers::default());
        draw(&mut window);
    }
    assert!(
        view.read_with(cx, |view, _| view
            .agent_files_menu_input_for_test()
            .is_none()),
        "禁用重命名项不得进入输入"
    );
    if window.debug_bounds("agent-files-menu").is_some() {
        window.simulate_keystrokes("escape");
        draw(&mut window);
    }

    clear_agent_notices(&root, cx);
    focus_side_view(&view, &mut window);
    draw(&mut window);
    window.simulate_keystrokes("enter");
    draw(&mut window);
    assert_eq!(root.read_with(cx, |root, _| root.documents.len()), 0);
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuDisabled
    ));

    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(view.read_with(cx, |view, _| {
        view.agent_files_menu_input_for_test().is_none()
    }));
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuDisabled
    ));

    // 多选删除允许，目标是整集按路径排序。
    window.simulate_keystrokes("delete");
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-delete-dialog").is_some());
    let mut expected_targets = vec![b.clone(), c.clone()];
    expected_targets.sort();
    let actual_targets = root.read_with(cx, |root, _| {
        root.agent_files_delete_confirm.as_ref().map(|confirm| {
            confirm
                .targets
                .iter()
                .map(|target| target.path.clone())
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(actual_targets, Some(expected_targets));
    click(&mut window, "agent-files-menu-cancel");
    focus_side_view(&view, &mut window);
    draw(&mut window);

    // 剪贴板多选目标排序去重。
    window.simulate_keystrokes("ctrl-c");
    draw(&mut window);
    let tree_root_id = view
        .read_with(cx, |view, _| view.agent_files_root_ids_for_test())
        .first()
        .copied()
        .expect("Agent 根身份必须存在");
    let target = slterm_sidebar::PasteTarget {
        root: slterm_sidebar::FileTreeRoot::Agent(tree_root_id),
        directory: dest.clone(),
    };
    let mut expected = vec![b.clone(), c.clone()];
    expected.sort();
    let sources = root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+C 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Copy);
        clipboard
            .plan_paste(target.clone())
            .items
            .into_iter()
            .map(|item| item.source.path)
            .collect::<Vec<_>>()
    });
    assert_eq!(sources, expected);
    window.simulate_keystrokes("ctrl-x");
    draw(&mut window);
    let sources = root.read_with(cx, |root, _| {
        let clipboard = root.file_clipboard.as_ref().expect("Ctrl+X 必须写入剪贴板");
        assert_eq!(clipboard.mode(), slterm_sidebar::FileClipboardMode::Cut);
        clipboard
            .plan_paste(target)
            .items
            .into_iter()
            .map(|item| item.source.path)
            .collect::<Vec<_>>()
    });
    assert_eq!(sources, expected);

    // 移除集合成员后只剩 1 项：当前行属于剩余集合。
    ctrl_click(&mut window, c_selector);
    view.read_with(cx, |view, _| {
        assert_eq!(view.agent_files_multi_selection_for_test(), vec![b.clone()]);
        assert_eq!(
            view.agent_files_selected_path_for_test(),
            Some(b.clone()),
            "当前行必须属于剩余集合"
        );
    });
    ctrl_click(&mut window, b_selector);
    view.read_with(cx, |view, _| {
        assert!(
            view.agent_files_multi_selection_for_test().is_empty(),
            "移除到 0 项回到单选态"
        );
        assert_eq!(view.agent_files_selected_path_for_test(), Some(b.clone()));
    });

    // 右键集合外行收敛为单选。
    click(&mut window, a_selector);
    ctrl_click(&mut window, a_selector);
    ctrl_click(&mut window, b_selector);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_files_multi_selection_for_test(),
            vec![a.clone(), b.clone()]
        );
    });
    right_click(&mut window, c_selector);
    view.read_with(cx, |view, _| {
        assert!(
            view.agent_files_multi_selection_for_test().is_empty(),
            "右键集合外行必须清空多选"
        );
        assert_eq!(view.agent_files_selected_path_for_test(), Some(c.clone()));
    });
    assert!(window.debug_bounds("agent-files-menu-open").is_some());
    assert!(
        window
            .debug_bounds("agent-files-menu-open-reason")
            .is_none()
    );
    window.simulate_keystrokes("escape");
    draw(&mut window);
}

/// 只读根键盘动作按能力拒绝，不产生输入框、确认面、剪贴板或粘贴面。
#[gpui::test]
fn agent_files_read_only_keyboard_actions_notify_and_do_nothing(cx: &mut TestAppContext) {
    let (_temp, root, mut window, view, _agent_dir) =
        agent_tree_fixture(cx, 34, &["a.txt"], &[], false, false);
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let a_selector = selector(format!("agent-files-row-0-{row_a}-a.txt"));
    click(&mut window, a_selector);
    focus_side_view(&view, &mut window);
    draw(&mut window);

    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("f2");
    draw(&mut window);
    assert!(view.read_with(cx, |view, _| {
        view.agent_files_menu_input_for_test().is_none()
    }));
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuWriteDenied
    ));

    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("delete");
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-delete-dialog").is_none());
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuWriteDenied
    ));

    // 只读根复制仍可用，粘贴因能力拒绝被阻断。
    window.simulate_keystrokes("ctrl-c");
    draw(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.file_clipboard.is_some()),
        "只读根复制必须仍可用"
    );
    clear_agent_notices(&root, cx);
    window.simulate_keystrokes("ctrl-v");
    draw(&mut window);
    assert!(window.debug_bounds("agent-files-paste-dialog").is_none());
    poll_agent_notices(&root, cx);
    assert!(has_agent_notice(
        &root,
        cx,
        crate::i18n::Message::SidebarAgentMenuWriteDenied
    ));
}

/// 忙碌时 Agent 键盘动作阻断并投递忙碌提示，零副作用。
#[gpui::test]
fn agent_files_busy_keyboard_actions_notify_and_do_nothing(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::task_service::{CancellationToken, TaskId};

    let (_temp, root, mut window, view, _agent_dir) =
        agent_tree_fixture(cx, 35, &["a.txt"], &[], true, false);
    let row_a = wait_for_row(&mut window, 0, "a.txt");
    let a_selector = selector(format!("agent-files-row-0-{row_a}-a.txt"));
    click(&mut window, a_selector);
    focus_side_view(&view, &mut window);
    draw(&mut window);
    root.update(cx, |root, cx| {
        root.tasks
            .register(
                TaskId::AgentFilesOperation,
                CancellationToken::new(),
                cx.spawn(async move |_, _| {}),
            )
            .unwrap();
    });

    for (keystrokes, check) in [
        ("f2", 0_u8),
        ("delete", 1),
        ("ctrl-c", 2),
        ("ctrl-x", 2),
        ("ctrl-v", 2),
    ] {
        clear_agent_notices(&root, cx);
        window.simulate_keystrokes(keystrokes);
        draw(&mut window);
        poll_agent_notices(&root, cx);
        assert!(
            has_agent_notice(&root, cx, crate::i18n::Message::SidebarFileOperationBusy),
            "{keystrokes} 必须投递忙碌提示"
        );
        match check {
            0 => assert!(view.read_with(cx, |view, _| {
                view.agent_files_menu_input_for_test().is_none()
            })),
            1 => assert!(window.debug_bounds("agent-files-delete-dialog").is_none()),
            _ => {}
        }
    }
    assert!(
        root.read_with(cx, |root, _| root.file_clipboard.is_none()),
        "忙碌时剪贴板不得修改"
    );
    assert!(window.debug_bounds("agent-files-paste-dialog").is_none());
}
