//! Editor 左侧槽位：语法 run 构造、Git 行标投影与行号/折叠标记绘制辅助。

use std::ops::Range;

use gpui::{
    Context, Font, Hsla, InteractiveElement as _, IntoElement as _, MouseButton, Styled as _,
    TextRun, div, px,
};
use ropey::LineType;

use super::super::source::VisibleLine;
use super::super::syntax::capture_color;
use super::{DocumentTextEvent, DocumentTextView};

/// Git 行标语义：新增、修改、删除（删除行落在其后的工作区行）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitMarkKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GitMark {
    pub(crate) line: usize,
    pub(crate) kind: GitMarkKind,
}

/// 按语法 span 与默认前景构造一行 shaping runs。
pub(super) fn line_text_runs(
    line: &VisibleLine,
    spans: Vec<(Range<usize>, String)>,
    font: &Font,
    foreground: Hsla,
    colors: &gpui_component::ThemeColor,
) -> Vec<TextRun> {
    let make_run = |len, color| TextRun {
        len,
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::new();
    let mut cursor = 0;
    for (range, capture) in spans {
        if range.start > cursor {
            runs.push(make_run(range.start - cursor, foreground));
        }
        cursor = range.end;
        runs.push(make_run(range.len(), capture_color(colors, &capture)));
    }
    if cursor < line.text().len() || runs.is_empty() {
        runs.push(make_run(line.text().len() - cursor, foreground));
    }
    runs
}

/// Git 行标色与宽度只取编辑器语义槽：新增绿、修改蓝、删除红。
fn git_mark_style(
    kind: GitMarkKind,
    tokens: &crate::app_shell::editor_theme::EditorThemeTokens,
) -> (Hsla, f32) {
    let (rgb, width) = match kind {
        GitMarkKind::Added => (tokens.gutter_added, 4.0),
        GitMarkKind::Modified => (tokens.gutter_modified, 4.0),
        GitMarkKind::Deleted => (tokens.gutter_deleted, 2.0),
    };
    (crate::gpui_terminal::colors::from_rgb8(rgb).into(), width)
}

impl DocumentTextView {
    /// Git 行标是 AppRoot 注入的最新差分投影；折叠隐藏的行不绘制。
    pub(super) fn git_markers(&self, cx: &mut Context<'_, Self>) -> Vec<gpui::AnyElement> {
        let scroll_line = self.clamped_scroll_line();
        let last_line = self.text.len_lines(LineType::LF).saturating_sub(1);
        let line_height = self
            .metrics()
            .map_or(crate::app_shell::ui_scale::px(20.0), |metrics| {
                metrics.line_height
            });
        let tokens = cx
            .global::<crate::app_shell::config::Settings>()
            .editor_theme;
        self.git_marks
            .iter()
            .filter(|mark| mark.line <= last_line)
            .filter_map(|mark| {
                let line = mark.line;
                let (color, width) = git_mark_style(mark.kind, &tokens);
                let raw = if self.wrap {
                    let byte = self.text.line_to_byte_idx(line, LineType::LF);
                    self.wrap_position(byte)?.row
                } else {
                    line
                };
                let row = self.visual_row_of_raw(raw)?.checked_sub(scroll_line)?;
                let id = format!("document-git-marker-{}-{line}", cx.entity().entity_id());
                let selector = id.clone();
                Some(
                    div()
                        .id(id)
                        .debug_selector(move || selector.clone())
                        .absolute()
                        .left(px(0.0))
                        .top(line_height * row as f32)
                        .w(px(width))
                        .h(line_height)
                        .bg(color)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                // 行标点击只打开 Diff；不得继续冒泡到行号槽折叠逻辑。
                                cx.stop_propagation();
                                cx.emit(DocumentTextEvent::OpenGitDiff {
                                    line,
                                    side: view.diff_line_side,
                                });
                            }),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod gutter_style_tests {
    use super::{GitMarkKind, git_mark_style};
    use crate::app_shell::editor_theme::editor_theme_tokens;
    use gpui::Hsla;
    use slterm_settings::{ThemeName, ThemeUiColors};

    fn tokens() -> crate::app_shell::editor_theme::EditorThemeTokens {
        let palette = ThemeName::Linear.reviewed_palette();
        editor_theme_tokens(palette, &ThemeUiColors::from_palette(palette))
    }

    /// 修改标记使用 info 蓝色语义槽，删除用细条，新增/修改用宽条。
    #[test]
    fn git_mark_styles_consume_the_editor_tokens() {
        let tokens = tokens();
        let to_hsla = |rgb| -> Hsla { crate::gpui_terminal::colors::from_rgb8(rgb).into() };
        for (kind, expected, width) in [
            (GitMarkKind::Added, tokens.gutter_added, 4.0),
            (GitMarkKind::Modified, tokens.gutter_modified, 4.0),
            (GitMarkKind::Deleted, tokens.gutter_deleted, 2.0),
        ] {
            let (color, actual_width) = git_mark_style(kind, &tokens);
            assert_eq!(color, to_hsla(expected), "{kind:?} 颜色必须来自语义槽");
            assert_eq!(actual_width, width, "{kind:?} 宽度");
        }
        let palette = ThemeName::Linear.reviewed_palette();
        assert_eq!(
            tokens.gutter_modified,
            ThemeUiColors::from_palette(palette).info
        );
    }
}
