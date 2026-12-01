// 并排 Diff 的滚动、折叠区间与显示行过滤；只改显示瞬态，不改正文。

use std::ops::Range;

use gpui::Context;

use super::super::wrap::CaretAffinity;
use super::fold;
use super::*;

/// 占位锚点集合：在指定逻辑行前插入对侧独占的空白视觉行。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DiffRowPlaceholders {
    anchors: Vec<(usize, u32)>,
    total: usize,
}

impl DiffRowPlaceholders {
    pub(super) fn new(mut anchors: Vec<(usize, u32)>) -> Self {
        anchors.retain(|(_, count)| *count > 0);
        anchors.sort_by_key(|(anchor, _)| *anchor);
        let mut merged: Vec<(usize, u32)> = Vec::new();
        for (anchor, count) in anchors {
            match merged.last_mut() {
                Some((last, last_count)) if *last == anchor => {
                    *last_count = last_count.saturating_add(count);
                }
                _ => merged.push((anchor, count)),
            }
        }
        let total = merged
            .iter()
            .map(|(_, count)| *count as usize)
            .fold(0usize, usize::saturating_add);
        Self {
            anchors: merged,
            total,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.total == 0
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn total(&self) -> usize {
        self.total
    }

    fn anchors(&self) -> &[(usize, u32)] {
        &self.anchors
    }
}

/// [0, raw) 内未被折叠隐藏的行数；与 `fold::visible_row_count` 同语义。
fn visible_before_raw(raw: usize, hidden: &[Range<usize>]) -> usize {
    let mut hidden_rows = 0usize;
    for range in hidden {
        if range.start >= raw {
            break;
        }
        hidden_rows += range.end.min(raw).saturating_sub(range.start);
    }
    raw.saturating_sub(hidden_rows)
}

/// 视觉行槽：空白占位或真实逻辑行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffVisualSlot {
    Placeholder,
    Line(usize),
}

/// 一次构建的视觉行索引；占位锚点或折叠区间变化时重建。
#[derive(Clone, Debug)]
pub(super) struct DiffRowProjection {
    /// (占位块起始视觉行, 占位行数, 锚点逻辑行)。
    blocks: Vec<(usize, u32, usize)>,
    hidden: Vec<Range<usize>>,
    total_raw: usize,
    total_visual: usize,
}

impl DiffRowProjection {
    pub(super) fn new(
        placeholders: &DiffRowPlaceholders,
        total_raw: usize,
        hidden: Vec<Range<usize>>,
    ) -> Self {
        let mut blocks = Vec::with_capacity(placeholders.anchors().len());
        let mut cumulative = 0usize;
        for &(anchor, count) in placeholders.anchors() {
            let base = visible_before_raw(anchor, &hidden) + cumulative;
            blocks.push((base, count, anchor));
            cumulative += count as usize;
        }
        let total_visual = visible_before_raw(total_raw, &hidden) + cumulative;
        Self {
            blocks,
            hidden,
            total_raw,
            total_visual,
        }
    }

    pub(super) fn total_visual(&self) -> usize {
        self.total_visual
    }

    /// 视觉行反查：占位行或真实逻辑行；越过末尾返回 None。
    pub(super) fn slot(&self, visual: usize) -> Option<DiffVisualSlot> {
        if visual >= self.total_visual {
            return None;
        }
        let segment = self.blocks.partition_point(|(base, _, _)| *base <= visual);
        if segment > 0 {
            let (base, count, _) = self.blocks[segment - 1];
            if visual < base + count as usize {
                return Some(DiffVisualSlot::Placeholder);
            }
        }
        let shift = self.blocks[..segment]
            .iter()
            .map(|(_, count, _)| *count as usize)
            .sum::<usize>();
        let raw = fold::raw_row(visual.saturating_sub(shift), &self.hidden)?;
        (raw < self.total_raw).then_some(DiffVisualSlot::Line(raw))
    }

    /// 逻辑行到视觉行：折叠隐藏返回 None。
    pub(super) fn visual_of_raw(&self, raw: usize) -> Option<usize> {
        if raw >= self.total_raw {
            return None;
        }
        let visible = fold::visible_row(raw, &self.hidden)?;
        // 锚点等于该行时占位行位于该行之前。
        let index = self.blocks.partition_point(|(_, _, anchor)| *anchor <= raw);
        let shift = self.blocks[..index]
            .iter()
            .map(|(_, count, _)| *count as usize)
            .sum::<usize>();
        Some(visible + shift)
    }
}

impl DocumentTextView {
    /// 并排 Diff 的对侧滚动：只改视口，不回写本视图持久状态。
    pub(crate) fn set_scroll_line_from_peer(&mut self, line: usize, cx: &mut Context<'_, Self>) {
        let clamped = line.min(self.display_row_count().unwrap_or(line).saturating_sub(1));
        if self.scroll_line != clamped {
            self.scroll_line = clamped;
            cx.notify();
        }
    }

