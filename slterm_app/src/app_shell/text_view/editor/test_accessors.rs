//! DocumentTextView 的测试探针：只在虚拟窗口构建中编译，不进入生产接口。

use std::ops::Range;

use gpui::Context;
use slterm_document::DocumentId;

use super::*;

impl DocumentTextView {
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

    pub(crate) fn painted_lines_for_test(&self) -> Vec<String> {
        self.painted_lines.borrow().clone()
    }

    pub(crate) fn visual_row_count_for_test(&self) -> Option<usize> {
        self.display_row_count()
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

    pub(crate) fn painted_brackets_for_test(&self) -> Vec<usize> {
        self.painted_brackets.borrow().clone()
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
