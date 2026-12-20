//! 非折行长行的稀疏显示列检查点；前台窗口截取与列换算只续扫一个检查点窗口。

use std::ops::Range;

use ropey::{LineType, Rope, RopeSlice};
use slterm_document::TextStateId;

use super::metrics::DisplayMap;

const CHECKPOINT_STRIDE: usize = 64;
/// 短行前台可一次扫完；只有超过该阈值的长行进入后台检查点索引。
const LONG_LINE_CHECKPOINT_BYTES: usize = 1024;

pub(super) struct DisplayColumnIndex {
    text_state: TextStateId,
    /// 仅保存长行：(逻辑行号, 稀疏检查点 (行内字节, 显示列))。
    lines: Vec<(usize, Vec<(usize, usize)>)>,
}

impl DisplayColumnIndex {
    pub(super) fn new(text: &Rope, text_state: TextStateId) -> Self {
        let map = DisplayMap::new(4);
        let mut lines = Vec::new();
        for index in 0..text.len_lines(LineType::LF) {
            let content = line_content(text, index);
            if content.len() <= LONG_LINE_CHECKPOINT_BYTES {
                continue;
            }
            let mut checkpoints = Vec::new();
            let mut graphemes = 0usize;
            map.visit_graphemes_from(content, 0, 0, |range, column, _width| {
                if graphemes.is_multiple_of(CHECKPOINT_STRIDE) {
                    checkpoints.push((range.start, column));
                }
                graphemes += 1;
                true
            });
            if checkpoints.len() > 1 {
                lines.push((index, checkpoints));
            }
        }
        Self { text_state, lines }
    }

    pub(super) fn matches(&self, text_state: TextStateId) -> bool {
        self.text_state == text_state
    }

    fn checkpoints(&self, line: usize) -> Option<&[(usize, usize)]> {
        let position = self
            .lines
            .binary_search_by_key(&line, |(index, _)| *index)
            .ok()?;
        Some(&self.lines[position].1)
    }

    /// 从距离目标列最近的检查点开始截取可见窗口。
    pub(super) fn visible_window(
        &self,
        line: usize,
        content: RopeSlice<'_>,
        columns: Range<usize>,
        map: &DisplayMap,
    ) -> (Range<usize>, usize) {
        let Some(checkpoints) = self.checkpoints(line) else {
            return map.visible_window(content, columns);
        };
        if columns.start >= columns.end || content.len() == 0 {
            return (0..0, 0);
        }
        let index = checkpoints
            .partition_point(|(_, column)| *column <= columns.start)
            .saturating_sub(1);
        let (start_byte, start_column) = checkpoints[index];
        if start_byte > content.len() {
            return map.visible_window(content, columns);
        }
        map.visible_window_from(content, columns, start_byte, start_column)
    }

    /// 从距离目标字节最近的检查点开始换算显示列。
    pub(super) fn column_at_rope(
        &self,
        line: usize,
        content: RopeSlice<'_>,
        byte: usize,
        map: &DisplayMap,
    ) -> Option<usize> {
        let Some(checkpoints) = self.checkpoints(line) else {
            return map.column_at_rope(content, byte);
        };
        let index = checkpoints
            .partition_point(|(start, _)| *start <= byte)
            .checked_sub(1)?;
        let (start_byte, start_column) = checkpoints[index];
        if start_byte > content.len() {
            return map.column_at_rope(content, byte);
        }
        map.column_at_rope_from_with(content, byte, start_byte, start_column)
    }

    #[cfg(test)]
    fn checkpoint_count_for_test(&self) -> usize {
        self.lines
            .iter()
            .map(|(_, checkpoints)| checkpoints.len())
            .sum()
    }
}

/// 只有进入可视区间的长行才需要启动后台检查点索引，短行回退扫描有常数上界。
pub(super) fn line_needs_display_index(text: &Rope, line: usize) -> bool {
    line_content(text, line).len() > LONG_LINE_CHECKPOINT_BYTES
}

fn line_content(text: &Rope, index: usize) -> RopeSlice<'_> {
    let line = text.line(index, LineType::LF);
    let start = text.line_to_byte_idx(index, LineType::LF);
    let mut len = line.len();
    if len > 0 && line.byte(len - 1) == b'\n' {
        len -= 1;
    }
    if len > 0 && line.byte(len - 1) == b'\r' {
        len -= 1;
    }
    text.slice(start..start + len)
}

#[cfg(test)]
mod tests {
    use ropey::Rope;
    use slterm_document::TextStateId;

    use super::super::metrics::{DisplayMap, grapheme_scan_steps, reset_grapheme_scan_steps};
    use super::{CHECKPOINT_STRIDE, DisplayColumnIndex};

    fn state() -> TextStateId {
        TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap()
    }

    #[test]
    fn long_line_visible_window_scans_only_one_checkpoint_window() {
        let text = Rope::from_str(&"a".repeat(200_000));
        let index = DisplayColumnIndex::new(&text, state());
        assert!(index.checkpoint_count_for_test() > 1);
        let map = DisplayMap::new(4);
        let content = text.slice(..);
        reset_grapheme_scan_steps();
        let (range, start) = index.visible_window(0, content, 50_000..50_010, &map);
        assert_eq!(start, 50_000);
        assert_eq!(range, 50_000..50_010);
        assert!(
            grapheme_scan_steps() <= CHECKPOINT_STRIDE + 10,
            "只允许扫描一个检查点窗口，实际 {}",
            grapheme_scan_steps()
        );

        reset_grapheme_scan_steps();
        assert_eq!(
            index.column_at_rope(0, content, 123_456, &map),
            Some(123_456)
        );
        assert!(grapheme_scan_steps() <= CHECKPOINT_STRIDE);
    }

    #[test]
    fn long_unicode_line_matches_full_scan_and_stays_bounded() {
        let source = "e\u{301}中\u{1f600}".repeat(40_000);
        let text = Rope::from_str(&source);
        let index = DisplayColumnIndex::new(&text, state());
        let map = DisplayMap::new(4);
        let content = text.slice(..);
        for columns in [0..5, 20_000..20_012, 39_995..40_010, 100_000..100_008] {
            let expected = map.visible_window(content, columns.clone());
            reset_grapheme_scan_steps();
            let actual = index.visible_window(0, content, columns.clone(), &map);
            assert_eq!(actual, expected, "窗口 {columns:?}");
            assert!(
                grapheme_scan_steps() <= CHECKPOINT_STRIDE + 8,
                "窗口 {columns:?} 扫描步数 {}",
                grapheme_scan_steps()
            );
            for byte in [expected.0.start, expected.0.end] {
                let expected_column = map.column_at_rope(content, byte);
                let actual_column = index.column_at_rope(0, content, byte, &map);
                assert_eq!(actual_column, expected_column, "字节 {byte}");
            }
        }
    }
}
