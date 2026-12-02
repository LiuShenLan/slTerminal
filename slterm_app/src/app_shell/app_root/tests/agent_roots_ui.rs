//! 设置页 AgentRoot 管理：列表、改名、能力开关、删除与新增的重复拒绝。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::Modifiers;
use slterm_settings::AgentRoot;

use super::*;
use crate::platform::windows_integration::FakeWindowsIntegration;

fn root_id(seed: u64) -> slterm_settings::AgentRootId {
    let mut bytes = *uuid::Uuid::now_v7().as_bytes();
    bytes[15] ^= seed as u8;
    slterm_settings::AgentRootId::from_bytes(bytes).unwrap()
}

fn custom_root(seed: u64, name: &str, path: &std::path::Path) -> AgentRoot {
    AgentRoot::custom(
        root_id(seed),
        name.to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap()
}

fn open_agent_roots(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    super::settings_pages::focus_workspace(root, window);
    super::settings_pages::open_settings(window);
    draw_frame(window);
    let page = window.debug_bounds("settings-page-agent-basic").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(window);
    let open = window.debug_bounds("settings-open-agent-roots").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(window);
}

fn wait_until(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    mut predicate: impl FnMut(&AppRoot) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| predicate(root)) {
            return;
        }
        assert!(Instant::now() < deadline, "等待 AgentRoot 状态超时");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Agent 基础页提供根管理入口并列出已登记自定义根，Esc 关闭。
#[gpui::test]
fn agent_basic_page_opens_agent_roots_dialog(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let custom_entry = custom_root(1, "Custom", &custom);
    let (root_entity, mut window, _state) = open_root(cx);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_entry]);
    });
    open_agent_roots(&root_entity, &mut window);

    assert!(window.debug_bounds("agent-roots-dialog").is_some());
    assert!(window.debug_bounds("agent-root-row-0").is_some());
    assert!(window.debug_bounds("agent-root-add").is_some());

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(window.debug_bounds("agent-roots-dialog").is_none());
}

/// 改名经统一设置写通道落盘后才采纳运行值。
#[gpui::test]
fn agent_roots_dialog_renames_root_after_save(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let (root_entity, mut window, _state) = open_root(cx);
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "Before", &custom)]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);

    let rename = window.debug_bounds("agent-root-rename-0").unwrap();
    window.simulate_click(rename.center(), Modifiers::default());
    draw_frame(&mut window);
    window.update(|window, cx| {
        root_entity.update(cx, |root, cx| {
            root.set_agent_root_rename_for_test("After", window, cx);
        });
    });
    let save = window.debug_bounds("agent-root-rename-save").unwrap();
    window.simulate_click(save.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots
            .first()
            .is_some_and(|root| root.display_name() == "After")
    });
    let saves = saved.lock().unwrap();
    assert_eq!(
        saves.last().unwrap()[0].display_name(),
        "After",
        "落盘候选必须携带新名称"
    );
}

/// 能力开关写盘成功后推进授权代次。
#[gpui::test]
fn agent_roots_dialog_capability_toggle_advances_authorization(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let (root_entity, mut window, _state) = open_root(cx);
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "Custom", &custom)]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);
    let before = crate::app_shell::authorization::current_generation();
    let audit = crate::audit::test_support::capture_events();

    let toggle = window.debug_bounds("agent-root-write-0").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots
            .first()
            .is_some_and(|root| root.capabilities().write)
    });
    assert!(
        saved.lock().unwrap().last().unwrap()[0]
            .capabilities()
            .write
    );
    assert!(
        crate::app_shell::authorization::current_generation() > before,
        "能力变化必须推进授权代次"
    );
    let audit = audit.text();
    assert!(
        audit.contains("agent_root_capability"),
        "能力变化必须写审计: {audit}"
    );
    assert!(audit.contains("settings_agent_roots"), "{audit}");
    assert!(
        audit.contains("result=\"ok\"") || audit.contains("result=ok"),
        "{audit}"
    );
    assert!(!audit.contains("Custom"), "审计不得携带配置内容: {audit}");
}

