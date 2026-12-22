//! 选区来源与瞬态清理的统一入口；防止拖拽锚点、补全与组合状态跨来源残留。

use gpui::{Context, MouseDownEvent, px};

use super::super::metrics::rope_is_grapheme_boundary;
use super::super::pane;
use super::super::source::TextSelection;
use super::{DocumentTextView, brackets};

impl DocumentTextView {
    /// 非拖拽来源覆盖选区时必须终止在途拖拽并关闭过期补全。
    pub(super) fn set_non_drag_selection(&mut self, selection: TextSelection) {
        self.selection = selection;
        self.mouse_anchor = None;
        self.completion = None;
        self.caret_affinity = super::super::wrap::CaretAffinity::AfterWrap;
        self.preferred_column = None;
    }

    pub(super) fn debug_assert_selection_valid(&self) {
        let len = self.text.len();
        debug_assert!(self.selection.anchor <= len);
        debug_assert!(self.selection.head <= len);
        debug_assert!(rope_is_grapheme_boundary(&self.text, self.selection.anchor));
        debug_assert!(rope_is_grapheme_boundary(&self.text, self.selection.head));
        if let Some(marked) = &self.marked_range {
            debug_assert!(marked.start <= marked.end);
            debug_assert!(marked.end <= len);
            debug_assert!(rope_is_grapheme_boundary(&self.text, marked.start));
            debug_assert!(rope_is_grapheme_boundary(&self.text, marked.end));
        }
    }

    /// 括号匹配只随正文代次与光标位置变化；重复帧复用上一次结果。
    pub(super) fn cached_bracket_bytes(&mut self) -> Vec<usize> {
        if let Some((state, cursor, bytes)) = &self.bracket_cache
            && *state == self.text_state
            && *cursor == self.selection.head
        {
            return bytes.clone();
        }
        let bytes = brackets::matching_bracket(&self.text, self.selection.head)
            .map(|(open, close)| vec![open, close])
            .unwrap_or_default();
        self.bracket_cache = Some((self.text_state, self.selection.head, bytes.clone()));
        bytes
    }

    /// 拖拽越过文本内容区底部时夹到文档末尾；点击仍由 `byte_for_point` 拒绝状态栏。
    /// 行号槽点击：命中有折叠区域的行则切换折叠，否则保持选区不变。
    pub(super) fn gutter_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(metrics) = self.metrics() else {
            return false;
        };
        if event.position.x >= metrics.bounds.origin.x {
            return false;
        }
        let visible_row = self
            .clamped_scroll_line()
            .saturating_add(pane::viewport_row_offset(
                (event.position.y - metrics.bounds.origin.y).max(px(0.0)),
                metrics.line_height,
            ));
        let Some(raw) = self.raw_row_of_visible(visible_row) else {
            return true;
        };
        let line = if self.wrap {
            let logical = {
                let index = self.wrap_index.borrow();
                index
                    .as_ref()
                    .and_then(|index| index.logical_line_at_display_row(raw))
            };
            let Some(logical) = logical else {
                return true;
            };
            logical
        } else {
            raw
        };
        self.toggle_fold_at_line(line, cx);
        true
    }
}
