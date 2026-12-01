//! Diff 行内模式的着色行渲染：语法 span、词级区间与行内背景。

use crate::app_shell::ui_scale as ui;
use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Font, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, TextRun, div,
};
use gpui_component::ActiveTheme as _;
use slterm_document::DiffPairKind;

use super::DiffView;
use crate::app_shell::config::Settings;
use crate::app_shell::text_view::capture_color;
use crate::i18n::Message;

#[cfg(all(test, feature = "gpui-test-support"))]
thread_local! {
    /// 行内模式实际构造的着色 run：文本、前景色与行内背景。
    static INLINE_RUNS: std::cell::RefCell<Vec<(String, Hsla, Option<Hsla>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn inline_body(view: &DiffView, cx: &Context<'_, DiffView>) -> AnyElement {
    #[cfg(all(test, feature = "gpui-test-support"))]
    INLINE_RUNS.with(|runs| runs.borrow_mut().clear());
    let language = cx.global::<Settings>().language;
    let rows = view.inline_rows();
    let mono = cx.theme().mono_font_family.clone();
    let mut list = div()
        .id("diff-inline")
        .debug_selector(|| "diff-inline".to_owned())
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .font_family(mono.clone())
        .text_xs();
    let colors = cx.theme().colors;
    let tokens = cx.global::<Settings>().editor_theme;
    let font = Font {
        family: mono,
        ..Font::default()
    };
    let marker_color = |kind: DiffPairKind| match kind {
        DiffPairKind::Equal => cx.theme().foreground,
        DiffPairKind::Delete => cx.theme().danger,
        DiffPairKind::Insert => cx.theme().success,
        DiffPairKind::Replace => cx.theme().info,
    };
    let row_background = |kind: DiffPairKind| match kind {
        DiffPairKind::Equal => None,
        DiffPairKind::Delete => Some(tokens.diff_removed_bg),
        DiffPairKind::Insert => Some(tokens.diff_added_bg),
        DiffPairKind::Replace => Some(tokens.diff_modified_bg),
    };
    let inline_background = |kind: DiffPairKind| -> Hsla {
        let rgb = match kind {
            DiffPairKind::Equal => tokens.diff_inline_modified_bg,
            DiffPairKind::Delete => tokens.diff_inline_removed_bg,
            DiffPairKind::Insert => tokens.diff_inline_added_bg,
            DiffPairKind::Replace => tokens.diff_inline_modified_bg,
        };
        crate::gpui_terminal::colors::from_rgb8(rgb).into()
    };
    let make_line = |line: Option<&(usize, String)>,
                     marker: &'static str,
                     kind: DiffPairKind,
                     spans: Vec<(Range<usize>, String)>,
                     inline: Vec<Range<usize>>,
                     head_number: Option<usize>,
                     worktree_number: Option<usize>|
     -> AnyElement {
        let display = line
            .map(|(_, text)| text.trim_end_matches(['\r', '\n']).to_owned())
            .unwrap_or_default();
        let runs = inline_line_runs(
            &display,
            &spans,
            &inline,
            marker_color(kind),
            inline_background(kind),
            &font,
            &colors,
        );
        let styled = StyledText::new(SharedString::from(display)).with_runs(runs);
        div()
            .flex()
            .gap_1()
            .when_some(row_background(kind), |element, background| {
                element.bg(crate::gpui_terminal::colors::from_rgb8(background))
            })
            .child(number_slot(head_number))
            .child(number_slot(worktree_number))
            .child(div().text_color(marker_color(kind)).child(marker))
            .child(styled)
            .into_any_element()
    };
    for row in rows {
        if let Some(count) = row.collapsed_count {
            list = list.child(
                div()
                    .px_2()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(|| "diff-inline-collapsed".to_owned())
                    .child(language.format(
                        Message::EditorDiffCollapsedLines,
                        &[("count", &count.to_string())],
                    )),
            );
            continue;
        }
        let head_number = row.head.as_ref().map(|line| line.0);
        let worktree_number = row.worktree.as_ref().map(|line| line.0);
        let (row_line, kind, marker, head_side) = match row.kind {
            DiffPairKind::Equal => (row.head.as_ref(), row.kind, " ", true),
            DiffPairKind::Delete => (row.head.as_ref(), row.kind, "-", true),
            DiffPairKind::Insert => (row.worktree.as_ref(), row.kind, "+", false),
            // 修改行展示工作区正文，词级差异按工作区侧区间着色。
            DiffPairKind::Replace => (row.worktree.as_ref(), row.kind, "~", false),
        };
        let line_index = row_line.map(|line| line.0).unwrap_or(0);
        let spans = if head_side {
            view.left.read(cx).syntax_spans_for_line(line_index, cx)
        } else {
            view.right
                .as_ref()
                .map(|right| right.read(cx).syntax_spans_for_line(line_index))
                .unwrap_or_default()
        };
        let inline = if row.kind == DiffPairKind::Replace {
            match (&row.head, &row.worktree) {
                (Some(head), Some(worktree)) => {
                    slterm_document::word_diff_ranges(&head.1, &worktree.1).1
                }
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        list = list.child(make_line(
            row_line,
            marker,
            kind,
            spans,
            inline,
            head_number,
            worktree_number,
        ));
    }
    list.into_any_element()
}

/// 行内模式的行文本着色：语法 span 与词级差异背景合并为显式 runs。
fn inline_line_runs(
    text: &str,
    spans: &[(Range<usize>, String)],
    inline: &[Range<usize>],
    base: Hsla,
    inline_background: Hsla,
    font: &Font,
    colors: &gpui_component::ThemeColor,
) -> Vec<TextRun> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut boundaries = vec![0usize, text.len()];
    for (range, _) in spans {
        boundaries.push(range.start.min(text.len()));
        boundaries.push(range.end.min(text.len()));
    }
    for range in inline {
        boundaries.push(range.start.min(text.len()));
        boundaries.push(range.end.min(text.len()));
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut runs = Vec::with_capacity(boundaries.len());
    for window in boundaries.windows(2) {
        let (start, end) = (window[0], window[1]);
        if start >= end {
            continue;
        }
        let color = spans
            .iter()
            .find(|(range, _)| range.start <= start && end <= range.end)
            .map_or(base, |(_, capture)| capture_color(colors, capture));
        let background_color = inline
            .iter()
            .any(|range| range.start <= start && end <= range.end)
            .then_some(inline_background);
        #[cfg(all(test, feature = "gpui-test-support"))]
        INLINE_RUNS.with(|painted| {
            painted
                .borrow_mut()
                .push((text[start..end].to_owned(), color, background_color));
        });
        runs.push(TextRun {
            len: end - start,
            font: font.clone(),
            color,
            background_color,
            underline: None,
            strikethrough: None,
        });
    }
    if runs.is_empty() {
        runs.push(TextRun {
            len: text.len(),
            font: font.clone(),
            color: base,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

fn number_slot(line: Option<usize>) -> AnyElement {
    div()
        .w(ui::px(44.0))
        .flex_none()
        .text_right()
        .child(line.map(|line| (line + 1).to_string()).unwrap_or_default())
        .into_any_element()
}

#[cfg(all(test, feature = "gpui-test-support"))]
impl DiffView {
    pub(crate) fn inline_runs_for_test(&self) -> Vec<(String, Hsla, Option<Hsla>)> {
        INLINE_RUNS.with(|runs| runs.borrow().clone())
    }
}
