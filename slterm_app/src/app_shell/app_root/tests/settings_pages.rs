//! 设置中心页面行为：导航分组与过滤、快捷键目录、后台任务与恢复默认。

pub(super) use super::settings_support::{focus_workspace, open_settings};
use super::*;

/// 窗口不透明度、材质与壁纸已移除：外观页不再渲染对应控件。
#[gpui::test]
fn settings_appearance_page_omits_removed_window_effects(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    open_settings_overlay(&root, &mut window);

    for selector in [
        "settings-field-opacity",
        "settings-field-blur",
        "settings-field-background_image",
        "settings-field-background_image_opacity",
        "settings-field-background_image_fit",
        "settings-field-background_image_alignment",
        "settings-field-background_image_cover_chrome",
        "settings-wallpaper-picker",
        "settings-wallpaper-clear",
        "settings-wallpaper-preview",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "已移除的窗口视效控件 {selector} 不得渲染"
        );
    }
    assert!(
        window.debug_bounds("settings-field-theme").is_some(),
        "外观页其余字段必须正常渲染"
    );
}

/// 任务周期：合法整数提交并落段，非法值保留草稿与错误标记。
#[gpui::test]
fn settings_task_interval_accepts_valid_and_rejects_out_of_range(cx: &mut TestAppContext) {
    crate::background_tasks::reset_for_test();
    let (root, mut window, _state) = open_root(cx);
    open_settings_overlay(&root, &mut window);
    let page = window
        .debug_bounds("settings-page-background-tasks")
        .unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    let settings = root.read_with(cx, |root, _| {
        root.settings_overlay.as_ref().unwrap().view.clone()
    });
    entity_update(&mut window, &settings, |view, window, cx| {
        view.set_task_interval_for_test(crate::background_tasks::PLAN_BALANCE, "120", window, cx);
    });
    assert_eq!(
        crate::background_tasks::interval_sec(crate::background_tasks::PLAN_BALANCE),
        120
    );

    entity_update(&mut window, &settings, |view, window, cx| {
        view.set_task_interval_for_test(crate::background_tasks::PLAN_BALANCE, "5", window, cx);
    });
    assert_eq!(
        crate::background_tasks::interval_sec(crate::background_tasks::PLAN_BALANCE),
        120,
        "越界周期不得生效"
    );
    settings.read_with(cx, |view, cx| {
        assert!(
            view.task_interval_errors
                .contains(crate::background_tasks::PLAN_BALANCE)
        );
        assert_eq!(
            view.task_inputs
                .get(crate::background_tasks::PLAN_BALANCE)
                .unwrap()
                .read(cx)
                .value()
                .to_string(),
            "5",
            "非法草稿必须保留"
        );
    });
}

/// 标量字段控件：开关、选项与步进器经唯一提交入口写入运行值。
#[gpui::test]
fn settings_field_controls_write_runtime_values(cx: &mut TestAppContext) {
    fn number(raw: &slterm_settings::RawSettings, key: &str) -> Option<f64> {
        slterm_settings::SettingsRegistry::new()
            .recover(raw, key)
            .and_then(|recovery| recovery.value)
            .and_then(|value| value.as_f64())
    }

    let (root, mut window, _state) = open_root(cx);
    open_settings_overlay(&root, &mut window);
    let before_size = root.read_with(cx, |root, _| number(root.settings.values(), "font_size"));
    let up = window.debug_bounds("settings-field-font_size-up").unwrap();
    window.simulate_click(up.center(), Modifiers::default());
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        let after = number(root.settings.values(), "font_size");
        assert!(
            after.is_some_and(|after| before_size.is_none_or(|before| after > before)),
            "步进器必须将合法新值提交到运行值"
        );
    });

    click_settings_page(&mut window, "settings-page-terminal");
    let before_toggle = root
        .read_with(cx, |root, _| {
            root.settings.values().bool_on("copy_on_select")
        })
        .unwrap_or(false);
    let toggle = window
        .debug_bounds("settings-field-copy_on_select-toggle")
        .unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    draw_frame(&mut window);
    let choice = window
        .debug_bounds("settings-choice-scrollback_lines-5000")
        .unwrap();
    window.simulate_click(choice.center(), Modifiers::default());
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().bool_on("copy_on_select"),
            Some(!before_toggle),
            "开关必须翻转当前运行值"
        );
        assert_eq!(
            root.settings.values().usize("scrollback_lines"),
            Some(5000),
            "选项 pill 必须提交对应存储值"
        );
    });
}

