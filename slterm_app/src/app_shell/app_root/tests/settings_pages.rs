//! 设置中心页面行为：导航分组与过滤、快捷键目录、后台任务与恢复默认。

use slterm_settings::json::Value;

use super::open_root_with_windows;
use super::*;

pub(super) fn open_settings(window: &mut VisualTestContext) {
    window.simulate_keystrokes("ctrl-,");
    draw_frame(window);
}

/// 外观页壁纸字段提供选择、清除与预览；清除把运行值写回「无壁纸」。
#[gpui::test]
fn settings_wallpaper_actions_pick_clear_and_preview(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("settings-wallpaper-picker").is_some(),
        "壁纸字段必须提供文件选择入口"
    );
    assert!(
        window.debug_bounds("settings-wallpaper-clear").is_some(),
        "壁纸字段必须提供清除入口"
    );
    assert!(
        window.debug_bounds("settings-wallpaper-preview").is_some(),
        "壁纸字段必须渲染预览面"
    );
    assert!(
        window
            .debug_bounds("settings-wallpaper-preview-empty")
            .is_some(),
        "未设置壁纸时预览显示空态"
    );

    root.update(cx, |root, cx| {
        root.apply_settings_field(
            "background_image",
            Value::String("C:/wallpapers/night.png".into()),
            cx,
        );
    });
    draw_frame(&mut window);
    let clear = window.debug_bounds("settings-wallpaper-clear").unwrap();
    window.simulate_click(clear.center(), Modifiers::default());
    draw_frame(&mut window);

    let cleared = root.read_with(cx, |_root, cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .background_image
            .clone()
    });
    assert!(cleared.is_none(), "清除必须把运行值归一为无壁纸");
    assert!(
        window
            .debug_bounds("settings-wallpaper-preview-empty")
            .is_some(),
        "清除后预览回到空态"
    );
}

/// 壁纸选择经平台端口返回路径：后台选择、回前台写入运行值并触发预览。
#[gpui::test]
fn settings_wallpaper_pick_uses_the_platform_port(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("night.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([1, 2, 3, 255]))
        .save(&target)
        .unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_open_file_target(Some(target.clone()));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let picker = window
        .debug_bounds("settings-wallpaper-picker")
        .expect("选择入口必须渲染");
    window.simulate_click(picker.center(), Modifiers::default());
    for _ in 0..8 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);
    for _ in 0..4 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);

    let applied = root.read_with(cx, |_root, cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .background_image
            .clone()
    });
    assert_eq!(
        applied.as_deref(),
        Some(target.as_path()),
        "选择结果必须写入运行值"
    );
    assert!(
        window
            .debug_bounds("settings-wallpaper-preview-empty")
            .is_none(),
        "预览必须已加载有效图片"
    );
}

/// 关于页展示版本、GPL 标识与许可全文，第三方声明默认折叠。
#[gpui::test]
fn settings_about_page_shows_version_and_licenses(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let page = window.debug_bounds("settings-page-about").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("settings-about").is_some(),
        "关于页必须渲染"
    );
    assert!(
        window.debug_bounds("settings-about-version").is_some(),
        "版本行必须渲染"
    );
    assert!(
        window.debug_bounds("settings-about-license").is_some(),
        "许可全文必须直接展开"
    );
    assert!(
        window
            .debug_bounds("settings-about-third-party-text")
            .is_none(),
        "第三方声明默认折叠"
    );
    let toggle = window
        .debug_bounds("settings-about-third-party-toggle")
        .unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-about-third-party-text")
            .is_some(),
        "展开后必须显示第三方声明"
    );
}

pub(super) fn focus_workspace(root: &Entity<AppRoot>, window: &mut VisualTestContext) {
    window.update(|window, cx| {
        let focus = root.read(cx).workspace_focus.clone();
        focus.focus(window, cx);
    });
}

/// 导航按全局／Agent 分组，过滤只影响导航且 Esc 先清空查询。
#[gpui::test]
fn settings_navigation_groups_and_filters_pages(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("settings-nav-group-global").is_some(),
        "全局组标题必须渲染"
    );
    assert!(
        window.debug_bounds("settings-nav-group-agent").is_some(),
        "Agent 组标题必须渲染"
    );
    assert!(window.debug_bounds("settings-page-shortcuts").is_some());

    let settings = root.read_with(cx, |root, _| {
        root.settings_overlay.as_ref().unwrap().view.clone()
    });
    settings.update(cx, |view, cx| {
        view.set_nav_query_for_test("hooks", cx);
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-page-hooks").is_some());
    assert!(
        window.debug_bounds("settings-page-appearance").is_none(),
        "不匹配的全局页必须被过滤"
    );
    assert!(
        window.debug_bounds("settings-nav-group-global").is_none(),
        "无匹配页的组标题必须隐藏"
    );
    assert!(window.debug_bounds("settings-nav-group-agent").is_some());

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_some()),
        "Esc 清空搜索时不得关闭浮层"
    );
    assert!(
        settings
            .read_with(cx, |view, _| view.nav_query_for_test())
            .is_empty()
    );
    assert!(window.debug_bounds("settings-page-appearance").is_some());
}

