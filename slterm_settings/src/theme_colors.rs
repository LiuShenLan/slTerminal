//! 主题 UI 语义槽与 xterm 索引色派生。
//!
//! 仅暗色：外观枚举与亮暗双权重混合不迁。内置主题的 UI 槽由评审过的
//! `ReviewedPalette` 逐槽投影；索引色 16–255 只按唯一公式派生。

use crate::{Rgb8, Rgba8};

/// xterm 16–255 索引色的唯一派生公式（6×6×6 色立方 + 灰阶）。
/// 0–15 由 ANSI 表层提供，不在本公式定义域内。
pub fn xterm_indexed_color(index: u8) -> Option<Rgb8> {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        16..=231 => {
            let cube = usize::from(index - 16);
            Some([LEVELS[cube / 36], LEVELS[(cube / 6) % 6], LEVELS[cube % 6]])
        }
        232..=255 => {
            let level = 8 + (index - 232) * 10;
            Some([level; 3])
        }
        _ => None,
    }
}

/// UI chrome 语义色；适配器从稳定锚点派生 disabled/hover。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeUiColors {
    pub shell: Rgb8,
    pub background: Rgb8,
    pub foreground: Rgb8,
    pub muted: Rgb8,
    pub accent: Rgb8,
    pub selection: Rgba8,
    pub line: Rgba8,
    pub frame: Rgb8,
    pub error: Rgb8,
    pub success: Rgb8,
    pub warning: Rgb8,
    pub info: Rgb8,
}

impl ThemeUiColors {
    /// 从评审过的内置调色板建 UI 锚点。
    pub fn from_palette(palette: crate::ReviewedPalette) -> Self {
        Self {
            shell: palette.shell,
            background: palette.background,
            foreground: palette.foreground,
            muted: palette.muted,
            accent: palette.accent,
            selection: palette.selected,
            line: palette.line,
            frame: palette.frame,
            error: palette.red,
            success: palette.green,
            warning: palette.yellow,
            info: palette.blue,
        }
    }
}

#[cfg(test)]
mod theme_colors_tests {
    use super::*;
    use crate::ThemeName;

    #[test]
    fn ui_palette_projection_matches_reviewed_palette() {
        for name in ThemeName::BUILTIN {
            let palette = name.reviewed_palette();
            let ui = ThemeUiColors::from_palette(palette);
            assert_eq!(ui.background, palette.background);
            assert_eq!(ui.foreground, palette.foreground);
            assert_eq!(ui.selection, palette.selected);
            assert_eq!(ui.line, palette.line);
            assert_eq!(ui.error, palette.red);
            assert_eq!(ui.success, palette.green);
            assert_eq!(ui.warning, palette.yellow);
            assert_eq!(ui.info, palette.blue);
        }
    }

    #[test]
    fn indexed_colors_are_derived_from_the_single_xterm_formula() {
        assert_eq!(xterm_indexed_color(16), Some([0, 0, 0]));
        assert_eq!(xterm_indexed_color(231), Some([255, 255, 255]));
        assert_eq!(xterm_indexed_color(232), Some([8, 8, 8]));
        assert_eq!(xterm_indexed_color(255), Some([238, 238, 238]));
        for index in 0..16 {
            assert_eq!(xterm_indexed_color(index), None, "{index}");
        }
        for index in 16..=255 {
            assert!(xterm_indexed_color(index).is_some(), "{index}");
        }
    }
}

#[cfg(test)]
mod no_contrast_gate_tests {
    /// 主题合同：不做对比度校验、提示或自动回退；实现与模块文档都不得
    /// 保留门槛承诺。
    #[test]
    fn theme_sources_do_not_validate_contrast() {
        let needle = concat!("wc", "ag");
        for (name, source) in [
            ("theme_colors.rs", include_str!("theme_colors.rs")),
            ("themes.rs", include_str!("themes.rs")),
        ] {
            assert!(
                !source.to_ascii_lowercase().contains(needle),
                "{name} 不得保留对比度门槛实现或承诺"
            );
        }
    }
}