/// Hooks 页 GUI 表单：切到 GUI 后渲染事件树，移除事件写回同一草稿。
#[gpui::test]
fn hooks_page_form_renders_events_and_removes_into_draft(cx: &mut TestAppContext) {
    let config_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        config_dir.path().join("settings.json"),
        br#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo test"}]}]}}"#,
    )
    .unwrap();
    let (root, mut window, _state) = open_root(cx);
    let dir = config_dir.path().to_path_buf();
    root.update(cx, |root, _| root.hooks_claude_dir_for_test = Some(dir));
    open_settings_overlay(&root, &mut window);
    click_settings_page(&mut window, "settings-page-hooks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        draw_frame(&mut window);
        if window.debug_bounds("settings-hooks-mode-form").is_some()
            && root.read_with(cx, |root, _| !root.hook_drafts.keys().is_empty())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "等待 Hooks 草稿载入超时"
        );
        park_both(&mut window, cx);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let form = window.debug_bounds("settings-hooks-mode-form").unwrap();
    window.simulate_click(form.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-hooks-event-PreToolUse")
            .is_some(),
        "GUI 模式必须渲染已有事件节点"
    );
    assert!(
        window
            .debug_bounds("settings-hooks-matcher-PreToolUse-0")
            .is_some(),
        "matcher 输入必须按事件与组渲染"
    );
    let remove = window
        .debug_bounds("settings-hooks-remove-event-PreToolUse")
        .unwrap();
    window.simulate_click(remove.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-hooks-event-PreToolUse")
            .is_none(),
        "移除事件后事件节点必须消失"
    );
    root.read_with(cx, |root, _| {
        let draft = root
            .hook_drafts
            .keys()
            .first()
            .and_then(|key| root.hook_drafts.get(*key))
            .expect("草稿必须保留");
        assert!(
            !draft.text().contains("PreToolUse"),
            "移除事件必须写回同一 JSON 草稿"
        );
    });
}

/// 清理：预览所有者候选，执行后删除旧日志与更新残留。
#[gpui::test]
fn cleanup_previews_and_removes_owned_candidates(cx: &mut TestAppContext) {
    let local = crate::platform::dirs::local_dir().to_owned();
    std::fs::create_dir_all(local.join("updates")).unwrap();
    let stale_log = local.join(format!(
        "slterm-{}.log",
        std::process::id().saturating_add(1_000_000)
    ));
    std::fs::write(&stale_log, b"old log").unwrap();
    let stale_part = local.join("updates").join("slterm-cleanup-test.part");
    std::fs::write(&stale_part, b"partial").unwrap();

    let (_root, mut window) = open_settings_page(cx, "settings-page-application");
    let open = window.debug_bounds("settings-open-cleanup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    for _ in 0..80 {
        park_both(&mut window, cx);
        if window.debug_bounds("cleanup-candidates").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("cleanup-candidates").is_some(),
        "候选预览必须显示"
    );
    let execute = window.debug_bounds("cleanup-execute").unwrap();
    window.simulate_click(execute.center(), Modifiers::default());
    for _ in 0..80 {
        park_both(&mut window, cx);
        if window.debug_bounds("cleanup-result").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("cleanup-result").is_some(),
        "执行后必须显示逐项结果汇总"
    );
    assert!(!stale_log.exists(), "旧日志必须被清理");
    assert!(!stale_part.exists(), "更新下载残留必须被清理");
}