/// 后台任务页：任务行来自注册表，启停立即生效并写入外部段。
#[gpui::test]
fn settings_background_tasks_toggle_applies_and_persists(cx: &mut TestAppContext) {
    crate::background_tasks::reset_for_test();
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let page = window
        .debug_bounds("settings-page-background-tasks")
        .unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-background-tasks").is_some());
    assert!(
        window
            .debug_bounds("settings-task-toggle-planBalance")
            .is_some(),
        "注册表任务必须逐行渲染"
    );
    assert!(
        window
            .debug_bounds("settings-task-autoUpdateCheck")
            .is_none()
            && window
                .debug_bounds("settings-task-autoUpdateDownload")
                .is_none(),
        "更新门控只在应用页，任务页不得重复出现更新行"
    );
    assert!(
        window
            .debug_bounds("settings-task-interval-autoUpdateCheck")
            .is_none(),
        "更新检查固定延迟不得提供可编辑周期"
    );

    let before = crate::background_tasks::enabled(crate::background_tasks::PLAN_BALANCE);
    let toggle = window
        .debug_bounds("settings-task-toggle-planBalance")
        .unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    draw_frame(&mut window);

    assert_eq!(
        crate::background_tasks::enabled(crate::background_tasks::PLAN_BALANCE),
        !before,
        "启停必须立即热应用"
    );
    root.read_with(cx, |root, _| {
        let segment = root
            .settings
            .values()
            .external_value(slterm_settings::keys::BACKGROUND_TASKS_SEGMENT)
            .expect("外部段必须写入");
        let plan = segment
            .get(crate::background_tasks::PLAN_BALANCE)
            .expect("目标任务必须存在");
        assert_eq!(
            plan.get("enabled").and_then(|value| value.as_bool()),
            Some(!before)
        );
    });
}

/// 页级恢复默认：本页字段回到缺省，其他页不受影响。
#[gpui::test]
fn settings_page_reset_restores_field_defaults(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    root.update(cx, |root, cx| {
        root.apply_settings_field("theme", Value::String("Nord".to_owned()), cx);
        root.apply_settings_field("font_size", Value::Number(18.0), cx);
    });
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("theme"),
            Some(&Value::String("Nord".to_owned()))
        );
    });

    let reset = window.debug_bounds("settings-reset-page").unwrap();
    window.simulate_click(reset.center(), Modifiers::default());
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("theme"),
            Some(&Value::Null),
            "恢复本页默认必须把字段写回缺省"
        );
        assert_eq!(
            root.settings.values().persisted_value("font_size"),
            Some(&Value::Null)
        );
    });
}

/// 快捷键页只读渲染统一命令目录，按上下文分组。
#[gpui::test]
fn settings_shortcuts_page_lists_catalog_bindings(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let page = window.debug_bounds("settings-page-shortcuts").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(window.debug_bounds("settings-shortcuts").is_some());
    for group in ["global", "terminal", "layout", "sidebar"] {
        assert!(
            window
                .debug_bounds(Box::leak(
                    format!("settings-shortcut-group-{group}").into_boxed_str()
                ))
                .is_some(),
            "快捷键分组 {group} 必须渲染"
        );
        assert!(
            window
                .debug_bounds(Box::leak(
                    format!("settings-shortcut-{group}-0").into_boxed_str()
                ))
                .is_some(),
            "快捷键分组 {group} 必须至少有一条绑定"
        );
    }
}

/// 恢复所有设置默认：字段页与后台任务段一起回到缺省。
#[gpui::test]
fn settings_restore_all_resets_fields_and_tasks(cx: &mut TestAppContext) {
    crate::background_tasks::reset_for_test();
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    root.update(cx, |root, cx| {
        root.apply_settings_field("theme", Value::String("Nord".to_owned()), cx);
        root.apply_background_task_field(
            crate::background_tasks::PLAN_BALANCE,
            Some(false),
            Some(120),
            cx,
        );
    });
    draw_frame(&mut window);
    assert!(!crate::background_tasks::enabled(
        crate::background_tasks::PLAN_BALANCE
    ));

    let restore = window.debug_bounds("settings-restore-all").unwrap();
    window.simulate_click(restore.center(), Modifiers::default());
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("theme"),
            Some(&Value::Null)
        );
        assert_eq!(
            root.settings
                .values()
                .external_value(slterm_settings::keys::BACKGROUND_TASKS_SEGMENT),
            Some(&Value::Null),
            "后台任务段必须回到缺省"
        );
    });
    assert!(
        crate::background_tasks::enabled(crate::background_tasks::PLAN_BALANCE),
        "恢复默认后任务必须回到默认启用"
    );
    assert_eq!(
        crate::background_tasks::interval_sec(crate::background_tasks::PLAN_BALANCE),
        60
    );
}