    /// 测试与同步入口共用同一滚动行语义。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn scroll_to_line_for_test(&mut self, line: usize, cx: &mut Context<'_, Self>) {
        let previous = self.scroll_line;
        self.scroll_line = line.min(self.display_row_count().unwrap_or(line).saturating_sub(1));
        if self.scroll_line != previous {
            cx.emit(DocumentTextEvent::Scrolled(self.scroll_line));
        }
        cx.notify();
    }

    /// 折叠后的原始行总数：非换行即逻辑行，换行为折行显示行。
    pub(super) fn raw_row_count(&self) -> Option<usize> {
        if self.wrap {
            self.wrap_index
                .borrow()
                .as_ref()
                .map(|index| index.display_row_count())
        } else {
            Some(self.text.len_lines(LineType::LF))
        }
    }

    pub(super) fn hidden_rows(&self) -> Vec<Range<usize>> {
        let Some(total) = self.raw_row_count() else {
            return Vec::new();
        };
        // Diff 占位投影与语法折叠互斥：对齐行只由 Diff 自身折叠，避免两侧行数漂移。
        let mut hidden = if self.diff_placeholders.is_empty() {
            self.fold_state.hidden_ranges(
                self.wrap,
                self.wrap_index.borrow().as_ref(),
                &self.text,
                total,
            )
        } else {
            Vec::new()
        };
        // Diff 折叠区间以原始行表示；软换行下与语法折叠共用显示行过滤。
        hidden.extend(self.diff_collapsed_rows(total));
        hidden.sort_by_key(|range| range.start);
        fold::merge_ranges(hidden)
    }

    /// Diff 折叠区间到当前行坐标（软换行换算为显示行）；与投影共用同一事实。
    fn diff_collapsed_rows(&self, total: usize) -> Vec<Range<usize>> {
        let mut rows = self
            .diff_collapsed
            .iter()
            .filter_map(|range| {
                if self.wrap {
                    let index = self.wrap_index.borrow();
                    let index = index.as_ref()?;
                    let byte = (range.start < total)
                        .then(|| self.text.line_to_byte_idx(range.start, LineType::LF))?;
                    let first = index
                        .position_with_affinity(byte, CaretAffinity::AfterWrap)
                        .map(|position| position.row)?;
                    let end_byte = (range.end < total)
                        .then(|| self.text.line_to_byte_idx(range.end, LineType::LF));
                    let end = end_byte
                        .and_then(|byte| {
                            index
                                .position_with_affinity(byte, CaretAffinity::AfterWrap)
                                .map(|position| position.row)
                        })
                        .unwrap_or(total);
                    Some(first.min(total)..end.min(total))
                } else {
                    Some(range.start.min(total)..range.end.min(total))
                }
            })
            .filter(|range| range.start < range.end)
            .collect::<Vec<_>>();
        rows.sort_by_key(|range| range.start);
        fold::merge_ranges(rows)
    }

    /// 可见显示行数（折叠隐藏的行不计入）；Diff 占位行计入。
    pub(super) fn display_row_count(&self) -> Option<usize> {
        if let Some(projection) = &self.diff_projection {
            return Some(projection.total_visual());
        }
        let raw = self.raw_row_count()?;
        Some(fold::visible_row_count(raw, &self.hidden_rows()))
    }

    /// 视觉行 → 逻辑行；占位行与折叠隐藏返回 None。
    pub(super) fn raw_row_of_visible(&self, visible: usize) -> Option<usize> {
        if let Some(projection) = &self.diff_projection {
            return match projection.slot(visible)? {
                DiffVisualSlot::Line(raw) => Some(raw),
                DiffVisualSlot::Placeholder => None,
            };
        }
        let raw = fold::raw_row(visible, &self.hidden_rows())?;
        (raw < self.raw_row_count()?).then_some(raw)
    }

    /// 逻辑行 → 视觉行；折叠隐藏返回 None。
    pub(super) fn visual_row_of_raw(&self, raw: usize) -> Option<usize> {
        if let Some(projection) = &self.diff_projection {
            return projection.visual_of_raw(raw);
        }
        fold::visible_row(raw, &self.hidden_rows())
    }

    /// Diff 复合视图注入对侧独占行：锚点是在其前插入空行的逻辑行。
    pub(crate) fn set_diff_placeholders(
        &mut self,
        anchors: Vec<(usize, u32)>,
        cx: &mut Context<'_, Self>,
    ) {
        let placeholders = DiffRowPlaceholders::new(anchors);
        if self.diff_placeholders == placeholders {
            return;
        }
        self.diff_placeholders = placeholders;
        self.rebuild_diff_projection();
        if let Some(rows) = self.display_row_count() {
            self.scroll_line = self.scroll_line.min(rows.saturating_sub(1));
        }
        cx.notify();
    }

