//! DocumentTextView 的测试探针：只在虚拟窗口构建中编译，不进入生产接口。

use std::ops::Range;

use gpui::Context;
use slterm_document::DocumentId;

use super::*;

impl DocumentTextView {
    pub(crate) fn wrap_enabled_for_test(&self) -> bool {
        self.wrap
    }

    pub(crate) fn mouse_anchor_for_test(&self) -> Option<usize> {
        self.mouse_anchor
    }

    pub(crate) fn painted_lines_for_test(&self) -> Vec<String> {
        self.painted_lines.borrow().clone()
    }

    pub(crate) fn painted_fold_markers_for_test(&self) -> Vec<(usize, bool)> {
        self.painted_fold_markers.borrow().clone()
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
}