/// 导出设置：后台选择目标并写出可解析的版本化信封。
#[gpui::test]
fn settings_export_writes_versioned_envelope(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("settings-export.json");
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    root.update(cx, |root, cx| {
        root.apply_settings_field("theme", Value::String("Nord".to_owned()), cx);
    });
    draw_frame(&mut window);

    let export = window.debug_bounds("settings-export").unwrap();
    window.simulate_click(export.center(), Modifiers::default());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }

    let bytes = std::fs::read(&target).expect("导出目标必须写盘");
    let parsed = crate::settings_transfer::parse_export(&bytes).expect("导出信封必须可解析");
    assert_eq!(
        parsed.version,
        crate::settings_transfer::SETTINGS_EXPORT_VERSION
    );
    assert_eq!(
        parsed.settings.get("theme"),
        Some(&Value::String("Nord".to_owned())),
        "导出必须包含当前生效的非敏感字段"
    );
}

/// 导入文件没有任何可应用字段时必须明确提示，不静默返回。
#[gpui::test]
fn settings_import_without_changes_notifies(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    crate::notify::reset_in_app_notices_for_test();
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("empty-import.json");
    let export = crate::settings_transfer::SettingsExport {
        version: crate::settings_transfer::SETTINGS_EXPORT_VERSION,
        settings: std::collections::BTreeMap::new(),
    };
    std::fs::write(&source, crate::settings_transfer::export_json(&export)).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_open_file_target(Some(source));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let import = window.debug_bounds("settings-import").unwrap();
    window.simulate_click(import.center(), Modifiers::default());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);

    let expected = root.read_with(cx, |_root, cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(crate::i18n::Message::NotifySettingsNoChanges)
            .to_owned()
    });
    let notices = crate::notify::drain_in_app_notices();
    assert!(
        notices.iter().any(|notice| notice.text == expected),
        "空导入必须给出明确提示: {notices:?}"
    );
    assert!(
        window.debug_bounds("settings-import-preview").is_none(),
        "空导入不得打开预览"
    );
}

/// 恢复点列表加载失败必须显示错误与重试入口，不能伪装成「无」。
#[gpui::test]
fn backup_recovery_points_failure_shows_error_and_retry(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window
        .debug_bounds("settings-page-application")
        .expect("应用页导航必须渲染");
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window
        .debug_bounds("settings-open-backup")
        .expect("备份入口必须渲染");
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("backup-recovery-failed").is_some(),
        "加载失败必须显示错误"
    );
    assert!(
        window.debug_bounds("backup-recovery-retry").is_some(),
        "加载失败必须提供重试入口"
    );
    assert!(
        window.debug_bounds("backup-no-recovery-points").is_none(),
        "失败不得显示为「无恢复点」"
    );
}

/// 导入设置：预检后先预览，确认写盘成功才应用运行值。
#[gpui::test]
fn settings_import_previews_and_applies_after_write(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("settings-import.json");
    let export = crate::settings_transfer::SettingsExport {
        version: crate::settings_transfer::SETTINGS_EXPORT_VERSION,
        settings: std::collections::BTreeMap::from([(
            "theme".to_owned(),
            Value::String("Nord".to_owned()),
        )]),
    };
    std::fs::write(&source, crate::settings_transfer::export_json(&export)).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_open_file_target(Some(source));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let import = window.debug_bounds("settings-import").unwrap();
    window.simulate_click(import.center(), Modifiers::default());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("settings-import-preview").is_some(),
        "确认前必须显示导入预览"
    );
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("theme"),
            None,
            "确认前不得改变运行值"
        );
    });

    let confirm = window.debug_bounds("settings-import-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    for _ in 0..6 {
        window.run_until_parked();
        cx.run_until_parked();
    }
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("theme"),
            Some(&Value::String("Nord".to_owned())),
            "写盘成功后必须应用导入值"
        );
    });
    assert!(
        window.debug_bounds("settings-import-preview").is_none(),
        "确认后预览必须收合"
    );
}

