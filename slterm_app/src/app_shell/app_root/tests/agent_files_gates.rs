//! Agent 基础配置读取失败、保存中与未加载态的统一门禁测试。

use std::sync::{Arc, Mutex};

use gpui::Modifiers;
use slterm_settings::{AgentDisplayMode, AgentFilesConfig};

use super::agent_files_ops::{
    click, custom_input, custom_root, draw, open_agent_basic_page, saved_configs,
    seed_agent_files_config, set_view_input, wait_until,
};
use super::*;
use crate::ai_agents::AgentKind;
use crate::app_shell::app_root::settings_agents;

/// 读取失败不得把默认快照标为已加载；编辑被拒且不写盘，显式重试后可恢复。
#[gpui::test]
fn agent_files_load_failure_blocks_edits_and_retries_without_overwrite(cx: &mut TestAppContext) {
    use std::collections::VecDeque;

    let (root, mut window, _) = open_root(cx);
    let (saved, save_hook) = saved_configs();
    let attempts = Arc::new(Mutex::new(VecDeque::from([
        Err(settings_agents::AgentFilesConfigError::Read),
        Err(settings_agents::AgentFilesConfigError::Read),
        Ok({
            let mut config = AgentFilesConfig::default();
            config.set_cli(
                "claude",
                slterm_settings::AgentCliConfig {
                    custom_names: vec!["recovered".into()],
                    ..slterm_settings::AgentCliConfig::default()
                },
            );
            config
        }),
    ])));
    let attempts_for_hook = Arc::clone(&attempts);
    root.update(cx, |root, _| {
        root.set_agent_files_save_for_test(save_hook);
        root.set_agent_files_loading_hook_for_test(Arc::new(move || {
            attempts_for_hook
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(settings_agents::AgentFilesConfigError::Read))
        }));
        root.reset_agent_files_config_loading_for_test();
    });
    let view = open_agent_basic_page(&root, &mut window, cx);
    wait_until(&root, &mut window, cx, "load failure", |root| {
        !root.agent_files_config_loaded
            && root.agent_files_config_error() == Some(settings_agents::AgentFilesConfigError::Read)
    });
    draw(&mut window);
    assert!(window.debug_bounds("settings-agent-files-error").is_some());
    assert!(window.debug_bounds("settings-agent-files-saving").is_some());
    assert!(window.debug_bounds("settings-agent-files-retry").is_some());

    // 未就绪时控件禁用：点击显示模式与添加均不提交、不清空输入。
    click(&mut window, "settings-agent-display-custom");
    set_view_input(&view, &mut window, custom_input, "blocked");
    click(&mut window, "settings-agent-custom-add");
    let input_value = view.read_with(cx, |view, cx| {
        view.agent_custom_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(
        input_value.as_deref(),
        Some("blocked"),
        "失败态不得消费输入"
    );
    assert!(saved.lock().unwrap().is_empty(), "失败态不得写盘");

    // 直接提交候选也必须被拒并触发重读，不得覆盖磁盘段。
    root.update(cx, |root, cx| {
        let mut candidate = root.agent_files_config.clone();
        candidate.set_runtime_names(AgentKind::Claude.builtin_root_id(), vec!["x".into()]);
        assert!(!root.commit_agent_files_config(candidate, cx));
    });
    wait_until(&root, &mut window, cx, "second failure", |root| {
        root.agent_files_config_error() == Some(settings_agents::AgentFilesConfigError::Read)
    });
    root.read_with(cx, |root, _| {
        assert!(!root.agent_files_config_loaded);
        assert!(
            root.agent_files_config
                .runtime_names(AgentKind::Claude.builtin_root_id())
                .is_empty()
        );
    });
    assert!(saved.lock().unwrap().is_empty(), "读取失败期间不得调用保存");

    click(&mut window, "settings-agent-files-retry");
    wait_until(&root, &mut window, cx, "retry success", |root| {
        root.agent_files_config_loaded
            && root
                .agent_files_config
                .cli("claude")
                .is_some_and(|cli| cli.custom_names == ["recovered"])
    });
    root.read_with(cx, |root, _| {
        assert!(root.agent_files_config_error().is_none());
    });
    assert!(saved.lock().unwrap().is_empty(), "仅读取重试不得写盘");
}

/// 保存中所有编辑入口统一拒绝并显示原因，成功后才接受新编辑。
#[gpui::test]
fn agent_files_saving_state_blocks_all_edit_entries_visibly(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let mut seeded = AgentFilesConfig::default();
    seeded.set_cli(
        "claude",
        slterm_settings::AgentCliConfig {
            display_mode: AgentDisplayMode::All,
            custom_names: vec!["existing".into()],
            aliases: Vec::new(),
            show_runtime_files: true,
        },
    );
    seeded.set_runtime_names(
        AgentKind::Claude.builtin_root_id(),
        vec!["settings.json".into()],
    );
    seed_agent_files_config(&root, cx, seeded);
    let (saved, hook) = saved_configs();
    root.update(cx, |root, _| root.set_agent_files_save_for_test(hook));
    let view = open_agent_basic_page(&root, &mut window, cx);
    root.update(cx, |root, cx| {
        root.set_agent_files_saving_for_test(true);
        cx.notify();
    });
    draw(&mut window);
    assert!(window.debug_bounds("settings-agent-files-saving").is_some());

    click(&mut window, "settings-agent-display-custom");
    click(&mut window, "settings-agent-custom-chip-0-remove");
    set_view_input(&view, &mut window, custom_input, "new");
    click(&mut window, "settings-agent-custom-add");
    let input_value = view.read_with(cx, |view, cx| {
        view.agent_custom_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
    });
    assert_eq!(input_value.as_deref(), Some("new"), "保存中不得清空输入");
    assert!(saved.lock().unwrap().is_empty(), "保存中不得重复写盘");
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.agent_files_config.cli("claude").unwrap().custom_names,
            vec!["existing".to_owned()]
        );
    });

    view.update(cx, |view, cx| {
        view.agent_set_display_mode(AgentDisplayMode::Custom, cx)
    });
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_basic_error,
            Some(crate::i18n::Message::SettingsAgentFilesSaving)
        );
    });
    window.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.agent_remove_custom_name("existing".into(), window, cx);
        });
    });
    view.update(cx, |view, cx| view.agent_reset_builtin_runtime(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.agent_basic_error,
            Some(crate::i18n::Message::SettingsAgentFilesSaving)
        );
    });
    assert!(saved.lock().unwrap().is_empty());

    root.update(cx, |root, cx| {
        root.set_agent_files_saving_for_test(false);
        cx.notify();
    });
    draw(&mut window);
    click(&mut window, "settings-agent-display-custom");
    wait_until(&root, &mut window, cx, "edit accepted", |root| {
        root.agent_files_config
            .cli("claude")
            .is_some_and(|cli| cli.display_mode == AgentDisplayMode::Custom)
    });
    assert!(!saved.lock().unwrap().is_empty());
}

