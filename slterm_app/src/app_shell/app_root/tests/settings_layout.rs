//! 设置浮层在窄窗口与高缩放下的布局约束。

use slterm_settings::json::Value;

use super::settings_pages::{focus_workspace, open_settings};
use super::*;

/// 窄窗口加高缩放时，设置浮层不得横向裁切字段控件。
#[gpui::test]
fn settings_overlay_fits_a_narrow_window_at_high_scale(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, cx| {
        root.apply_settings_field("ui_scale", Value::Number(200.0), cx);
    });
    window.simulate_resize(gpui::size(gpui::px(800.0), gpui::px(600.0)));
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    let overlay = window
        .debug_bounds("app-settings-overlay")
        .expect("设置浮层必须绘制");
    assert!(
        overlay.size.width <= gpui::px(800.0) && overlay.size.height <= gpui::px(600.0),
        "浮层不得超出窗口: {overlay:?}"
    );
    let page = window
        .debug_bounds("settings-page-content")
        .expect("设置页内容区必须绘制");
    let input = window
        .debug_bounds("settings-field-font_family-input")
        .expect("外观页路径输入必须绘制");
    assert!(
        input.size.width <= page.size.width,
        "字段控件宽度不得超过内容区: input={:?} page={:?}",
        input.size,
        page.size
    );
    assert!(
        input.right() <= overlay.right() - gpui::px(8.0),
        "字段控件不得溢出浮层: input={input:?} overlay={overlay:?}"
    );
    assert!(
        page.right() <= overlay.right() - gpui::px(8.0),
        "内容区不得溢出浮层: page={page:?} overlay={overlay:?}"
    );
    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 自绘开关必须可聚焦并用 Enter/Space 激活。
#[gpui::test]
fn settings_toggle_activates_from_the_keyboard(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);
    let page = window
        .debug_bounds("settings-page-terminal")
        .expect("终端页入口必须存在");
    window.simulate_click(page.center(), gpui::Modifiers::default());
    draw_frame(&mut window);

    let toggle = window
        .debug_bounds("settings-field-copy_on_select-toggle")
        .expect("终端页开关必须绘制");
    window.simulate_click(toggle.center(), gpui::Modifiers::default());
    draw_frame(&mut window);
    let after_click = root.read_with(cx, |root, _| {
        root.settings
            .values()
            .persisted_value("copy_on_select")
            .cloned()
    });
    assert_eq!(after_click, Some(Value::Bool(true)), "点击必须切换开关");

    window.simulate_keystrokes("space");
    draw_frame(&mut window);
    let after_space = root.read_with(cx, |root, _| {
        root.settings
            .values()
            .persisted_value("copy_on_select")
            .cloned()
    });
    assert_eq!(
        after_space,
        Some(Value::Bool(false)),
        "Space 必须在聚焦的开关上再次切换"
    );
}

/// 步进器必须可聚焦并用方向键调整。
#[gpui::test]
fn settings_stepper_adjusts_with_arrow_keys(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    crate::app_shell::ui_scale::apply_percent(100.0);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    assert!(
        window
            .debug_bounds("settings-field-ui_scale-stepper")
            .is_some(),
        "界面缩放步进器必须绘制"
    );
    let mut stepped = false;
    for _ in 0..80 {
        window.simulate_keystrokes("tab");
        window.simulate_keystrokes("up");
        draw_frame(&mut window);
        stepped = root.read_with(cx, |root, _| {
            root.settings.values().persisted_value("ui_scale") == Some(&Value::Number(110.0))
        });
        if stepped {
            break;
        }
    }
    assert!(stepped, "Tab 必须到达步进器并允许 Up 调整");
    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 字号字段在基准值旁展示按界面缩放换算后的有效字号。
#[gpui::test]
fn font_size_fields_show_effective_scaled_value(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    root.update(cx, |root, cx| {
        root.apply_settings_field("font_size", Value::Number(15.0), cx);
        root.apply_settings_field("editor_font_size", Value::Number(12.0), cx);
        root.apply_settings_field("ui_scale", Value::Number(150.0), cx);
    });
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    draw_frame(&mut window);

    assert!(
        window
            .debug_bounds("settings-field-font_size-effective")
            .is_some(),
        "终端字号必须展示有效字号"
    );
    assert!(
        window
            .debug_bounds("settings-field-editor_font_size-effective")
            .is_some(),
        "编辑器字号必须展示有效字号"
    );
    assert!(
        window
            .debug_bounds("settings-field-ui_scale-effective")
            .is_none(),
        "其他字段不得展示有效字号"
    );
    crate::app_shell::ui_scale::apply_percent(100.0);
}

/// 有效字号 = 基准 × 界面缩放，并去掉多余小数。
#[test]
fn effective_font_size_uses_base_times_scale() {
    use crate::i18n::UiLanguage;

    let language = UiLanguage::EnUs;
    let text = super::super::settings_overlay::effective_font_size_text(language, Some(15.0), 1.5)
        .expect("有基准值时必须给出有效字号");
    assert!(
        text.contains("22.5"),
        "有效字号必须按 15 × 1.5 换算: {text}"
    );
    let whole = super::super::settings_overlay::effective_font_size_text(language, Some(12.0), 1.5)
        .expect("有基准值时必须给出有效字号");
    assert!(whole.contains("18"), "整数结果不得带小数: {whole}");
    assert_eq!(
        super::super::settings_overlay::effective_font_size_text(language, None, 1.5),
        None
    );
}
