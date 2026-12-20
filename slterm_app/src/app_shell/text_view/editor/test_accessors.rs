//! DocumentTextView 的测试探针：只在虚拟窗口构建中编译，不进入生产接口。

use std::ops::Range;

use gpui::Context;
use slterm_document::{DocumentId, LanguageId};

use super::*;

impl DocumentTextView {
    pub(crate) fn language_state_for_test(&self) -> (Option<LanguageId>, LanguageId) {
        (
            self.language_override,
            self.language_override.unwrap_or(self.automatic_language),
        )
    }

    pub(crate) fn syntax_is_current_for_test(&self) -> bool {
        self.syntax.as_ref().is_some_and(|syntax| {
            let syntax = syntax.borrow();
            syntax.revision_for_test() == self.revision && syntax.is_resolved()
        })
    }

    pub(crate) fn wrap_enabled_for_test(&self) -> bool {
        self.wrap
    }

    pub(crate) fn wrap_reveal_flags_for_test(&self) -> (Option<usize>, bool) {
        (self.wrap_reveal_line, self.wrap_reveal_cursor)
    }

    pub(crate) fn mouse_anchor_for_test(&self) -> Option<usize> {
        self.mouse_anchor
    }

    pub(crate) fn metadata_for_test(&self) -> (bool, bool, bool, slterm_document::TextEncoding) {
        (
            self.read_only,
            self.manual_read_only,
            self.inherently_read_only,
            self.encoding.clone(),
        )
    }

    pub(crate) fn reset_bracket_scan_count_for_test() {
        brackets::reset_scan_count_for_test();
    }

    pub(crate) fn take_bracket_scan_count_for_test() -> usize {
        brackets::take_scan_count_for_test()
    }

    pub(crate) fn wrap_locked_for_test(&self) -> bool {
        self.wrap_locked
    }

    pub(crate) fn painted_lines_for_test(&self) -> Vec<String> {
        self.painted_lines.borrow().clone()
    }

    pub(crate) fn visual_row_count_for_test(&self) -> Option<usize> {
        self.display_row_count()
    }

    pub(crate) fn placeholder_row_count_for_test(&self) -> usize {
        self.diff_placeholders.total()
    }

    pub(crate) fn visual_row_of_raw_for_test(&self, raw: usize) -> Option<usize> {
        self.visual_row_of_raw(raw)
    }

    pub(crate) fn painted_cursors_for_test(&self) -> Vec<(usize, usize)> {
        self.painted_cursors.borrow().clone()
    }

    pub(crate) fn painted_line_numbers_for_test(&self) -> Vec<(usize, usize)> {
        self.painted_line_numbers.borrow().clone()
    }

    pub(crate) fn painted_fold_markers_for_test(&self) -> Vec<(usize, bool)> {
        self.painted_fold_markers.borrow().clone()
    }

    pub(crate) fn painted_current_line_for_test(&self) -> Option<usize> {
        *self.painted_current_line.borrow()
    }

    pub(crate) fn painted_brackets_for_test(&self) -> Vec<usize> {
        self.painted_brackets.borrow().clone()
    }

    /// 任一行渲染出多个着色 run，才证明语法 span 真实进入绘制。
    pub(crate) fn painted_syntax_multicolor_for_test(&self) -> bool {
        self.painted_syntax
            .borrow()
            .iter()
            .any(|(_, runs)| runs.len() > 1)
    }

    pub(crate) fn layout_cache_stats_for_test(&self) -> (usize, usize) {
        self.layout_cache.borrow().stats()
    }

    pub(crate) fn bracket_pair_for_test(&self) -> Option<(usize, usize)> {
        brackets::matching_bracket(&self.text, self.selection.head)
    }

    pub(crate) fn set_line_numbers_for_test(&mut self, enabled: bool) {
        self.line_numbers = enabled;
    }

    pub(crate) fn refresh_folds_for_test(&mut self) {
        self.refresh_fold_regions();
    }

    pub(crate) fn toggle_fold_for_test(&mut self, line: usize, cx: &mut Context<'_, Self>) {
        self.toggle_fold_at_line(line, cx);
    }

    pub(crate) fn fold_state_for_test(&self) -> (Vec<(usize, usize)>, Vec<usize>) {
        (
            self.fold_state
                .regions()
                .iter()
                .map(|region| (region.start_line, region.end_line))
                .collect(),
            self.fold_state.folded_starts().iter().copied().collect(),
        )
    }

    pub(crate) fn hidden_row_count_for_test(&self) -> usize {
        self.hidden_rows().iter().map(Range::len).sum()
    }

    pub(crate) fn set_scroll_for_test(&mut self, line: usize, column: usize) {
        self.scroll_line = line;
        self.scroll_column = column;
        self.persist_view_state();
    }

    pub(crate) fn scroll_state_for_test(&self) -> (usize, usize, DocumentId, Range<usize>) {
        (
            self.scroll_line,
            self.scroll_column,
            self.document_id,
            self.selection.range(),
        )
    }

    pub(crate) fn content_mask_width_for_test(&self) -> Option<f32> {
        self.painted_content_mask
            .borrow()
            .as_ref()
            .map(|mask| f32::from(mask.bounds.size.width))
    }

    pub(crate) fn git_marks_for_test(&self) -> Vec<(usize, GitMarkKind)> {
        self.git_marks
            .iter()
            .map(|mark| (mark.line, mark.kind))
            .collect()
    }

    pub(crate) fn input_text_for_test(&self) -> String {
        self.text.to_string()
    }

    pub(crate) fn diff_decorations_for_test(
        &self,
    ) -> Vec<(usize, DiffLineKind, Vec<Range<usize>>)> {
        self.diff_decorations
            .iter()
            .map(|decoration| (decoration.line, decoration.kind, decoration.inline.clone()))
            .collect()
    }
}