/// 未加载的运行时清单编辑被拒并保留输入，不静默清空或先改内存。
#[gpui::test]
fn agent_roots_runtime_edit_rejects_unloaded_config_visibly(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let entry = custom_root(1, "UnloadedRoot", &custom, false, false);
    let id = entry.id();
    let (root, mut window, _) = open_root(cx);
    let (saved, hook) = saved_configs();
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![entry]);
        root.replace_agent_files_config_for_test(AgentFilesConfig::default());
        root.set_agent_files_save_for_test(hook);
        root.block_agent_files_load_for_test();
        root.reset_agent_files_config_loading_for_test();
    });
    super::agent_roots_ui::open_agent_roots(&root, &mut window);
    let runtime = window.debug_bounds("agent-root-runtime-0").unwrap();
    window.simulate_click(runtime.center(), Modifiers::default());
    draw(&mut window);
    assert!(window.debug_bounds("agent-root-runtime-blocked").is_some());

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_agent_root_runtime_input_for_test("settings.json", window, cx);
        });
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.add_agent_root_runtime_name(window, cx));
    });
    draw(&mut window);
    assert!(
        window.debug_bounds("agent-roots-error").is_some(),
        "未加载态提交必须显示可见拒绝原因"
    );
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.agent_roots_runtime_input_value_for_test(cx).as_deref(),
            Some("settings.json"),
            "未就绪拒绝不得清空用户输入"
        );
        assert!(root.agent_files_config.runtime_names(id).is_empty());
    });
    assert!(saved.lock().unwrap().is_empty());
}
