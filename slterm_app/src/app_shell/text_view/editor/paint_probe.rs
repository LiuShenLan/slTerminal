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
}

impl DocumentTextView {
    pub(crate) fn painted_quads_for_test(&self) -> Vec<PaintedQuadKind> {
        self.painted_quads.borrow().clone()
    }
}