/// 任务周期：合法整数提交并落段，非法值保留草稿与错误标记。
#[gpui::test]
fn settings_task_interval_accepts_valid_and_rejects_out_of_range(cx: &mut TestAppContext) {
    crate::background_tasks::reset_for_test();
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window
        .debug_bounds("settings-page-background-tasks")
        .unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    let settings = root.read_with(cx, |root, _| {
        root.settings_overlay.as_ref().unwrap().view.clone()
    });
    window.update(|window, cx| {
        settings.update(cx, |view, cx| {
            view.set_task_interval_for_test(
                crate::background_tasks::PLAN_BALANCE,
                "120",
                window,
                cx,
            );
        });
    });
    assert_eq!(
        crate::background_tasks::interval_sec(crate::background_tasks::PLAN_BALANCE),
        120
    );

    window.update(|window, cx| {
        settings.update(cx, |view, cx| {
            view.set_task_interval_for_test(crate::background_tasks::PLAN_BALANCE, "5", window, cx);
        });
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

/// 设置「应用」页提供加密备份入口，类别与口令面可见。
#[gpui::test]
fn settings_application_page_offers_backup_dialog(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-open-backup").is_none());

    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-backup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("backup-dialog").is_some());
    assert!(window.debug_bounds("backup-category-settings").is_some());
    assert!(window.debug_bounds("backup-category-workspace").is_some());
    assert!(window.debug_bounds("backup-export").is_some());

    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(window.debug_bounds("backup-dialog").is_none());
}

/// 加密备份导出：短口令拒绝，合法口令写出可解封归档。
#[gpui::test]
fn backup_export_rejects_short_passphrase_and_writes_archive(cx: &mut TestAppContext) {
    use crate::persistence::workspace_writer::WorkspaceWriter;
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("workspace.sltmbk");
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(target.clone()));
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let (root, mut window) = open_root_with_windows(cx, persistence, windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-backup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_backup_passphrase_for_test("short", window, cx);
        });
    });
    let export = window.debug_bounds("backup-export").unwrap();
    window.simulate_click(export.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(!target.exists(), "短口令不得写盘");
    assert!(window.debug_bounds("backup-dialog").is_some());

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_backup_passphrase_for_test("correct horse", window, cx);
        });
    });
    let export = window.debug_bounds("backup-export").unwrap();
    window.simulate_click(export.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if target.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let bytes = std::fs::read(&target).expect("备份目标必须写盘");
    let archive = crate::encrypted_backup::open(&bytes, "correct horse").expect("归档可解封");
    assert!(
        archive
            .manifest
            .categories
            .contains(&crate::encrypted_backup::BackupCategory::Settings)
    );
    assert!(
        archive
            .manifest
            .categories
            .contains(&crate::encrypted_backup::BackupCategory::Workspace)
    );
    let workspace_entry = archive
        .entries
        .iter()
        .find(|entry| entry.name == crate::encrypted_backup::workspace::WORKSPACE_ENTRY_NAME)
        .expect("工作区条目必须存在");
    let workspace =
        crate::encrypted_backup::workspace::decode_workspace(&workspace_entry.bytes).unwrap();
    assert_eq!(
        workspace.source_machine,
        crate::platform::machine::machine_key()
    );
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("backup-dialog").is_none(),
        "成功后关闭对话框"
    );
}

/// 加密备份恢复：选择文件、口令预览、登记维护请求并提示重启生效。
#[gpui::test]
fn backup_restore_previews_and_stages_maintenance_request(cx: &mut TestAppContext) {
    use crate::encrypted_backup::{BackupArchive, BackupCategory, BackupEntry, BackupManifest};
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::workspace::WorkspaceDatabase;
    use crate::persistence::workspace_writer::WorkspaceWriter;
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    {
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run(
                "epoch-backup-ui",
                RunMarker {
                    run_id: "run-backup-ui".to_owned(),
                    process_id: 3,
                    process_created_at_ms: 5,
                },
            )
            .unwrap();
    }
    let archive = BackupArchive {
        manifest: BackupManifest {
            version: 1,
            categories: vec![BackupCategory::Settings],
        },
        entries: vec![BackupEntry {
            category: BackupCategory::Settings,
            name: "settings.json".to_owned(),
            bytes: br#"{"appearance":{"theme":"Nord"}}"#.to_vec(),
        }],
    };
    let packet = crate::encrypted_backup::seal(&archive, "correct horse").unwrap();
    let target = temp.path().join("restore.sltmbk");
    std::fs::write(&target, &packet).unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_open_file_target(Some(target));
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let (root, mut window) = open_root_with_windows(cx, persistence, windows);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-backup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);

    let restore = window.debug_bounds("backup-restore").unwrap();
    window.simulate_click(restore.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-confirm").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_backup_passphrase_for_test("correct horse", window, cx);
        });
    });
    let confirm = window.debug_bounds("backup-restore-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-preview").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("backup-restore-preview").is_some(),
        "口令正确后必须显示恢复预览"
    );
    assert!(
        window.debug_bounds("backup-restore-summary").is_some(),
        "预览必须展示类别、文件数与大小"
    );

    let confirm = window.debug_bounds("backup-restore-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-staged").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("backup-restore-staged").is_some(),
        "登记成功必须提示下次启动生效"
    );
    assert!(
        window
            .debug_bounds("backup-restore-staged-explain")
            .is_some(),
        "必须说明关闭不会撤销暂存"
    );
    assert!(
        window.debug_bounds("backup-cancel").is_none(),
        "暂存后不得继续显示取消语义"
    );
    assert!(
        window.debug_bounds("backup-close").is_some(),
        "暂存后关闭按钮必须是「关闭」"
    );
    assert!(
        window.debug_bounds("backup-discard-staged").is_some(),
        "暂存后必须提供撤销入口"
    );
    assert!(
        window.debug_bounds("backup-restart-now").is_some(),
        "暂存后必须提供立即重启"
    );
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let request = observer
        .unfinished_maintenance_requests()
        .unwrap()
        .into_iter()
        .find(|request| request.kind == "backup.restore")
        .expect("必须登记维护请求");
    assert_eq!(
        request.status,
        crate::persistence::maintenance_request::MaintenanceRequestStatus::Prepared
    );
    let staged_file = paths.local_root().join(&request.staged_path);
    assert!(staged_file.exists(), "暂存材料必须已写盘");
    drop(observer);

    // 撤销暂存：维护请求与材料消失，对话框回到可再操作状态。
    let discard = window.debug_bounds("backup-discard-staged").unwrap();
    window.simulate_click(discard.center(), Modifiers::default());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-staged").is_none() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "等待撤销暂存超时");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    assert!(
        observer
            .unfinished_maintenance_requests()
            .unwrap()
            .is_empty(),
        "撤销后不得保留维护请求"
    );
    drop(observer);
    assert!(!staged_file.exists(), "撤销后必须删除暂存材料");
    drop(writer);
}

