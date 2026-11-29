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
    bridge_theme_accent(cx);
    crate::app_shell::wallpaper::refresh(cx);
}

/// 把设置快照的 UI accent 写进组件库主题；`Theme::change` 会重置 token，
/// 因此必须在其后调用。没有设置快照的早期路径保持内置暗色 accent。
pub(crate) fn bridge_theme_accent(cx: &mut App) {
    let Some(settings) = cx.try_global::<crate::app_shell::config::Settings>() else {
        return;
    };
    let accent: Hsla = crate::gpui_terminal::colors::from_rgb8(settings.editor_theme.accent).into();
    let theme = Theme::global_mut(cx);
    theme.accent = accent;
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

    /// 自定义主题的 UI accent 必须进入组件库主题，侧栏语义访问器才同源。
    #[gpui::test]
    fn custom_theme_accent_reaches_the_component_theme(cx: &mut TestAppContext) {
        let mut settings = crate::app_shell::config::Settings::default();
        settings.editor_theme.accent = [0x12, 0x34, 0x56];
        let expected: Hsla =
            crate::gpui_terminal::colors::from_rgb8(settings.editor_theme.accent).into();
        cx.update(|cx| {
            gpui_component::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let accent_background = cx.theme().tokens.accent.background;
            cx.set_global(settings);
            bridge_theme_accent(cx);
            assert_eq!(cx.theme().accent, expected);
            assert_eq!(cx.theme().tokens.accent.color, expected);
            assert_eq!(
                cx.theme().tokens.accent.background,
                accent_background,
                "桥接只换颜色，不得把组件 hover 背景变成实心 accent"
            );
        });
    }
}

#[cfg(test)]
mod theme_tests {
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
            for forbidden in [
                ".bg(cx.theme().accent.opacity(",
                ".border_color(cx.theme().accent.opacity(",
                ".hover(|style| style.bg(cx.theme().accent.opacity(",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "{name} 仍包含强调色透明度字面量: {forbidden}"
                );
            }
        }
    }
}
