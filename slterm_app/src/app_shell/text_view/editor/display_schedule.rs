//! 非折行长行显示列检查点的后台调度；只在前台已绘制该文本代次后启动。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Task};
use ropey::Rope;
use slterm_document::TextStateId;

use super::super::display_index::DisplayColumnIndex;
use super::DocumentTextView;

pub(super) type SharedDisplayIndex = Rc<RefCell<Option<DisplayColumnIndex>>>;
pub(super) type SharedDisplayBuild = Rc<RefCell<Option<(TextStateId, Task<()>)>>>;

pub(super) fn schedule_display_index(
    text: Rope,
    text_state: TextStateId,
    display_index: SharedDisplayIndex,
    display_build: SharedDisplayBuild,
    target: gpui::WeakEntity<DocumentTextView>,
    cx: &App,
) {
    if display_index
        .borrow()
        .as_ref()
        .is_some_and(|index| index.matches(text_state))
    {
        *display_build.borrow_mut() = None;
        return;
    }
    if display_build
        .borrow()
        .as_ref()
        .is_some_and(|(state, _)| *state == text_state)
    {
        return;
    }
    let building = cx
        .background_executor()
        .spawn(async move { DisplayColumnIndex::new(&text, text_state) });
    let completed_build = display_build.clone();
    let task = cx.spawn(async move |cx| {
        let index = building.await;
        let _ = target.update(cx, |view, cx| {
            if view.text_state == text_state && !view.wrap {
                *view.display_index.borrow_mut() = Some(index);
                *completed_build.borrow_mut() = None;
                cx.notify();
            } else if completed_build
                .borrow()
                .as_ref()
                .is_some_and(|(state, _)| *state == text_state)
            {
                *completed_build.borrow_mut() = None;
            }
        });
    });
    *display_build.borrow_mut() = Some((text_state, task));
}
