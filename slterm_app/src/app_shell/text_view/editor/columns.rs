//! 编辑器按逻辑行查询显示列与可见窗口；长行优先使用稀疏检查点索引。

use std::ops::Range;

use super::super::metrics::DisplayMap;
use super::super::source::{RopeTextSource, VisibleLine};
use super::DocumentTextView;

impl DocumentTextView {
    pub(super) fn visible_line_window_indexed(
        &self,
        line: usize,
        columns: Range<usize>,
    ) -> Option<VisibleLine> {
        let map = DisplayMap::new(4);
        let columns_index = self.display_index.borrow();
        let index = columns_index
            .as_ref()
            .filter(|index| index.matches(self.text_state));
        RopeTextSource::new_with_columns(&self.text, map, index)
            .visible_line_windows(line..line + 1, columns)
            .into_iter()
            .next()
    }

    pub(super) fn column_at_rope_indexed(
        &self,
        line: usize,
        range: Range<usize>,
        local_byte: usize,
    ) -> Option<usize> {
        let map = DisplayMap::new(4);
        let content = self.text.slice(range);
        let columns_index = self.display_index.borrow();
        match columns_index
            .as_ref()
            .filter(|index| index.matches(self.text_state))
        {
            Some(index) => index.column_at_rope(line, content, local_byte, &map),
            None => map.column_at_rope(content, local_byte),
        }
    }
}
