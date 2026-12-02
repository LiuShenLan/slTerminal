//! 应用全局缩放：命令目录、快捷键与内容字号手势的持久化接线。

use gpui_component::ActiveTheme as _;
use slterm_settings::json::Value;

use super::*;

/// 缩放基准必须由单一来源维持：任何一次重绘都不得把 rem 压回主题默认字号。
#[gpui::test]
fn ui_scale_rem_basis_survives_repeated_repaints(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::apply_percent(100.0);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(150.0), cx);
    });

    let expected = gpui::px(24.0);
    draw_frame(&mut window);
    assert_eq!(
        window.update(|window, _| window.rem_size()),
        expected,
        "缩放后首帧 rem 必须为 16 × scale"
    );
    cx.update(|cx| {
        assert_eq!(
            cx.theme().font_size,
            expected,
            "组件库主题字号必须与界面缩放同源"
        );
        assert_eq!(cx.theme().radius, gpui::px(9.0), "主题圆角必须随界面缩放");
        assert_eq!(cx.theme().radius_lg, gpui::px(12.0), "大圆角必须随界面缩放");
    });

    // Root 每次重绘都会重设 rem；第二次独立绘制不得让缩放回落。
    draw_frame(&mut window);
    assert_eq!(
        window.update(|window, _| window.rem_size()),
        expected,
        "多次重绘后 rem 不得回落"
    );

    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 组件库固定尺寸（页签、菜单）必须与界面缩放同比。
#[gpui::test]
fn component_metrics_scale_with_the_ui_scale(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::apply_percent(100.0);
    add_project(&root, &mut window, PROJECT_A, "D:/work/metrics");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    draw_frame(&mut window);

    let tab_bar: &'static str =
        Box::leak(format!("app-root-tab-bar-{}", group_id(GROUP_A)).into_boxed_str());
    let tab_before = window
        .debug_bounds(&tab_bar)
        .expect("页签栏必须绘制")
        .size
        .height;
    let terminal = window
        .debug_bounds(terminal_selector(TERMINAL_A))
        .expect("终端必须绘制");
    window.simulate_mouse_down(
        terminal.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_up(
        terminal.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    draw_frame(&mut window);
    let menu_before = window
        .debug_bounds("terminal-context-menu")
        .expect("终端菜单必须绘制")
        .size
        .height;
    window.simulate_keystrokes("escape");
    draw_frame(&mut window);

    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(150.0), cx);
    });
    draw_frame(&mut window);

    let tab_after = window
        .debug_bounds(&tab_bar)
        .expect("缩放后页签栏必须绘制")
        .size
        .height;
    let terminal = window
        .debug_bounds(terminal_selector(TERMINAL_A))
        .expect("缩放后终端必须绘制");
    window.simulate_mouse_down(
        terminal.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    window.simulate_mouse_up(
        terminal.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    draw_frame(&mut window);
    let menu_after = window
        .debug_bounds("terminal-context-menu")
        .expect("缩放后终端菜单必须绘制")
        .size
        .height;

    let tab_ratio = f32::from(tab_after) / f32::from(tab_before).max(1.0);
    let menu_ratio = f32::from(menu_after) / f32::from(menu_before).max(1.0);
    assert!(
        (tab_ratio - 1.5).abs() < 0.1,
        "页签栏必须与界面缩放同比: before={tab_before:?} after={tab_after:?} ratio={tab_ratio}"
    );
    assert!(
        (menu_ratio - 1.5).abs() < 0.1,
        "菜单项必须与界面缩放同比: before={menu_before:?} after={menu_after:?} ratio={menu_ratio}"
    );

    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 只有界面缩放变化允许调整窗口尺寸；其他设置不得把用户缩小的窗口弹回下限。
#[gpui::test]
fn unrelated_settings_do_not_resize_the_window(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::apply_percent(100.0);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(100.0), cx);
    });
    window.simulate_resize(gpui::size(gpui::px(640.0), gpui::px(480.0)));
    draw_frame(&mut window);
    let before = window.update(|window, _| window.bounds().size);

    root.update(cx, |root, cx| {
        root.apply_settings_field("font_size", Value::Number(16.0), cx);
    });
    draw_frame(&mut window);
    assert_eq!(
        window.update(|window, _| window.bounds().size),
        before,
        "非缩放设置不得改变窗口尺寸"
    );

    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(150.0), cx);
    });
    draw_frame(&mut window);
    let display = window
        .update(|window, cx| window.display(cx).map(|display| display.visible_bounds()))
        .expect("虚拟窗口必须存在显示器");
    let expected = crate::app_shell::ui_scale::min_window_size().min(&display.size);
    assert_eq!(
        window.update(|window, _| window.bounds().size),
        expected,
        "缩放变化必须扩张到当前显示器上的有效下限"
    );

    crate::app_shell::ui_scale::apply_percent(100.0);
}

