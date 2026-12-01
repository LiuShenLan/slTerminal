//! 测试探针：记录实际 shaping 的语法 runs 与提交的装饰 quad 类别。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::TextRun;

use super::DocumentTextView;

pub(crate) type PaintedSyntax = Rc<RefCell<Vec<(usize, Vec<TextRun>)>>>;

/// 测试用真实提交的装饰类别；只在 `paint_quad` 调用点记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaintedQuadKind {
    CurrentLine,
    SearchMatch,
    Bracket,
    Selection,
    Cursor,
    DiffRowLine,
    DiffGutter,
    DiffInline,
}

impl DocumentTextView {
    pub(crate) fn painted_quads_for_test(&self) -> Vec<PaintedQuadKind> {
        self.painted_quads.borrow().clone()
    }

    /// Diff 三层背景的实际提交次数：行背景、行号槽背景、行内差异。
    pub(crate) fn painted_diff_quads_for_test(&self) -> (usize, usize, usize) {
        let quads = self.painted_quads.borrow();
        let count = |kind: PaintedQuadKind| quads.iter().filter(|quad| **quad == kind).count();
        (
            count(PaintedQuadKind::DiffRowLine),
            count(PaintedQuadKind::DiffGutter),
            count(PaintedQuadKind::DiffInline),
        )
    }
}
