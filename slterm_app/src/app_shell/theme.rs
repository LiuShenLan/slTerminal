//! 暗色单主题装载(仅暗色定位约束;主题系统归设置主题体系,本模块只保一份内置暗色)。
//!
//! 裁剪口径:上游 theme.rs 的 ResolvedTheme/Skin token 覆写族、亮暗跟随全部
//! 归设置主题体系;本模块只把组件库切到暗色模式垫底,并落壳色
//! 透明度纪律——透明度只乘壳底色,文字前景一个字节都不改。

use gpui::{App, Hsla};
use gpui_component::{Theme, ThemeMode};

/// 侧栏／活动栏专用语义色：全部从当前主题 accent 或组件库语义 token 派生。
///
/// 渲染层不得再散落强调色透明度字面量；自定义主题桥接 accent 后同源生效。
pub(crate) trait SidebarColors {
    fn sidebar_selected_bg(&self) -> Hsla;
    fn sidebar_hover_bg(&self) -> Hsla;
    fn sidebar_focus_border(&self) -> Hsla;
    fn sidebar_focus_fill(&self) -> Hsla;
    fn drop_target_fill(&self) -> Hsla;
    fn drop_target_border(&self) -> Hsla;
    fn drop_insert_line(&self) -> Hsla;
    fn multi_select_fill(&self) -> Hsla;
    fn divider_hover(&self) -> Hsla;
}

impl SidebarColors for Theme {
    fn sidebar_selected_bg(&self) -> Hsla {
        self.list_active
    }

    fn sidebar_hover_bg(&self) -> Hsla {
        self.list_hover
    }

    fn sidebar_focus_border(&self) -> Hsla {
        self.accent
    }

    fn sidebar_focus_fill(&self) -> Hsla {
        self.accent.opacity(0.15)
    }

    fn drop_target_fill(&self) -> Hsla {
        self.accent.opacity(0.28)
    }

    fn drop_target_border(&self) -> Hsla {
        self.accent
    }

    fn drop_insert_line(&self) -> Hsla {
        self.accent
    }

    fn multi_select_fill(&self) -> Hsla {
        self.accent.opacity(0.15)
    }

    fn divider_hover(&self) -> Hsla {
        self.accent.opacity(0.25)
    }
}

/// 装载内置暗色主题,并同步刷新视效(模糊/透明度/壁纸)。
///
/// 顺序固定:先 `Theme::change` 重置组件库 token,再 `wallpaper::refresh`
/// 落视效与壳色 alpha。`refresh` 不触碰窗口可见性,静默启动形态不受影响。
pub(crate) fn apply_dark_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    bridge_theme_colors(cx);
    crate::app_shell::wallpaper::refresh(cx);
}

/// 把界面缩放同步到组件库主题字号。`Root` 每次重绘都以该字号重建 rem 基准，
/// 因此它必须是缩放层的唯一输出端点，不能在视图层按变化帧临时覆盖。
pub(crate) fn sync_ui_scale_font_size(cx: &mut App) {
    if cx.has_global::<Theme>() {
        let theme = Theme::global_mut(cx);
        theme.font_size = crate::app_shell::ui_scale::rem_size();
        // 圆角是组件库的固定 px token；随缩放层同源重建，避免与文字/控件盒脱节。
        theme.radius = crate::app_shell::ui_scale::px(6.0);
        theme.radius_lg = crate::app_shell::ui_scale::px(8.0);
    }
}