/// 已完成恢复的恢复点在对话框中可见并可登记撤回请求。
#[gpui::test]
fn backup_undo_lists_applied_point_and_stages_request(cx: &mut TestAppContext) {
    use crate::encrypted_backup::maintenance::{
        BACKUP_RESTORE_KIND, BackupRestoreRecoverer, stage_restore,
    };
    use crate::encrypted_backup::{
        BackupArchive, BackupCategory, BackupEntry, BackupManifest, BackupSelection,
    };
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::startup::{
        JournalRecovererRegistry, MaintenanceOutcome, MaintenanceRequestRecoverer,
        MaintenanceRequestRecovererRegistry, MaintenanceRunner,
    };
    use crate::persistence::workspace::WorkspaceDatabase;
    use crate::persistence::workspace_writer::WorkspaceWriter;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    {
        std::fs::create_dir_all(paths.config_root()).unwrap();
        std::fs::write(
            paths.settings_path(),
            br#"{"appearance":{"theme":"Linear"}}"#,
        )
        .unwrap();
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run(
                "epoch-undo-ui",
                RunMarker {
                    run_id: "run-undo-ui".to_owned(),
                    process_id: 7,
                    process_created_at_ms: 13,
                },
            )
            .unwrap();
        let archive = BackupArchive {
            manifest: BackupManifest {
                version: 1,
                categories: vec![BackupCategory::Settings],
            },
            entries: vec![BackupEntry {
                category: BackupCategory::Settings,
                name: "settings.json".to_owned(),
                bytes: br#"{"appearance":{"theme":"Nord"}}"#.to_vec(),
            }],
        };
        stage_restore(
            &mut store,
            &paths,
            &archive,
            BackupSelection::from_categories([BackupCategory::Settings]),
        )
        .unwrap();
        let recoverer = BackupRestoreRecoverer::new(
            paths.clone(),
            Arc::new(slterm_workspace::ViewStateRegistry::new(&[]).unwrap()),
        );
        let journals = JournalRecovererRegistry::default();
        let requests = MaintenanceRequestRecovererRegistry::from([(
            BACKUP_RESTORE_KIND,
            &recoverer as &dyn MaintenanceRequestRecoverer,
        )]);
        let epoch = store.metadata().unwrap().unwrap().store_epoch;
        assert_eq!(
            MaintenanceRunner::new(&mut store, &epoch, &journals, &requests)
                .run()
                .unwrap(),
            MaintenanceOutcome::Ready
        );
    }
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-backup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-recovery-point-0").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    let undo = window
        .debug_bounds("backup-undo-0")
        .expect("已应用恢复点必须可撤回");
    window.simulate_click(undo.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-undo-staged").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("backup-undo-staged").is_some(),
        "撤回登记成功必须提示下次启动生效"
    );
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    assert!(
        observer
            .unfinished_maintenance_requests()
            .unwrap()
            .iter()
            .any(|request| request.kind == "backup.undo"
                && request.status
                    == crate::persistence::maintenance_request::MaintenanceRequestStatus::Prepared),
        "必须登记撤回维护请求"
    );
    drop(observer);
    drop(writer);
}