fn execute_zoom(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    id: CommandId,
) -> Result<CommandOutcome, AppRootError> {
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                id,
                CommandSource::Application,
                CommandTarget::Focused,
                None,
                window,
                cx,
            )
        })
    })
}

/// 三个缩放命令必须有稳定 slug、全局默认键与 typed 标签。
#[test]
fn global_zoom_shortcuts_live_in_the_command_directory() {
    let expected = [
        (CommandId::ZoomUiIn, "ctrl-=", "command.zoom-ui-in"),
        (CommandId::ZoomUiOut, "ctrl--", "command.zoom-ui-out"),
        (CommandId::ZoomUiReset, "ctrl-0", "command.zoom-ui-reset"),
    ];
    for (id, keystroke, slug) in expected {
        let definition = CommandRegistry::all_definitions()
            .find(|definition| definition.id == id)
            .unwrap_or_else(|| panic!("命令目录缺失: {slug}"));
        assert_eq!(definition.keystroke, keystroke);
        assert_eq!(definition.context, None, "缩放必须全局生效");
        assert_eq!(id.slug(), slug);
        assert!(id.label_message().is_some(), "快捷键页必须展示缩放命令");
    }
}

/// 命令按 10% 步进，越界夹取，重置回 100%。
#[gpui::test]
fn global_zoom_commands_step_and_reset_the_persisted_scale(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::apply_percent(100.0);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(100.0), cx);
    });

    for (id, percent, scale) in [
        (CommandId::ZoomUiIn, 110.0, 1.1_f32),
        (CommandId::ZoomUiIn, 120.0, 1.2),
        (CommandId::ZoomUiOut, 110.0, 1.1),
        (CommandId::ZoomUiReset, 100.0, 1.0),
    ] {
        execute_zoom(&root, &mut window, id).unwrap();
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.settings.values().persisted_value("ui_scale"),
                Some(&Value::Number(percent)),
                "命令必须写入百分比设置"
            );
        });
        assert_eq!(
            crate::app_shell::ui_scale::ui_scale(),
            scale,
            "命令必须热应用同一缩放系数"
        );
        cx.update(|cx| {
            let settings = cx.global::<crate::app_shell::config::Settings>();
            assert!(
                (settings.effective_terminal_font_size_px() - 14.0 * scale).abs() < 0.01,
                "终端内容字号 = 基准 × 界面缩放"
            );
            assert!(
                (crate::app_shell::text_view::effective_editor_font_size_px() - 14.0 * scale).abs()
                    < 0.01,
                "编辑器内容字号 = 基准 × 界面缩放"
            );
        });
    }

    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(200.0), cx);
    });
    execute_zoom(&root, &mut window, CommandId::ZoomUiIn).unwrap();
    assert_eq!(crate::app_shell::ui_scale::ui_scale(), 2.0);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(50.0), cx);
    });
    execute_zoom(&root, &mut window, CommandId::ZoomUiOut).unwrap();
    assert_eq!(crate::app_shell::ui_scale::ui_scale(), 0.5);

    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 侧栏与活动栏几何按缩放换算，可用宽度扣除同一缩放来源。
#[gpui::test]
fn sidebar_geometry_scales_with_the_ui_scale(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::set_ui_scale(1.5);
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(root.visible_sidebar_width(1000.0), 375.0);
        assert_eq!(root.visible_sidebar_width(400.0), 31.0);
    });

    // 标题栏与分隔线命中带同样使用缩放值。
    let titlebar = window.debug_bounds("titlebar").unwrap();
    assert_eq!(f32::from(titlebar.size.height), 54.0);
    crate::app_shell::ui_scale::set_ui_scale(1.0);
}

/// 分屏领域校验按缩放后的最小组合尺寸拒绝过密布局。
#[gpui::test]
fn split_validation_uses_the_scaled_minimum_group_size(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    open_generated_project(&root, &mut window, "D:/work/split");
    new_generated_terminal(&root, &mut window);
    crate::app_shell::ui_scale::set_ui_scale(1.5);
    let result = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.split_terminal_from_request(
                slterm_split::SplitDirection::LeftRight,
                0.5,
                slterm_workspace::LogicalSize::new(300.0, 400.0),
                path("C:/Program Files/PowerShell/7/pwsh.exe"),
                window,
                cx,
            )
        })
    });
    assert!(
        matches!(
            result,
            Err(AppRootError::Project(
                slterm_workspace::ProjectCommandError::Layout(
                    slterm_workspace::LayoutError::InsufficientSpace
                )
            ))
        ),
        "缩放后的最小组合尺寸必须参与领域校验: {result:?}"
    );
    crate::app_shell::ui_scale::set_ui_scale(1.0);
}