/// 删除根后列表与落盘候选同步移除。
#[gpui::test]
fn agent_roots_dialog_deletes_root(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let (root_entity, mut window, _state) = open_root(cx);
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "Custom", &custom)]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);

    // 第一次点击只打开确认面：展示名称、路径、能力与运行时清单。
    let delete = window.debug_bounds("agent-root-delete-0").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    draw_frame(&mut window);
    for selector in [
        "agent-root-delete-confirm-panel",
        "agent-root-delete-detail-name",
        "agent-root-delete-detail-path",
        "agent-root-delete-detail-capabilities",
        "agent-root-delete-detail-runtime",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "删除确认必须显示 {selector}"
        );
    }
    assert!(
        !saved.lock().unwrap().iter().any(|roots| roots.is_empty()),
        "确认前不得提交删除"
    );
    assert!(
        root_entity.read_with(cx, |root, _| root.custom_agent_roots.len() == 1),
        "确认前配置不得变化"
    );

    // 取消零副作用。
    let cancel = window.debug_bounds("agent-root-delete-cancel").unwrap();
    window.simulate_click(cancel.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("agent-root-delete-confirm-panel")
            .is_none()
    );

    // 再次打开并确认后才提交。
    let delete = window.debug_bounds("agent-root-delete-0").unwrap();
    window.simulate_click(delete.center(), Modifiers::default());
    draw_frame(&mut window);
    let confirm = window.debug_bounds("agent-root-delete-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots.is_empty()
    });
    assert!(saved.lock().unwrap().last().unwrap().is_empty());
    draw_frame(&mut window);
    assert!(window.debug_bounds("agent-root-row-0").is_none());
}

/// 自定义根的运行时清单从根管理对话框编辑并按根身份持久。
#[gpui::test]
fn agent_roots_dialog_edits_custom_root_runtime_files(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let custom = temp.path().join("custom");
    std::fs::create_dir(&custom).unwrap();
    let custom_entry = custom_root(1, "Custom", &custom);
    let custom_id = custom_entry.id();
    let (root_entity, mut window, _state) = open_root(cx);
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    let (_, config_hook) = super::agent_files_ops::saved_configs();
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_entry]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
        root.set_agent_files_save_for_test(config_hook);
    });
    open_agent_roots(&root_entity, &mut window);

    let runtime = window.debug_bounds("agent-root-runtime-0").unwrap();
    window.simulate_click(runtime.center(), Modifiers::default());
    draw_frame(&mut window);
    window.update(|window, cx| {
        root_entity.update(cx, |root, cx| {
            root.set_agent_root_runtime_input_for_test("settings.json", window, cx);
        });
    });
    click_selector(&mut window, "agent-root-runtime-add");
    wait_until(&root_entity, &mut window, cx, |root| {
        root.agent_files_config.runtime_names(custom_id) == ["settings.json"]
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-root-runtime-chip-0").is_some(),
        "新增运行时清单项必须出现在编辑面"
    );
}