/// 跨机工作区备份：恢复后根缺失进入重定位，未授权前不产生运行态。
#[test]
fn backup_cross_machine_workspace_requires_relocation_before_runtime() {
    use crate::encrypted_backup::workspace::{
        WORKSPACE_DTO_VERSION, WorkspaceBackup, WorkspaceGeometryBackup, WorkspaceProjectBackup,
        restore_workspace,
    };
    use crate::persistence::workspace::WorkspaceDatabase;
    use slterm_workspace::{ProjectId, ProjectLayout, ViewStateRegistry};
    use std::str::FromStr as _;

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let project_id = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let missing = temp.path().join("missing-root");
    let payload = WorkspaceBackup {
        version: WORKSPACE_DTO_VERSION,
        source_machine: "other-machine".to_owned(),
        active_project: Some(project_id.to_string()),
        projects: vec![WorkspaceProjectBackup {
            id: project_id.to_string(),
            name: "from-other-machine".to_owned(),
            root: missing.to_str().unwrap().to_owned(),
            layout: ProjectLayout::empty(project_id)
                .to_canonical_json()
                .unwrap(),
            next_terminal_number: 0,
        }],
        terminals: Vec::new(),
        documents: Vec::new(),
        view_states: Vec::new(),
        sidebar: None,
        window_geometry: Some(WorkspaceGeometryBackup {
            machine_key: "other-machine".to_owned(),
            geometry: crate::windowing::geometry::WindowGeometry {
                x: 1.0,
                y: 2.0,
                width: 800.0,
                height: 600.0,
                maximized: false,
                display: None,
            },
        }),
    };
    let registry = ViewStateRegistry::new(&[]).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    restore_workspace(&mut store, &payload, "this-machine", &registry).unwrap();
    assert!(
        store.window_geometry("this-machine").unwrap().is_none(),
        "跨机几何不得应用"
    );
    let mut snapshot = store.load_project_snapshot().unwrap();
    super::super::root_status::probe_with_system_resolver(&mut snapshot).unwrap();
    assert_eq!(
        snapshot.registry().projects()[0].root_status(),
        slterm_workspace::ProjectRootStatus::RelocationRequired,
        "恢复的跨机根缺失必须先进入重定位"
    );
}

/// 设置「应用」页提供诊断导出入口，完整路径默认关闭。
#[gpui::test]
fn settings_application_page_offers_diagnostics_dialog(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-open-diagnostics").is_none());
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-diagnostics").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(window.debug_bounds("diagnostics-dialog").is_some());
    assert!(window.debug_bounds("diagnostics-full-paths").is_some());
    assert!(window.debug_bounds("diagnostics-export").is_some());
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);
    assert!(window.debug_bounds("diagnostics-dialog").is_none());
}

/// 诊断导出：默认不含完整路径；显式勾选后才进入 full-paths 类别。
#[gpui::test]
fn diagnostics_export_respects_full_path_selection(cx: &mut TestAppContext) {
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("diagnostics-plain.json");
    let full = temp.path().join("diagnostics-full.json");
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_save_target(Some(plain.clone()));
    let (root, mut window) =
        open_root_with_windows(cx, AppRootPersistence::empty(None), windows.clone());
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-diagnostics").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    let export = window.debug_bounds("diagnostics-export").unwrap();
    window.simulate_click(export.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if plain.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&plain).expect("诊断文件必须写盘")).unwrap();
    let sections = report["sections"].as_array().unwrap();
    assert!(sections.iter().any(|value| value == "environment"));
    assert!(sections.iter().any(|value| value == "health"));
    let has_logs = report["logs"]
        .as_array()
        .is_some_and(|logs| !logs.is_empty());
    assert_eq!(
        sections.iter().any(|value| value == "app-log"),
        has_logs,
        "日志类别只在真实收集到日志时声明"
    );
    assert!(
        !sections.iter().any(|value| value == "full-paths"),
        "默认导出不得包含完整路径类别"
    );
    assert!(report.get("full_paths").is_none());

    // 重新打开并显式勾选完整路径，目标换成第二个文件。
    windows.set_save_target(Some(full.clone()));
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-diagnostics").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    let toggle = window.debug_bounds("diagnostics-full-paths").unwrap();
    window.simulate_click(toggle.center(), Modifiers::default());
    draw_frame(&mut window);
    let export = window.debug_bounds("diagnostics-export").unwrap();
    window.simulate_click(export.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if full.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&full).expect("完整路径诊断必须写盘")).unwrap();
    let sections = report["sections"].as_array().unwrap();
    assert!(
        sections.iter().any(|value| value == "full-paths"),
        "显式勾选后必须声明完整路径类别"
    );
    assert!(
        !report["full_paths"].as_array().unwrap().is_empty(),
        "完整路径类别不得为空"
    );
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

    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-cleanup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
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
        window.run_until_parked();
        cx.run_until_parked();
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

