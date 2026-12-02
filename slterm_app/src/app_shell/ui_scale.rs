//! 界面缩放换算层：全部界面逻辑尺寸以 100% 定义，经同一函数换算。
//!
//! 进程级单值：单窗口单实例，缩放不属于任何窗口或项目。
//! 内容字号（终端、编辑器、Markdown、Diff、Paged）在各自基准上乘同一系数。

use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{Pixels, Size, size};

/// 1.0f32 的稳定位模式；避免依赖 const float 转换。
static UI_SCALE_BITS: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// 窗口最小尺寸的 100% 逻辑值；窗口链与启动几何共用同一来源。
pub(crate) const BASE_WINDOW_WIDTH: f32 = 760.0;
pub(crate) const BASE_WINDOW_HEIGHT: f32 = 540.0;

pub(crate) fn ui_scale() -> f32 {
    f32::from_bits(UI_SCALE_BITS.load(Ordering::Relaxed))
}

/// 缩放系数位模式；视图只在变化时重建度量。
pub(crate) fn ui_scale_bits() -> u32 {
    UI_SCALE_BITS.load(Ordering::Relaxed)
}

/// 设置合法范围 0.5–2.0；越界夹取。
pub(crate) fn set_ui_scale(scale: f32) -> f32 {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 2.0)
    } else {
        1.0
    };
    UI_SCALE_BITS.store(scale.to_bits(), Ordering::Relaxed);
    scale
}

/// 百分比设置值 → 缩放系数；非法值按设置层归一。
pub(crate) fn apply_percent(percent: f32) -> f32 {
    set_ui_scale(slterm_settings::normalize_ui_scale(percent) / 100.0)
}

/// 100% 逻辑值换算为实际逻辑像素。
pub(crate) fn px(value: f32) -> Pixels {
    gpui::px(value * ui_scale())
}

/// 已持有实际像素的派生值换算（用于组件库 rem 基准）。
pub(crate) fn rem_size() -> Pixels {
    gpui::px(16.0 * ui_scale())
}

pub(crate) fn min_window_size() -> Size<Pixels> {
    size(px(BASE_WINDOW_WIDTH), px(BASE_WINDOW_HEIGHT))
}

/// 滚动位置按 100% 逻辑单位持久化；跨缩放恢复时仍落在同一内容位置。
pub(crate) fn scroll_to_logical(pixels: Pixels) -> f64 {
    f64::from(pixels) / f64::from(ui_scale())
}

/// 100% 逻辑滚动位置换算为当前缩放下实际像素。
pub(crate) fn scroll_from_logical(logical: f64) -> Pixels {
    gpui::px((logical * f64::from(ui_scale())) as f32)
}

/// 实际内容视口换算为 100% 逻辑单位；core 布局校验的最小尺寸常量
/// 因此随缩放生效。
pub(crate) fn to_logical_units(
    size: slterm_workspace::LogicalSize,
) -> slterm_workspace::LogicalSize {
    let scale = ui_scale();
    slterm_workspace::LogicalSize::new(size.width / scale, size.height / scale)
}

#[cfg(test)]
mod ui_scale_tests {
    use super::*;

    #[test]
    fn scale_converts_logical_sizes_and_clamps_the_contract_range() {
        set_ui_scale(1.0);
        assert_eq!(px(100.0), gpui::px(100.0));
        set_ui_scale(1.5);
        assert_eq!(px(100.0), gpui::px(150.0));
        assert_eq!(min_window_size(), size(gpui::px(1140.0), gpui::px(810.0)));
        assert_eq!(set_ui_scale(9.0), 2.0);
        assert_eq!(set_ui_scale(0.1), 0.5);
        assert_eq!(set_ui_scale(f32::NAN), 1.0);
        set_ui_scale(1.0);
    }

    #[test]
    fn scroll_positions_persist_in_logical_units() {
        set_ui_scale(1.5);
        assert_eq!(scroll_to_logical(gpui::px(150.0)), 100.0);
        assert_eq!(scroll_from_logical(100.0), gpui::px(150.0));
        set_ui_scale(1.0);
    }

    #[test]
    fn percent_follows_the_settings_grid() {
        assert_eq!(apply_percent(150.0), 1.5);
        assert_eq!(apply_percent(55.0), 0.6);
        assert_eq!(apply_percent(0.0), 0.5);
        set_ui_scale(1.0);
    }
}