/// 侧栏宽度调整始终保持 100% 逻辑单位，缩放不得写进持久宽度。
#[gpui::test]
fn sidebar_width_adjustment_stays_in_logical_units(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::set_ui_scale(1.5);
    draw_frame(&mut window);
    let before = root.read_with(cx, |root, _| root.side_views.state().width());
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.adjust_sidebar_width(10.0, window, cx).unwrap();
        });
    });
    root.read_with(cx, |root, _| {
        assert_eq!(root.side_views.state().width(), before + 10);
        assert_eq!(
            root.visible_sidebar_width(1000.0),
            (before + 10) as f32 * 1.5
        );
    });
    crate::app_shell::ui_scale::set_ui_scale(1.0);
}

/// 真实键位派发到同一命令目录：Ctrl+= 放大、Ctrl+- 缩小、Ctrl+0 重置。
#[gpui::test]
fn global_zoom_shortcuts_apply_through_keyboard(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    super::settings_pages::focus_workspace(&root, &mut window);
    crate::app_shell::ui_scale::apply_percent(100.0);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(100.0), cx);
    });

    window.simulate_keystrokes("ctrl-=");
    window.run_until_parked();
    assert_eq!(crate::app_shell::ui_scale::ui_scale(), 1.1);

    window.simulate_keystrokes("ctrl--");
    window.run_until_parked();
    assert_eq!(crate::app_shell::ui_scale::ui_scale(), 1.0);

    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(150.0), cx);
    });
    window.simulate_keystrokes("ctrl-0");
    window.run_until_parked();
    assert_eq!(crate::app_shell::ui_scale::ui_scale(), 1.0);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("ui_scale"),
            Some(&Value::Number(100.0))
        );
    });
    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 终端 Ctrl+滚轮只登记字号意图，落盘后所有终端共享同一设置。
#[gpui::test]
fn terminal_ctrl_wheel_persists_the_terminal_font_size(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    open_generated_project(&root, &mut window, "D:/work/zoom");
    new_generated_terminal(&root, &mut window);
    draw_frame(&mut window);
    crate::app_shell::settings_intents::take_all();

    let bounds = window.debug_bounds("slterm-terminal").unwrap();
    window.simulate_event(gpui::ScrollWheelEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 1.0)),
        modifiers: gpui::Modifiers {
            control: true,
            ..Default::default()
        },
        ..Default::default()
    });
    draw_frame(&mut window);
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("font_size"),
            Some(&Value::Number(15.0)),
            "Ctrl+滚轮必须把终端基准字号写回设置"
        );
    });
}

/// 视图手势写入的单槽意图由 AppRoot 绘制帧消费到设置通道。
#[gpui::test]
fn font_size_intents_are_persisted_through_the_settings_channel(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::settings_intents::take_all();
    crate::app_shell::settings_intents::request(
        crate::app_shell::settings_intents::SettingsIntent::EditorFontSize(17.0),
    );
    crate::app_shell::settings_intents::request(
        crate::app_shell::settings_intents::SettingsIntent::TerminalFontSize(20.0),
    );
    draw_frame(&mut window);
    draw_frame(&mut window);

    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("editor_font_size"),
            Some(&Value::Number(17.0))
        );
        assert_eq!(
            root.settings.values().persisted_value("font_size"),
            Some(&Value::Number(20.0))
        );
        assert_eq!(
            crate::app_shell::text_view::editor_font_size_px(),
            17.0,
            "热应用后编辑器基准字号与设置同源"
        );
    });

    // 非法值经注册表校验拒绝，不产生第二写通道。
    crate::app_shell::settings_intents::request(
        crate::app_shell::settings_intents::SettingsIntent::TerminalFontSize(40.0),
    );
    draw_frame(&mut window);
    draw_frame(&mut window);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.settings.values().persisted_value("font_size"),
            Some(&Value::Number(20.0))
        );
    });
    crate::app_shell::text_view::reset_editor_font_size_for_test();
}

/// 编辑器 Ctrl+滚轮在更新基准字号的同时请求持久化。
#[test]
fn editor_zoom_requests_the_persisted_editor_font_size() {
    crate::app_shell::settings_intents::take_all();
    crate::app_shell::text_view::reset_editor_font_size_for_test();
    assert_eq!(crate::app_shell::text_view::zoom_editor_font_size(1), 15.0);
    assert_eq!(
        crate::app_shell::settings_intents::take_all(),
        vec![crate::app_shell::settings_intents::SettingsIntent::EditorFontSize(15.0)]
    );
    crate::app_shell::text_view::reset_editor_font_size_for_test();
}

/// 滚轮步进夹取到终端与编辑器共享的字号契约范围。
#[test]
fn stepped_font_size_clamps_to_the_shared_contract() {
    use crate::app_shell::settings_intents::stepped_font_size;
    assert_eq!(stepped_font_size(14.0, 1), 15.0);
    assert_eq!(stepped_font_size(14.0, -1), 13.0);
    assert_eq!(stepped_font_size(32.0, 1), 32.0);
    assert_eq!(stepped_font_size(8.0, -1), 8.0);
}