    fn rebuild_diff_projection(&mut self) {
        if self.diff_placeholders.is_empty() || self.wrap {
            self.diff_projection = None;
            return;
        }
        let total = self.text.len_lines(LineType::LF);
        let hidden = self.diff_collapsed_rows(total);
        self.diff_projection = Some(Rc::new(DiffRowProjection::new(
            &self.diff_placeholders,
            total,
            hidden,
        )));
    }

    /// Diff 两侧强制不换行；锁定后隐藏换行按钮并回落单行布局。
    pub(crate) fn lock_wrap(&mut self, cx: &mut Context<'_, Self>) {
        self.wrap_locked = true;
        if self.wrap {
            self.set_wrap(false, cx);
            self.rebuild_diff_projection();
        }
    }

    /// Diff 复合视图设置未变更区域折叠区间；只影响显示，不改正文。
    pub(crate) fn set_diff_collapsed_ranges(
        &mut self,
        ranges: Vec<Range<usize>>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.diff_collapsed == ranges {
            return;
        }
        self.diff_collapsed = ranges;
        self.rebuild_diff_projection();
        if let Some(rows) = self.display_row_count() {
            self.scroll_line = self.scroll_line.min(rows.saturating_sub(1));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod diff_rows_tests {
    use super::{DiffRowPlaceholders, DiffRowProjection, DiffVisualSlot};

    /// 占位行插入后真实行顺移，正反查必须一致。
    #[test]
    fn placeholders_shift_visual_rows_and_invert_consistently() {
        let placeholders = DiffRowPlaceholders::new(vec![(2, 2), (5, 1)]);
        let projection = DiffRowProjection::new(&placeholders, 7, Vec::new());
        assert_eq!(projection.total_visual(), 10);
        for (visual, expected) in [
            (0, DiffVisualSlot::Line(0)),
            (1, DiffVisualSlot::Line(1)),
            (2, DiffVisualSlot::Placeholder),
            (3, DiffVisualSlot::Placeholder),
            (4, DiffVisualSlot::Line(2)),
            (5, DiffVisualSlot::Line(3)),
            (6, DiffVisualSlot::Line(4)),
            (7, DiffVisualSlot::Placeholder),
            (8, DiffVisualSlot::Line(5)),
            (9, DiffVisualSlot::Line(6)),
        ] {
            assert_eq!(projection.slot(visual), Some(expected), "视觉行 {visual}");
        }
        assert_eq!(projection.slot(10), None);
        for raw in 0..7 {
            let visual = projection
                .visual_of_raw(raw)
                .unwrap_or_else(|| panic!("逻辑行 {raw} 必须可见"));
            assert_eq!(
                projection.slot(visual),
                Some(DiffVisualSlot::Line(raw)),
                "逻辑行 {raw} 反查不一致"
            );
        }
    }

    /// 折叠隐藏与占位插入共用同一组合：隐藏行不占视觉行。
    #[test]
    fn placeholders_compose_with_hidden_ranges() {
        let placeholders = DiffRowPlaceholders::new(vec![(5, 1)]);
        let projection = DiffRowProjection::new(&placeholders, 7, std::iter::once(3..5).collect());
        assert_eq!(projection.total_visual(), 6);
        assert_eq!(projection.visual_of_raw(3), None, "折叠行不得映射");
        assert_eq!(projection.slot(0), Some(DiffVisualSlot::Line(0)));
        assert_eq!(projection.slot(2), Some(DiffVisualSlot::Line(2)));
        assert_eq!(projection.slot(3), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(4), Some(DiffVisualSlot::Line(5)));
        assert_eq!(projection.slot(5), Some(DiffVisualSlot::Line(6)));
        assert_eq!(projection.visual_of_raw(5), Some(4));
    }

    /// 文末锚点在最后一行之后追加占位，不产生越界逻辑行。
    #[test]
    fn anchor_at_end_appends_trailing_placeholders() {
        let placeholders = DiffRowPlaceholders::new(vec![(3, 2)]);
        let projection = DiffRowProjection::new(&placeholders, 3, Vec::new());
        assert_eq!(projection.total_visual(), 5);
        assert_eq!(projection.slot(2), Some(DiffVisualSlot::Line(2)));
        assert_eq!(projection.slot(3), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(4), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(5), None, "越过末尾不得虚构逻辑行");
        assert_eq!(projection.visual_of_raw(3), None);
    }

    /// 无占位时与普通折叠投影逐行一致。
    #[test]
    fn empty_placeholders_keep_plain_projection() {
        let placeholders = DiffRowPlaceholders::default();
        assert!(placeholders.is_empty());
        let projection = DiffRowProjection::new(&placeholders, 4, std::iter::once(1..2).collect());
        assert_eq!(projection.total_visual(), 3);
        assert_eq!(projection.slot(0), Some(DiffVisualSlot::Line(0)));
        assert_eq!(projection.slot(1), Some(DiffVisualSlot::Line(2)));
        assert_eq!(projection.slot(2), Some(DiffVisualSlot::Line(3)));
        assert_eq!(projection.visual_of_raw(2), Some(1));
    }
}
