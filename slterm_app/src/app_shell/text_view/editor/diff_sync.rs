// 并排 Diff 的滚动、折叠区间与显示行过滤；只改显示瞬态，不改正文。

use std::ops::Range;

use gpui::{Bounds, Context, Hsla, Pixels, Window, fill, point, px, size};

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
        // 锚点不得超过当前正文行数；越界旧锚点夹到末尾并合并到同一占位块。
        let mut anchors: Vec<(usize, u32)> = Vec::new();
        for &(anchor, count) in placeholders.anchors() {
            let anchor = anchor.min(total_raw);
            match anchors.last_mut() {
                Some((last, last_count)) if *last == anchor => {
                    *last_count = last_count.saturating_add(count);
                }
                _ => anchors.push((anchor, count)),
            }
        }
        let mut blocks = Vec::with_capacity(anchors.len());
        let mut cumulative = 0usize;
        for (anchor, count) in anchors {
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

    pub(super) fn total_raw(&self) -> usize {
        self.total_raw
    }

    pub(super) fn hidden(&self) -> &[Range<usize>] {
        &self.hidden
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

    /// 占位投影与语法折叠互斥：唯一谓词同时约束隐藏行、标记与切换入口。
    pub(super) fn fold_enabled(&self) -> bool {
        self.diff_placeholders.is_empty()
    }

    pub(super) fn hidden_rows(&self) -> Vec<Range<usize>> {
        let Some(total) = self.raw_row_count() else {
            return Vec::new();
        };
        // Diff 占位投影与语法折叠互斥：对齐行只由 Diff 自身折叠，避免两侧行数漂移。
        let mut hidden = if self.fold_enabled() {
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
        if self.diff_placeholders == placeholders && self.diff_projection_matches_inputs() {
            return;
        }
        self.diff_placeholders = placeholders;
        self.rebuild_diff_projection();
        if let Some(rows) = self.display_row_count() {
            self.scroll_line = self.scroll_line.min(rows.saturating_sub(1));
        }
        cx.notify();
    }

    /// 投影输入（占位源字段之外的正文行数与折叠区间）是否仍与当前投影一致。
    fn diff_projection_matches_inputs(&self) -> bool {
        let total = self.text.len_lines(LineType::LF);
        if self.diff_placeholders.is_empty() || self.wrap {
            return self.diff_projection.is_none();
        }
        let hidden = self.diff_collapsed_rows(total);
        self.diff_projection.as_ref().is_some_and(|projection| {
            projection.total_raw() == total && projection.hidden() == hidden.as_slice()
        })
    }

    pub(super) fn rebuild_diff_projection(&mut self) {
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
        if self.diff_collapsed == ranges && self.diff_projection_matches_inputs() {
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

    /// 旧锚点超出当前正文行数时夹到文末，不得虚构越界逻辑行或产生中间空档。
    #[test]
    fn out_of_range_anchors_clamp_to_the_document_end() {
        let placeholders = DiffRowPlaceholders::new(vec![(5, 2)]);
        let projection = DiffRowProjection::new(&placeholders, 2, Vec::new());
        assert_eq!(projection.total_raw(), 2);
        assert_eq!(projection.total_visual(), 4);
        assert_eq!(projection.slot(0), Some(DiffVisualSlot::Line(0)));
        assert_eq!(projection.slot(1), Some(DiffVisualSlot::Line(1)));
        assert_eq!(projection.slot(2), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(3), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(4), None);
        assert_eq!(projection.visual_of_raw(2), None);

        let merged = DiffRowPlaceholders::new(vec![(1, 1), (5, 1)]);
        let projection = DiffRowProjection::new(&merged, 2, Vec::new());
        assert_eq!(projection.total_visual(), 4);
        assert_eq!(projection.slot(0), Some(DiffVisualSlot::Line(0)));
        assert_eq!(projection.slot(1), Some(DiffVisualSlot::Placeholder));
        assert_eq!(projection.slot(2), Some(DiffVisualSlot::Line(1)));
        assert_eq!(projection.slot(3), Some(DiffVisualSlot::Placeholder));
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

impl DocumentTextView {
    /// 固定 HEAD 视图的行标点击必须报告 Head 侧。
    pub(crate) fn set_diff_line_side(&mut self, side: super::super::DiffLineSide) {
        self.diff_line_side = side;
    }

    /// Diff 复合视图注入按侧行装饰；只影响绘制，不进入正文或持久状态。
    pub(crate) fn set_diff_decorations(
        &mut self,
        mut decorations: Vec<DiffLineDecoration>,
        cx: &mut Context<'_, Self>,
    ) {
        decorations.sort_by_key(|decoration| decoration.line);
        if *self.diff_decorations == decorations {
            return;
        }
        self.diff_decorations = Rc::new(decorations);
        cx.notify();
    }
}

/// 按侧行装饰：行背景、行号槽背景与词级行内差异共用同一投影。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    Added,
    Deleted,
    Modified,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiffLineDecoration {
    pub(crate) line: usize,
    pub(crate) kind: DiffLineKind,
    /// 修改行的词级字节区间；新增/删除行为空。
    pub(crate) inline: Vec<Range<usize>>,
}

/// 三层 Diff 背景的唯一着色快照；全部来自 EditorThemeTokens。
#[derive(Clone, Copy, Debug)]
pub(super) struct DiffPaintColors {
    row: [Hsla; 3],
    gutter: [Hsla; 3],
    inline: [Hsla; 3],
}

impl DiffPaintColors {
    pub(super) fn from_tokens(tokens: &crate::app_shell::editor_theme::EditorThemeTokens) -> Self {
        let color = |rgb| crate::gpui_terminal::colors::from_rgb8(rgb).into();
        Self {
            row: [
                color(tokens.diff_added_bg),
                color(tokens.diff_removed_bg),
                color(tokens.diff_modified_bg),
            ],
            gutter: [
                color(tokens.gutter_added_bg),
                color(tokens.gutter_removed_bg),
                color(tokens.gutter_modified_bg),
            ],
            inline: [
                color(tokens.diff_inline_added_bg),
                color(tokens.diff_inline_removed_bg),
                color(tokens.diff_inline_modified_bg),
            ],
        }
    }

    pub(super) fn row(&self, kind: DiffLineKind) -> Hsla {
        self.row[kind_index(kind)]
    }

    pub(super) fn gutter(&self, kind: DiffLineKind) -> Hsla {
        self.gutter[kind_index(kind)]
    }

    pub(super) fn inline(&self, kind: DiffLineKind) -> Hsla {
        self.inline[kind_index(kind)]
    }
}

fn kind_index(kind: DiffLineKind) -> usize {
    match kind {
        DiffLineKind::Added => 0,
        DiffLineKind::Deleted => 1,
        DiffLineKind::Modified => 2,
    }
}

/// 按逻辑行查装饰；行列表按行号排序，二分查找保证绘制成本有界。
pub(super) fn decoration_at(
    decorations: &[DiffLineDecoration],
    line: usize,
) -> Option<&DiffLineDecoration> {
    decorations
        .binary_search_by_key(&line, |decoration| decoration.line)
        .ok()
        .map(|index| &decorations[index])
}

/// Diff 三层背景的绘制层；测试探针按层记录真实提交。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffPaintLayer {
    Row,
    Gutter,
    Inline,
}

/// Diff 三层背景：行背景与行号槽整段着色，行内差异只覆盖词级区间。
pub(super) fn paint_diff_decorations(
    frame: &super::search::PaintFrame,
    bounds: Bounds<Pixels>,
    scroll_column: usize,
    map: &super::super::metrics::DisplayMap,
    window: &mut Window,
    record: &mut dyn FnMut(DiffPaintLayer),
) {
    let text_origin = frame.layout.bounds.origin;
    let cell_width = frame.layout.cell_width;
    let line_height = frame.layout.line_height;
    for painted in &frame.lines {
        let Some((_, line)) = &painted.line else {
            continue;
        };
        let Some(decoration) = decoration_at(frame.decorations.as_slice(), line.index()) else {
            continue;
        };
        let row_y = text_origin.y + line_height * painted.row as f32;
        let gutter_width = text_origin.x - bounds.origin.x;
        let quad = fill(
            Bounds {
                origin: point(bounds.origin.x, row_y),
                size: size(gutter_width.max(px(0.0)), line_height),
            },
            frame.diff_colors.gutter(decoration.kind),
        );
        record(DiffPaintLayer::Gutter);
        window.paint_quad(quad);
        let quad = fill(
            Bounds {
                origin: point(text_origin.x, row_y),
                size: size(bounds.size.width - gutter_width, line_height),
            },
            frame.diff_colors.row(decoration.kind),
        );
        record(DiffPaintLayer::Row);
        window.paint_quad(quad);
        if decoration.inline.is_empty() {
            continue;
        }
        let range = line.byte_range();
        let horizontal_start = if frame.wrap {
            line.display_start()
        } else {
            scroll_column
        };
        for inline in &decoration.inline {
            let start = inline.start.max(range.start);
            let end = inline.end.min(range.end);
            if start >= end {
                continue;
            }
            let (Some(x0), Some(x1)) = (
                map.column_at_from(line.text(), start - range.start, line.display_start()),
                map.column_at_from(line.text(), end - range.start, line.display_start()),
            ) else {
                continue;
            };
            let quad = fill(
                Bounds {
                    origin: point(
                        text_origin.x + cell_width * (x0 as f32 - horizontal_start as f32),
                        row_y,
                    ),
                    size: size(cell_width * (x1.saturating_sub(x0)) as f32, line_height),
                },
                frame.diff_colors.inline(decoration.kind),
            );
            record(DiffPaintLayer::Inline);
            window.paint_quad(quad);
        }
    }
}

impl DocumentTextView {
    /// 当前语法树在该逻辑行内的 span；行内模式着色与围栏代码共用 capture 语义。
    pub(crate) fn syntax_spans_for_line(&self, line: usize) -> Vec<(Range<usize>, String)> {
        let Some(syntax) = &self.syntax else {
            return Vec::new();
        };
        let lines = self.text.len_lines(LineType::LF);
        if line >= lines {
            return Vec::new();
        }
        let start = self.text.line_to_byte_idx(line, LineType::LF);
        let end = if line + 1 < lines {
            self.text.line_to_byte_idx(line + 1, LineType::LF)
        } else {
            self.text.len()
        };
        syntax
            .borrow()
            .highlight_line(&self.text, start..end, self.revision)
    }
}