/// 应用页展示 Runtime 可用性与非敏感端点。
#[gpui::test]
fn settings_application_page_shows_runtime_status_and_endpoint(cx: &mut TestAppContext) {
    use slterm_runtime_protocol::DiscoveryRecord;

    let paths = crate::platform::dirs::app_paths();
    let endpoint_path = paths.local_root().join("local-control-endpoint.json");
    let record = DiscoveryRecord {
        protocol_version: 2,
        endpoint: "127.0.0.1:4242".parse().unwrap(),
        run_id: "run-runtime-panel".to_owned(),
        process_id: 1,
        process_created_at_ms: 2,
    };
    std::fs::write(&endpoint_path, serde_json::to_vec(&record).unwrap()).unwrap();

    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| root.runtime_status.loaded) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    assert!(window.debug_bounds("settings-runtime").is_some());
    assert!(window.debug_bounds("settings-runtime-endpoint").is_some());
    root.read_with(cx, |root, _| {
        assert!(root.runtime_status.loaded);
        assert!(!root.runtime_status.available, "测试根没有控制面 client");
        assert_eq!(
            root.runtime_status.endpoint.as_deref(),
            Some("127.0.0.1:4242")
        );
    });
    let _ = std::fs::remove_file(&endpoint_path);
}

/// 默认 Shell 设置热应用：后续新建终端采用设置程序。
#[gpui::test]
fn settings_shell_hot_applies_to_future_terminals(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let powershell = format!(r"{system_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    window.update(|_window, cx| {
        root.update(cx, |root, cx| {
            root.apply_settings_field("shell", Value::String(powershell.clone()), cx);
        });
    });
    for _ in 0..120 {
        window.run_until_parked();
        cx.run_until_parked();
        if root.read_with(cx, |root, _| {
            root.resolved_shell_setting.as_deref() == Some(powershell.as_str())
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.resolved_shell_setting.as_deref(),
            Some(powershell.as_str()),
            "设置值必须成为已应用的默认 Shell"
        );
        assert_eq!(
            root.shell
                .as_path()
                .file_name()
                .and_then(|name| name.to_str()),
            Some("powershell.exe")
        );
    });
    window.update(|_window, cx| {
        root.update(cx, |root, cx| {
            root.apply_settings_field("shell", Value::Null, cx);
        });
    });
}

/// 学习持久化不可用时显示状态，并提供重试与归档重置入口。
#[gpui::test]
fn settings_learning_persistence_failure_offers_retry_and_reset(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-terminal").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);

    assert!(
        window
            .debug_bounds("settings-learning-persistence-status")
            .is_some(),
        "内存学习状态必须可见"
    );
    let retry = window
        .debug_bounds("settings-learning-retry")
        .expect("持久化失败必须有显式重试入口");
    window.simulate_click(retry.center(), Modifiers::default());
    draw_frame(&mut window);
    let state = root.read_with(cx, |root, cx| {
        root.settings_overlay
            .as_ref()
            .unwrap()
            .view
            .read(cx)
            .learning_persistence_state_for_test()
    });
    assert_eq!(format!("{state:?}"), "RetryFailed");
    assert!(
        window
            .debug_bounds("settings-learning-persistence-action")
            .is_some(),
        "重试失败必须显示可见结果"
    );

    let reset = window
        .debug_bounds("settings-learning-reset")
        .expect("持久化失败必须提供重置入口");
    window.simulate_click(reset.center(), Modifiers::default());
    draw_frame(&mut window);
    let state = root.read_with(cx, |root, cx| {
        root.settings_overlay
            .as_ref()
            .unwrap()
            .view
            .read(cx)
            .learning_persistence_state_for_test()
    });
    assert_eq!(format!("{state:?}"), "ResetConfirm", "重置必须二次确认");
    let reset = window.debug_bounds("settings-learning-reset").unwrap();
    window.simulate_click(reset.center(), Modifiers::default());
    draw_frame(&mut window);
    let state = root.read_with(cx, |root, cx| {
        root.settings_overlay
            .as_ref()
            .unwrap()
            .view
            .read(cx)
            .learning_persistence_state_for_test()
    });
    assert_eq!(format!("{state:?}"), "ResetFailed");
}