fn click_selector(window: &mut VisualTestContext, selector: &'static str) {
    let bounds = window.debug_bounds(selector).unwrap();
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

/// 新增根经目录选择与真实查重；重复目录拒绝且不写盘。
#[gpui::test]
fn agent_roots_dialog_adds_root_and_rejects_duplicate(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let second = temp.path().join("second");
    for directory in [&first, &second] {
        std::fs::create_dir(directory).unwrap();
    }
    let windows = Arc::new(FakeWindowsIntegration::default());
    let (root_entity, mut window) =
        super::open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    let saved = Arc::new(Mutex::new(Vec::<Vec<AgentRoot>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![custom_root(1, "Existing", &first)]);
        root.set_agent_roots_save_for_test(Arc::new(move |roots| {
            captured.lock().unwrap().push(roots.to_vec());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);

    windows.set_folder_target(Some(second));
    let add = window.debug_bounds("agent-root-add").unwrap();
    window.simulate_click(add.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.custom_agent_roots.len() == 2
    });
    assert_eq!(saved.lock().unwrap().last().unwrap().len(), 2);

    windows.set_folder_target(Some(first));
    let add = window.debug_bounds("agent-root-add").unwrap();
    window.simulate_click(add.center(), Modifiers::default());
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("agent-roots-error").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "等待重复目录提示超时");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        root_entity.read_with(cx, |root, _| root.custom_agent_roots.len()),
        2,
        "重复目录不得新增根"
    );
    assert_eq!(saved.lock().unwrap().len(), 1, "重复候选不得写盘");
}

/// 根设置读取失败与未解析条目在设置页显示专用错误。
#[gpui::test]
fn agent_roots_dialog_surfaces_load_error_and_unresolved_items(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("unresolved-root");
    std::fs::create_dir_all(&path).unwrap();
    let (root, mut window, _) = open_root(cx);
    open_agent_roots(&root, &mut window);
    let bad = AgentRoot::custom(
        root_id(7),
        "Broken".to_owned(),
        path.to_string_lossy().into_owned(),
    )
    .unwrap();
    root.update(cx, |root, cx| {
        root.agent_roots_error = Some(crate::agent_root_service::AgentRootLoadError::Invalid);
        root.unresolved_agent_roots = vec![slterm_settings::UnresolvedAgentRoot::from_root(
            &bad,
            slterm_settings::AgentRootError::InvalidPath,
        )];
        cx.notify();
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("agent-roots-load-error").is_some(),
        "根设置读取失败必须显示专用错误"
    );
    assert!(
        window.debug_bounds("agent-roots-unresolved-0").is_some(),
        "未解析自定义根必须进入设置页错误区"
    );
}

/// 内置根提供写开关：默认关闭，保存成功后才采纳并推进授权代次。
#[gpui::test]
fn builtin_root_write_toggle_saves_and_advances_generation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let builtin = temp.path().join("builtin");
    std::fs::create_dir(&builtin).unwrap();
    let builtin_id = root_id(9);
    let dirs = vec![crate::agent_dirs::AgentGlobalDir {
        cli_id: "claude".into(),
        root_id: builtin_id,
        display_name: "内置".into(),
        path: builtin.clone(),
        exists: true,
    }];
    let (root_entity, mut window, _state) = open_root(cx);
    let saved = Arc::new(Mutex::new(Vec::<std::collections::BTreeMap<_, bool>>::new()));
    let captured = Arc::clone(&saved);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(dirs);
        root.replace_custom_agent_roots_for_test(Vec::new());
        root.set_builtin_agent_root_writes_save_for_test(Arc::new(move |writes| {
            captured.lock().unwrap().push(writes.clone());
            Ok(())
        }));
    });
    open_agent_roots(&root_entity, &mut window);
    assert!(window.debug_bounds("agent-root-builtin-row-0").is_some());
    assert!(window.debug_bounds("agent-root-builtin-write-0").is_some());
    root_entity.read_with(cx, |root, _| {
        assert!(
            root.builtin_agent_root_writes.is_empty(),
            "默认必须关闭写能力"
        );
        let file = slterm_path::CanonicalPath::new(builtin.join("settings.json")).unwrap();
        assert!(
            !root
                .agent_root_registry
                .as_ref()
                .unwrap()
                .capability_union_at(&file)
                .unwrap()
                .allows_write(),
            "默认写能力必须来自设置段而不是硬编码放行"
        );
    });

    let generation = crate::app_shell::authorization::current_generation();
    let toggle = window.debug_bounds("agent-root-builtin-write-0").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    wait_until(&root_entity, &mut window, cx, |root| {
        root.builtin_agent_root_writes
            .get(&builtin_id)
            .copied()
            .unwrap_or(false)
    });
    assert_eq!(
        saved.lock().unwrap().last().unwrap().get(&builtin_id),
        Some(&true),
        "写能力必须经设置通道落盘"
    );
    assert!(
        crate::app_shell::authorization::current_generation() > generation,
        "写能力变化必须推进授权代次"
    );
    root_entity.read_with(cx, |root, _| {
        let file = slterm_path::CanonicalPath::new(builtin.join("settings.json")).unwrap();
        let capabilities = root
            .agent_root_registry
            .as_ref()
            .unwrap()
            .capability_union_at(&file)
            .unwrap();
        assert!(capabilities.allows_write());
        assert!(!capabilities.allows_terminal(), "内置根不得暴露终端能力");
        assert!(
            root.agent_roots_base
                .existing
                .iter()
                .find(|root| root.root_id == builtin_id)
                .unwrap()
                .capabilities
                .allows_write(),
            "根快照投影必须与授权同源"
        );
    });
}

/// 内置根嵌套时对话框必须提示祖先根的能力覆盖嵌套根。
#[gpui::test]
fn nested_builtin_roots_show_ancestor_coverage_hint(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().join(".gemini");
    let inner = outer.join("antigravity-cli");
    std::fs::create_dir_all(&inner).unwrap();
    let dirs = vec![
        crate::agent_dirs::AgentGlobalDir {
            cli_id: "gemini".into(),
            root_id: root_id(1),
            display_name: "Gemini".into(),
            path: outer,
            exists: true,
        },
        crate::agent_dirs::AgentGlobalDir {
            cli_id: "antigravity".into(),
            root_id: root_id(2),
            display_name: "Antigravity".into(),
            path: inner,
            exists: true,
        },
    ];
    let (root_entity, mut window, _state) = open_root(cx);
    root_entity.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(dirs);
        root.replace_custom_agent_roots_for_test(Vec::new());
    });
    open_agent_roots(&root_entity, &mut window);
    assert!(
        window
            .debug_bounds("agent-roots-builtin-nested-hint")
            .is_some(),
        "嵌套内置根必须显示祖先覆盖提示"
    );
}
