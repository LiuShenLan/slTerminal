//! 只读渲染文本的选区映射、可见高亮与复制。

use std::ops::Range;

use gpui::{App, Hsla, Pixels, Point, TextLayout, TextRun, Window};

use super::MarkdownView;

#[derive(Clone, Copy)]
pub(super) struct MarkdownSelection {
    anchor: usize,
    head: usize,
}

impl MarkdownSelection {
    fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

#[derive(Clone)]
pub(super) struct LayoutSegment {
    pub(super) local: Range<usize>,
    pub(super) visible: Range<usize>,
}

pub(super) struct TextLayoutRecord {
    layout: TextLayout,
    segments: Vec<LayoutSegment>,
}

impl MarkdownView {
    pub(super) fn register_text_layout(
        &mut self,
        id: String,
        layout: TextLayout,
        segments: Vec<LayoutSegment>,
    ) {
        self.text_layouts
            .borrow_mut()
            .insert(id, TextLayoutRecord { layout, segments });
    }

    fn hit_text(&self, id: &str, position: Point<Pixels>) -> Option<usize> {
        let layouts = self.text_layouts.borrow();
        let record = layouts.get(id)?;
        let local = match record.layout.index_for_position(position) {
            Ok(index) | Err(index) => index,
        };
        record.segments.iter().find_map(|segment| {
            (segment.local.start <= local && local <= segment.local.end)
                .then(|| segment.visible.start + (local - segment.local.start))
        })
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn text_layout_ids_for_test(&self) -> Vec<String> {
        let mut ids = self
            .text_layouts
            .borrow()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn selection_hit_for_test(
        &self,
        id: &str,
        position: Point<Pixels>,
    ) -> Option<usize> {
        self.hit_text(id, position)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn selection_position_for_test(
        &self,
        id: &str,
        index: usize,
    ) -> Option<Point<Pixels>> {
        self.text_layouts
            .borrow()
            .get(id)?
            .layout
            .position_for_index(index)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn selection_local_hit_for_test(
        &self,
        id: &str,
        position: Point<Pixels>,
    ) -> Result<usize, usize> {
        self.text_layouts
            .borrow()
            .get(id)
            .expect("测试布局必须登记")
            .layout
            .index_for_position(position)
    }

    pub(super) fn begin_text_selection(
        &mut self,
        id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(offset) = self.hit_text(id, position) else {
            return;
        };
        self.selection = Some(MarkdownSelection {
            anchor: offset,
            head: offset,
        });
        self.selecting = true;
        self.focus.focus(window, cx);
    }

    pub(super) fn extend_text_selection(&mut self, id: &str, position: Point<Pixels>) {
        if !self.selecting {
            return;
        }
        let Some(offset) = self.hit_text(id, position) else {
            return;
        };
        if let Some(selection) = &mut self.selection {
            selection.head = offset;
        }
    }

    pub(super) fn end_text_selection(&mut self) {
        self.selecting = false;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn selection_range_for_test(&self) -> Option<Range<usize>> {
        self.selection.map(MarkdownSelection::range)
    }

    pub(super) fn select_all_rendered(&mut self) {
        let Some(document) = &self.document else {
            return;
        };
        self.selection = Some(MarkdownSelection {
            anchor: 0,
            head: document.visible_text().len(),
        });
    }

    pub(super) fn copy_rendered_selection(&self, cx: &mut App) {
        let Some(selection) = self.selection else {
            return;
        };
        let range = selection.range();
        if range.is_empty() {
            return;
        }
        let Some(document) = &self.document else {
            return;
        };
        let Some(text) = document.visible_text().get(range) else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
    }
}

fn push_run(output: &mut Vec<TextRun>, run: &TextRun, len: usize, highlighted: bool, color: Hsla) {
    if len == 0 {
        return;
    }
    let mut part = run.clone();
    part.len = len;
    if highlighted {
        part.background_color = Some(color);
    }
    output.push(part);
}

/// 将全局可见文本选区投影回每个行内 run；run 分裂保留原样式。
///
/// run 与 segment 不要求一一对应：按 run 的累计局部偏移逐个查找覆盖它的
/// segment，代码块多 run 共享一个 segment 时也不会丢 run。
pub(super) fn highlight_selected_runs(
    runs: Vec<TextRun>,
    segments: &[LayoutSegment],
    selection: Option<MarkdownSelection>,
    color: Hsla,
) -> Vec<TextRun> {
    let Some(selection) = selection.map(MarkdownSelection::range) else {
        return runs;
    };
    let mut output = Vec::with_capacity(runs.len());
    let mut local_cursor = 0usize;
    for run in runs {
        let run_end = local_cursor + run.len;
        let mut cursor = local_cursor;
        while cursor < run_end {
            let Some(segment) = segments
                .iter()
                .find(|segment| segment.local.start <= cursor && cursor < segment.local.end)
            else {
                break;
            };
            let chunk_end = run_end.min(segment.local.end);
            let visible_start = segment.visible.start + (cursor - segment.local.start);
            let visible_end = visible_start + (chunk_end - cursor);
            let selected_start = selection.start.max(visible_start).min(visible_end);
            let selected_end = selection.end.min(visible_end).max(selected_start);
            let before = selected_start - visible_start;
            let after = selected_end - visible_start;
            push_run(&mut output, &run, before, false, color);
            push_run(&mut output, &run, after - before, true, color);
            push_run(&mut output, &run, chunk_end - cursor - after, false, color);
            cursor = chunk_end;
        }
        if cursor < run_end {
            // 没有 segment 覆盖的尾段保持原样，run 总长不被截断。
            push_run(&mut output, &run, run_end - cursor, false, color);
        }
        local_cursor = run_end;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(len: usize) -> TextRun {
        TextRun {
            len,
            font: gpui::Font::default(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn selection_splits_multi_run_code_through_one_segment() {
        let color = Hsla {
            h: 0.5,
            s: 0.5,
            l: 0.5,
            a: 1.0,
        };
        let runs = vec![run(2), run(1), run(5)];
        let segments = [LayoutSegment {
            local: 0..8,
            visible: 100..108,
        }];
        let output = highlight_selected_runs(
            runs,
            &segments,
            Some(MarkdownSelection {
                anchor: 102,
                head: 104,
            }),
            color,
        );
        assert_eq!(output.iter().map(|run| run.len).sum::<usize>(), 8);
        assert_eq!(
            output
                .iter()
                .filter(|run| run.background_color.is_some())
                .map(|run| run.len)
                .sum::<usize>(),
            2,
            "选中的两个字节必须以高亮 run 输出: {output:?}"
        );
    }

    fn selection_splits_runs_without_changing_visible_byte_ranges() {
        let color = Hsla {
            h: 0.5,
            s: 0.5,
            l: 0.5,
            a: 1.0,
        };
        let runs = highlight_selected_runs(
            vec![run(3), run(2)],
            &[
                LayoutSegment {
                    local: 0..3,
                    visible: 10..13,
                },
                LayoutSegment {
                    local: 3..5,
                    visible: 13..15,
                },
            ],
            Some(MarkdownSelection {
                anchor: 11,
                head: 15,
            }),
            color,
        );
        assert_eq!(
            runs.iter().map(|run| run.len).collect::<Vec<_>>(),
            [1, 2, 2]
        );
        assert_eq!(runs[0].background_color, None);
        assert_eq!(runs[1].background_color, Some(color));
        assert_eq!(runs[2].background_color, Some(color));
    }
}
