//! 光标导航与换行插入：翻页、按词、文档边界、行选择与自动缩进。

use std::ops::Range;

use gpui::Context;
use gpui_component::RopeExt as _;
use ropey::LineType;
use slterm_document::MergePolicy;

use super::super::metrics::{
    DisplayMap, rope_next_grapheme_boundary, rope_previous_grapheme_boundary,
};
use super::super::source::RopeTextSource;
use super::super::wrap::DisplayPosition;
use super::DocumentTextView;
use super::fold;

impl DocumentTextView {
    pub(super) fn insert_newline(&mut self, cx: &mut Context<'_, Self>) {
        // 补全弹层打开时 Enter 接受候选，不插入换行。
        if self.accept_completion(cx) {
            return;
        }
        if self.read_only || self.marked_range.is_some() {
            return;
        }
        let range = self.selection.range();
        let insertion = self.newline_insertion(range.start);
        // 一次回车恰好一个撤销组；自动缩进与换行同一事务提交。
        self.replace_normalized(
            range,
            &insertion,
            None,
            false,
            Some(MergePolicy::Disallowed),
            cx,
        );
    }

    /// 回车插入串：复制当前行前导空白，开括号后增加一级缩进。
    pub(super) fn newline_insertion(&self, at: usize) -> String {
        let line = self.logical_line_of_byte(at.min(self.text.len()));
        let line_start = self.text.line_to_byte_idx(line, LineType::LF);
        let line_end = self
            .text
            .line_to_byte_idx(line + 1, LineType::LF)
            .min(self.text.len());
        let mut indent = String::new();
        let mut cursor = line_start;
        while cursor < line_end {
            match self.text.byte(cursor) {
                b' ' => {
                    indent.push(' ');
                    cursor += 1;
                }
                b'\t' => {
                    indent.push('\t');
                    cursor += 1;
                }
                _ => break,
            }
        }
        let mut previous = at;
        while previous > line_start && matches!(self.text.byte(previous - 1), b' ' | b'\t') {
            previous -= 1;
        }
        let extra =
            previous > line_start && matches!(self.text.byte(previous - 1), b'{' | b'(' | b'[');
        let mut insertion = String::from("\n");
        insertion.push_str(&indent);
        if extra {
            insertion.push_str("    ");
        }
        insertion
    }

    /// 翻页移动：按当前可见行数重复垂直移动，保留换行与折叠语义。
    pub(super) fn move_page(&mut self, down: bool, select: bool, cx: &mut Context<'_, Self>) {
        let page = self
            .metrics()
            .map(|metrics| {
                (metrics.bounds.size.height / metrics.line_height)
                    .floor()
                    .max(1.0) as usize
            })
            .unwrap_or(20)
            .max(1);
        for _ in 0..page {
            self.move_vertical(down, select, cx);
        }
    }

    /// 按词移动：跳过非词边界后落到相邻词的首/尾。
    pub(super) fn move_word(&mut self, left: bool, select: bool, cx: &mut Context<'_, Self>) {
        let mut position = self.selection.head.min(self.text.len());
        if left {
            loop {
                let Some(previous) = rope_previous_grapheme_boundary(&self.text, position) else {
                    position = 0;
                    break;
                };
                position = previous;
                if let Some(range) = self.text.word_range(position) {
                    position = range.start;
                    break;
                }
            }
        } else {
            loop {
                if let Some(range) = self.text.word_range(position) {
                    position = range.end;
                    break;
                }
                let Some(next) = rope_next_grapheme_boundary(&self.text, position) else {
                    position = self.text.len();
                    break;
                };
                position = next;
            }
        }
        self.move_to(position, select, cx);
    }

    /// 文档级边界：Ctrl+Home/End 与 Shift 扩选共用。
    pub(super) fn move_document_boundary(
        &mut self,
        end: bool,
        select: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let position = if end { self.text.len() } else { 0 };
        self.move_to(position, select, cx);
    }

    /// 多击选择范围：双击取词、三击取行（不含行尾换行）。
    pub(super) fn click_selection_range(
        &self,
        position: usize,
        click_count: usize,
    ) -> Option<Range<usize>> {
        match click_count {
            2 => self.text.word_range(position),
            3 => {
                let line = self.logical_line_of_byte(position.min(self.text.len()));
                let start = self.text.line_to_byte_idx(line, LineType::LF);
                let end = self
                    .text
                    .line_to_byte_idx(line + 1, LineType::LF)
                    .min(self.text.len());
                // 行范围不含行尾换行，避免三击后粘贴带入额外换行。
                let mut end = end;
                while end > start && matches!(self.text.byte(end - 1), b'\n' | b'\r') {
                    end -= 1;
                }
                Some(start..end)
            }
            _ => None,
        }
    }

    pub(super) fn move_vertical(&mut self, down: bool, select: bool, cx: &mut Context<'_, Self>) {
        if self.marked_range.is_some() {
            return;
        }
        // 补全弹层打开时上下键只导航候选。
        if self.completion.is_some() {
            if self.move_completion(down) {
                cx.notify();
            }
            return;
        }
        let hidden = self.hidden_rows();
        if self.wrap {
            let Some(current) = self.wrap_position(self.selection.head) else {
                return;
            };
            let Some(total_raw) = self.raw_row_count() else {
                return;
            };
            let target_raw = if down {
                fold::next_visible_raw(current.row, &hidden)
            } else {
                fold::previous_visible_raw(current.row, &hidden)
            };
            let Some(target_raw) = target_raw.filter(|row| *row < total_raw) else {
                return;
            };
            if fold::visible_row(target_raw, &hidden).is_none() {
                return;
            }
            let preferred = self.preferred_column.unwrap_or(current.column);
            let target = self.wrap_index.borrow().as_ref().and_then(|index| {
                index.byte_at_with_affinity(DisplayPosition {
                    row: target_raw,
                    column: preferred,
                })
            });
            let Some(target) = target else {
                return;
            };
            self.move_to_affined(target.byte, target.affinity, select, cx);
            self.preferred_column = Some(preferred);
            return;
        }
        let map = DisplayMap::new(4);
        let source = RopeTextSource::new(&self.text, map);
        let row = self.logical_line_of_byte(self.selection.head);
        let total_raw = self.text.len_lines(LineType::LF);
        let target_row = if down {
            fold::next_visible_raw(row, &hidden)
        } else {
            fold::previous_visible_raw(row, &hidden)
        };
        let Some(target_row) = target_row.filter(|row| *row < total_raw) else {
            return;
        };
        if fold::visible_row(target_row, &hidden).is_none() {
            return;
        }
        let Some(current_range) = source.line_byte_range(row) else {
            return;
        };
        let current_column = self.column_at_rope_indexed(
            row,
            current_range,
            self.selection.head - self.text.line_to_byte_idx(row, LineType::LF),
        );
        let preferred = match (self.preferred_column, current_column) {
            (Some(column), _) => column,
            (None, Some(column)) => column,
            (None, None) => return,
        };
        let Some(line) = self.visible_line_window_indexed(target_row, 0..preferred + 1) else {
            return;
        };
        let Some(local) = map.byte_at_column(line.text(), preferred) else {
            return;
        };
        let target = line.byte_range().start + local;
        self.move_to(target, select, cx);
        self.preferred_column = Some(preferred);
    }
}
