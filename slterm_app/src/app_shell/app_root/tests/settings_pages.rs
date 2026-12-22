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

/// 命令补全、本地学习与学习历史已移除：终端页不再渲染对应控件与学习面板。
#[gpui::test]
fn settings_terminal_page_omits_removed_completion_and_learning_controls(cx: &mut TestAppContext) {
    let (_root, mut window) = open_settings_page(cx, "settings-page-terminal");

    for selector in [
        "settings-field-ghost",
        "settings-field-completion_style",
        "settings-field-accept",
        "settings-field-learn_commands",
        "settings-field-learn_directories",
        "settings-learning",
    ] {
        assert!(
            window.debug_bounds(selector).is_none(),
            "已移除的补全/学习控件 {selector} 不得渲染"
        );
    }
    assert!(
        window
            .debug_bounds("settings-field-scrollback_lines")
            .is_some(),
        "终端页其余字段必须正常渲染"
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