/// 把设置快照的 UI 槽写进组件库主题；`Theme::change` 会重置 token，
/// 因此必须在其后调用。没有设置快照的早期路径保持内置暗色。
pub(crate) fn bridge_theme_colors(cx: &mut App) {
    sync_ui_scale_font_size(cx);
    let Some(settings) = cx.try_global::<crate::app_shell::config::Settings>() else {
        return;
    };
    let ui = settings.ui_colors;
    let color = |rgb: slterm_settings::Rgb8| -> Hsla {
        crate::gpui_terminal::colors::from_rgb8(rgb).into()
    };
    let background = color(ui.background);
    let foreground = color(ui.foreground);
    let muted = color(ui.muted);
    let border = color(ui.frame);
    let accent = color(ui.accent);
    let success = color(ui.success);
    let warning = color(ui.warning);
    let danger = color(ui.error);
    let info = color(ui.info);
    let shell = color(ui.shell);
    let mut selection = color([ui.selection[0], ui.selection[1], ui.selection[2]]);
    selection.a = f32::from(ui.selection[3]) / 255.0;
    let theme = Theme::global_mut(cx);
    theme.background = background;
    theme.foreground = foreground;
    theme.muted_foreground = muted;
    theme.border = border;
    theme.accent = accent;
    theme.success = success;
    theme.warning = warning;
    theme.danger = danger;
    theme.info = info;
    theme.link = info;
    // 状态前景色与状态底色同源；语法高亮和行标只读前景槽。
    theme.success_foreground = success;
    theme.warning_foreground = warning;
    theme.info_foreground = info;
    theme.danger_foreground = danger;
    theme.sidebar = shell;
    theme.title_bar = shell;
    theme.selection = selection;
    // 动作菜单与输入弹层共用 popover 表面；必须与自定义背景、前景同源。
    theme.popover = background;
    theme.popover_foreground = foreground;
    theme.tokens.background = background.into();
    theme.tokens.foreground = foreground.into();
    theme.tokens.muted_foreground = muted.into();
    theme.tokens.border = border.into();
    theme.tokens.success = success.into();
    theme.tokens.warning = warning.into();
    theme.tokens.danger = danger.into();
    theme.tokens.info = info.into();
    theme.tokens.link = info.into();
    theme.tokens.success_foreground = success.into();
    theme.tokens.warning_foreground = warning.into();
    theme.tokens.info_foreground = info.into();
    theme.tokens.danger_foreground = danger.into();
    theme.tokens.sidebar = shell.into();
    theme.tokens.title_bar = shell.into();
    theme.tokens.selection = selection.into();
    theme.tokens.popover = background.into();
    theme.tokens.popover_foreground = foreground.into();
    // 只换颜色，保留组件库为 accent token 准备的弱化背景，避免 hover 变成实心块。
    theme.tokens.accent.color = accent;
}