/// 设置导航分组标题必须有折叠方向指示，并与真实折叠状态一致。
#[gpui::test]
fn settings_group_headers_show_collapse_indicator(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-nav-group-global-expanded")
            .is_some(),
        "默认展开的组标题必须显示展开指示"
    );

    let header = window
        .debug_bounds("settings-nav-group-global")
        .expect("组标题必须渲染");
    window.simulate_click(header.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-nav-group-global-collapsed")
            .is_some(),
        "折叠后组标题必须显示折叠指示"
    );
    assert!(
        window.debug_bounds("settings-page-shortcuts").is_none(),
        "折叠组必须隐藏页行"
    );

    let header = window
        .debug_bounds("settings-nav-group-global")
        .expect("组标题必须保持渲染");
    window.simulate_click(header.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window
            .debug_bounds("settings-nav-group-global-expanded")
            .is_some(),
        "再次点击后必须恢复展开指示"
    );
}

/// 诊断复制必须报告真实降级事实，而不是恒为健康。
#[gpui::test]
fn diagnostics_copy_reports_real_degradations(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, _| {
        root.settings_load_warning = Some(crate::settings_state::SettingsLoadWarning::Corrupted);
    });
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-diagnostics").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    let copy = window.debug_bounds("diagnostics-copy").unwrap();
    window.simulate_click(copy.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let text = cx
        .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("诊断复制必须写入剪贴板");
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["snapshot"]["healthy"], false);
    assert_eq!(
        report["snapshot"]["last_error_code"], "settings_corrupted",
        "最后错误必须来自真实设置降级"
    );
}

/// 脏正文阻断恢复时必须在对话框内列出文件。
#[gpui::test]
fn backup_restore_dirty_document_block_lists_files(cx: &mut TestAppContext) {
    use crate::encrypted_backup::{BackupArchive, BackupCategory, BackupEntry, BackupManifest};
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::workspace::WorkspaceDatabase;
    use crate::persistence::workspace_writer::WorkspaceWriter;
    use crate::platform::windows_integration::FakeWindowsIntegration;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    {
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run(
                "epoch-backup-dirty",
                RunMarker {
                    run_id: "run-backup-dirty".to_owned(),
                    process_id: 3,
                    process_created_at_ms: 5,
                },
            )
            .unwrap();
    }
    let archive = BackupArchive {
        manifest: BackupManifest {
            version: 1,
            categories: vec![BackupCategory::Settings],
        },
        entries: vec![BackupEntry {
            category: BackupCategory::Settings,
            name: "settings.json".to_owned(),
            bytes: br#"{"appearance":{"theme":"Nord"}}"#.to_vec(),
        }],
    };
    let packet = crate::encrypted_backup::seal(&archive, "correct horse").unwrap();
    let target = temp.path().join("restore.sltmbk");
    std::fs::write(&target, &packet).unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_open_file_target(Some(target));
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let (root, mut window) = open_root_with_windows(cx, persistence, windows);

    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let source = project.join("note.md");
    std::fs::write(&source, "old\n").unwrap();
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    super::documents::open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        CanonicalPath::new(&source).unwrap(),
    );
    let markdown = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.markdown().cloned())
            .unwrap()
    });
    window.update(|window, cx| {
        markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "local ",
                    window,
                    cx,
                );
            });
    });

    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window.debug_bounds("settings-page-application").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-backup").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    let restore = window.debug_bounds("backup-restore").unwrap();
    window.simulate_click(restore.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-confirm").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.set_backup_passphrase_for_test("correct horse", window, cx);
        });
    });
    let confirm = window.debug_bounds("backup-restore-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    for _ in 0..80 {
        window.run_until_parked();
        cx.run_until_parked();
        if window.debug_bounds("backup-restore-preview").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    draw_frame(&mut window);
    let confirm = window.debug_bounds("backup-restore-confirm").unwrap();
    window.simulate_click(confirm.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);

    assert!(
        window.debug_bounds("backup-dirty-detail").is_some(),
        "脏正文阻断必须在对话框内列出文件"
    );
    let observer = WorkspaceDatabase::open(&paths).unwrap();
    assert!(
        observer
            .unfinished_maintenance_requests()
            .unwrap()
            .is_empty(),
        "脏正文阻断不得登记维护请求"
    );
    drop(observer);
    drop(writer);
}

/// 导入预览使用页面字段标签；未知内部键保留原文。
#[test]
fn import_preview_labels_use_field_catalog() {
    use crate::i18n::{Message, UiLanguage};

    let language = UiLanguage::ZhCn;
    assert_eq!(
        super::super::settings_import::preview_field_label(language, "theme"),
        language.text(Message::SettingsAppearanceTheme),
        "已知字段必须显示页面标签"
    );
    assert_eq!(
        super::super::settings_import::preview_field_label(language, "blur"),
        language.text(Message::SettingsAppearanceBlur),
        "已知字段必须显示页面标签"
    );
    assert_eq!(
        super::super::settings_import::preview_field_label(language, "external.segment"),
        "external.segment",
        "未知键不得被静默丢弃或改写"
    );
}