/// 按当前不透明度重算壳色 token。
///
/// 只改「壳底色」五项(背景/侧栏/标题栏及其分隔线);`foreground` 与其余
/// 文字 token 不动——全窗 alpha 会让文字对比度塌掉(壳色透明度纪律)。
///
/// 每次重算都把基线 alpha 归一到 1 再乘用户值,因此高频滑块拖动与异步
/// 壁纸就绪回调可以重复调用而不会层层相乘。
pub(crate) fn reapply_shell_opacity(cx: &mut App) {
    if !cx.has_global::<Theme>() {
        return;
    }
    let opacity = crate::app_shell::wallpaper::chrome_surface_opacity(cx);
    let theme = Theme::global_mut(cx);
    let dim = |color: Hsla| {
        let mut color = color;
        color.a = 1.0;
        color.a *= opacity;
        color
    };
    let background = dim(theme.background);
    let sidebar = dim(theme.sidebar);
    let sidebar_border = dim(theme.sidebar_border);
    let title_bar = dim(theme.title_bar);
    let title_bar_border = dim(theme.title_bar_border);
    theme.background = background;
    theme.sidebar = sidebar;
    theme.sidebar_border = sidebar_border;
    theme.title_bar = title_bar;
    theme.title_bar_border = title_bar_border;
    // gpui-component 1.16 的壳组件读 resolved tokens;直接改 ThemeColor
    // 不会自动同步,故五个壳 token 必须同步写。
    theme.tokens.background = background.into();
    theme.tokens.sidebar = sidebar.into();
    theme.tokens.sidebar_border = sidebar_border.into();
    theme.tokens.title_bar = title_bar.into();
    theme.tokens.title_bar_border = title_bar_border.into();
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod accent_bridge_tests {
    use super::*;
    use gpui::TestAppContext;
    use gpui_component::ActiveTheme as _;

    /// 自定义主题的 UI 槽必须进入组件库主题，侧栏语义访问器才同源。
    #[gpui::test]
    fn custom_theme_ui_colors_reach_the_component_theme(cx: &mut TestAppContext) {
        let mut settings = crate::app_shell::config::Settings::default();
        settings.ui_colors.background = [0x10, 0x11, 0x12];
        settings.ui_colors.foreground = [0x21, 0x22, 0x23];
        settings.ui_colors.muted = [0x31, 0x32, 0x33];
        settings.ui_colors.frame = [0x41, 0x42, 0x43];
        settings.ui_colors.accent = [0x51, 0x52, 0x53];
        settings.ui_colors.success = [0x61, 0x62, 0x63];
        settings.ui_colors.warning = [0x71, 0x72, 0x73];
        settings.ui_colors.error = [0x81, 0x82, 0x83];
        settings.ui_colors.info = [0x91, 0x92, 0x93];
        settings.ui_colors.shell = [0xa1, 0xa2, 0xa3];
        settings.ui_colors.selection = [0xb1, 0xb2, 0xb3, 0x80];
        let expected: Hsla =
            crate::gpui_terminal::colors::from_rgb8(settings.ui_colors.accent).into();
        let color = |rgb: [u8; 3]| -> Hsla { crate::gpui_terminal::colors::from_rgb8(rgb).into() };
        cx.update(|cx| {
            gpui_component::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let accent_background = cx.theme().tokens.accent.background;
            cx.set_global(settings);
            bridge_theme_colors(cx);
            assert_eq!(cx.theme().accent, expected);
            assert_eq!(cx.theme().tokens.accent.color, expected);
            assert_eq!(
                cx.theme().tokens.accent.background,
                accent_background,
                "桥接只换颜色，不得把组件 hover 背景变成实心 accent"
            );
            assert_eq!(cx.theme().background, color([0x10, 0x11, 0x12]));
            assert_eq!(cx.theme().foreground, color([0x21, 0x22, 0x23]));
            assert_eq!(cx.theme().muted_foreground, color([0x31, 0x32, 0x33]));
            assert_eq!(cx.theme().border, color([0x41, 0x42, 0x43]));
            assert_eq!(cx.theme().success, color([0x61, 0x62, 0x63]));
            assert_eq!(cx.theme().warning, color([0x71, 0x72, 0x73]));
            assert_eq!(cx.theme().danger, color([0x81, 0x82, 0x83]));
            assert_eq!(cx.theme().info, color([0x91, 0x92, 0x93]));
            assert_eq!(cx.theme().link, color([0x91, 0x92, 0x93]));
            // 状态前景色必须随自定义主题桥接，语法与行标才能跟随。
            assert_eq!(cx.theme().success_foreground, color([0x61, 0x62, 0x63]));
            assert_eq!(cx.theme().warning_foreground, color([0x71, 0x72, 0x73]));
            assert_eq!(cx.theme().info_foreground, color([0x91, 0x92, 0x93]));
            assert_eq!(cx.theme().danger_foreground, color([0x81, 0x82, 0x83]));
            assert_eq!(cx.theme().sidebar, color([0xa1, 0xa2, 0xa3]));
            // 动作菜单的 popover 表面与文字必须跟随自定义主题。
            assert_eq!(cx.theme().popover, color([0x10, 0x11, 0x12]));
            assert_eq!(cx.theme().popover_foreground, color([0x21, 0x22, 0x23]));
            assert_eq!(
                cx.theme().tokens.popover.color,
                color([0x10, 0x11, 0x12]),
                "PopupMenu 底色读 tokens.popover"
            );
            let mut selection = color([0xb1, 0xb2, 0xb3]);
            selection.a = 0x80 as f32 / 255.0;
            assert_eq!(cx.theme().selection, selection);
        });
    }
}

/// 检出「accent 出现在 `.opacity(` 前 120 字节内」的写法；覆盖内联、
/// 换行与本地别名，范围外按钮禁用态不触发。
#[cfg(test)]
fn accent_opacity_violation(source: &str) -> Option<usize> {
    const LOOKBEHIND: usize = 120;
    for (index, _) in source.match_indices(".opacity(") {
        let start = index.saturating_sub(LOOKBEHIND);
        if source[start..index].contains("accent") {
            return Some(index);
        }
    }
    None
}

#[cfg(test)]
mod theme_tests {
    use super::accent_opacity_violation;

    /// 间接别名后的 accent opacity 也必须被语义检查拦截。
    #[test]
    fn accent_opacity_scan_catches_aliases_and_multiline_calls() {
        assert!(
            accent_opacity_violation("let tint = cx.theme().accent;\nlet bg = tint.opacity(0.16);")
                .is_some()
        );
        assert!(accent_opacity_violation("cx.theme().accent\n    .opacity(0.18)").is_some());
        assert!(accent_opacity_violation("disabled_button.opacity(0.45)").is_none());
        assert!(accent_opacity_violation(".text_color(cx.theme().accent)").is_none());
    }

    /// 侧栏／活动栏范围禁止直接拼装强调色透明度；范围外遮罩与按钮禁用态不受此检。
    #[test]
    fn sidebar_renderers_use_semantic_color_accessors() {
        for (name, source) in [
            ("sidebar.rs", include_str!("app_root/sidebar.rs")),
            ("render.rs", include_str!("app_root/render.rs")),
            (
                "agent_files_render.rs",
                include_str!("app_root/agent_files_render.rs"),
            ),
            ("nav.rs", include_str!("app_root/nav.rs")),
            (
                "agent_history.rs",
                include_str!("app_root/agent_history.rs"),
            ),
            (
                "explorer/render.rs",
                include_str!("app_root/explorer/render.rs"),
            ),
            (
                "commit/render.rs",
                include_str!("app_root/commit/render.rs"),
            ),
        ] {
            assert!(
                accent_opacity_violation(source).is_none(),
                "{name} 仍包含强调色透明度字面量或别名"
            );
        }
    }
}
