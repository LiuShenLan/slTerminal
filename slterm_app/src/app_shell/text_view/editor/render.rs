//! DocumentTextView 的元素树：正文画布、查找/跳转/补全栏、状态条与动作路由。

use gpui::{
    Context, InteractiveElement as _, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, Render, ScrollWheelEvent, Styled as _, Window, div, px,
};
use gpui_component::{ActiveTheme as _, h_flex};

use super::DocumentTextEvent;
use super::DocumentTextView;
use super::{
    CloseEditorCompletion, CloseEditorGoto, CloseEditorSearch, CompleteEditor, FindEditor,
    FindNextEditor, FindPreviousEditor, GoToLineEditor, IndentEditor, OutdentEditor, SaveAsFile,
    SaveFile, SelectDown, SelectLeft, SelectPageDown, SelectPageUp, SelectRight, SelectUp,
    ToggleFoldEditor,
};
use gpui_component::input::{
    Backspace, Copy, Delete, Enter, MoveDown, MoveLeft, MovePageDown, MovePageUp, MoveRight,
    MoveToEnd, MoveToEndOfLine, MoveToNextWord, MoveToPreviousWord, MoveToStart, MoveToStartOfLine,
    MoveUp, Paste, Redo, SelectAll, SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd,
    SelectToPreviousWordStart, SelectToStart, SelectToStartOfLine, Undo,
};

impl Render for DocumentTextView {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        self.ensure_cursor_focus_subscriptions(window, cx);
        self.sync_cursor_blink(window, cx);
        let canvas = self.text_canvas(cx);
        let language_selector = self.language_selector(cx);
        let wrap_button = self.wrap_button(cx);
        let line_ending_button = self.line_ending_button(cx);
        let read_only_button = self.read_only_button(cx);
        let save_as_button = self.save_as_button(cx);
        let system_open = self.system_open_button(cx);
        let git_markers = self.git_markers(cx);
        // 行标显隐属于瞬态投影：编辑域 gutter 宽度必须稳定，否则正文位移会触发换行重排。
        let git_gutter_width = if self.git_gutter {
            crate::app_shell::ui_scale::px(8.0)
        } else {
            px(0.0)
        };
        let focus = self.focus.clone();
        let search_bar = self.search_bar(cx);
        let goto_bar = self.goto_bar(cx);
        let completion_popup = self.completion_popup(cx);
        let status_bar = self.status_bar(cx);
        let editor = bind_text_actions!(
            cx,
            div().key_context("DocumentText")
                .track_focus(&focus)
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden();
            MoveLeft => |view, cx| view.move_horizontal(true, false, cx),
            MoveRight => |view, cx| view.move_horizontal(false, false, cx),
            MoveUp => |view, cx| view.move_vertical(false, false, cx),
            MoveDown => |view, cx| view.move_vertical(true, false, cx),
            SelectLeft => |view, cx| view.move_horizontal(true, true, cx),
            SelectRight => |view, cx| view.move_horizontal(false, true, cx),
            SelectUp => |view, cx| view.move_vertical(false, true, cx),
            SelectDown => |view, cx| view.move_vertical(true, true, cx),
            MoveToStartOfLine => |view, cx| view.move_line_boundary(false, false, cx),
            MoveToEndOfLine => |view, cx| view.move_line_boundary(true, false, cx),
            SelectToStartOfLine => |view, cx| view.move_line_boundary(false, true, cx),
            SelectToEndOfLine => |view, cx| view.move_line_boundary(true, true, cx),
            MovePageUp => |view, cx| view.move_page(false, false, cx),
            MovePageDown => |view, cx| view.move_page(true, false, cx),
            SelectPageUp => |view, cx| view.move_page(false, true, cx),
            SelectPageDown => |view, cx| view.move_page(true, true, cx),
            MoveToPreviousWord => |view, cx| view.move_word(true, false, cx),
            MoveToNextWord => |view, cx| view.move_word(false, false, cx),
            SelectToPreviousWordStart => |view, cx| view.move_word(true, true, cx),
            SelectToNextWordEnd => |view, cx| view.move_word(false, true, cx),
            MoveToStart => |view, cx| view.move_document_boundary(false, false, cx),
            MoveToEnd => |view, cx| view.move_document_boundary(true, false, cx),
            SelectToStart => |view, cx| view.move_document_boundary(false, true, cx),
            SelectToEnd => |view, cx| view.move_document_boundary(true, true, cx),
            Backspace => |view, cx| view.backspace(cx),
            Delete => |view, cx| view.delete(cx),
            Enter => |view, cx| view.insert_newline(cx),
            SelectAll => |view, cx| view.select_all(cx),
            Undo => |view, cx| view.travel_history(false, cx),
            Redo => |view, cx| view.travel_history(true, cx),
            Copy => |view, cx| view.copy(cx),
            Paste => |view, cx| view.paste(cx),
            SaveFile => |_view, cx| cx.emit(DocumentTextEvent::Save),
            SaveAsFile => |_view, cx| cx.emit(DocumentTextEvent::SaveAs),
            FindNextEditor => |view, cx| view.move_search(true, cx),
            FindPreviousEditor => |view, cx| view.move_search(false, cx),
            ToggleFoldEditor => |view, cx| {
                let line = view.logical_line_of_byte(view.selection.head);
                view.toggle_fold_at_line(line, cx);
            },
            CompleteEditor => |view, cx| view.trigger_completion(cx),
            CloseEditorCompletion => |view, cx| view.close_completion(cx),
            IndentEditor => |view, cx| {
                if !view.accept_completion(cx) {
                    view.indent(false, cx);
                }
            },
            OutdentEditor => |view, cx| view.indent(true, cx),
        );
        let editor = editor
            .on_action(cx.listener(|view, _: &GoToLineEditor, window, cx| {
                view.open_goto(window, cx);
            }))
            .on_action(cx.listener(|view, _: &CloseEditorGoto, window, cx| {
                view.close_goto(window, cx);
            }))
            .on_action(cx.listener(|view, _: &FindEditor, window, cx| {
                view.open_search(window, cx);
            }))
            .on_action(cx.listener(|view, _: &CloseEditorSearch, window, cx| {
                view.close_search(window, cx);
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .cursor(self.hover_cursor)
                    .on_mouse_down(MouseButton::Left, cx.listener(DocumentTextView::mouse_down))
                    .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                        view.mouse_move(event, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseUpEvent, _, _| {
                            view.mouse_up(event);
                        }),
                    )
                    .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _, cx| {
                        view.scroll_wheel(event, cx);
                    }))
                    .child(div().size_full().pl(git_gutter_width).child(canvas))
                    .children(git_markers)
                    .children(completion_popup),
            )
            .child(
                h_flex()
                    .h(crate::app_shell::ui_scale::px(28.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(status_bar)
                    .child(
                        h_flex()
                            .items_center()
                            .flex_shrink_0()
                            .child(wrap_button)
                            .children(line_ending_button)
                            .children(read_only_button)
                            .children(save_as_button)
                            .children(language_selector),
                    ),
            )
            .children(system_open.map(|button| {
                div()
                    .absolute()
                    .top(crate::app_shell::ui_scale::px(8.0))
                    .right(crate::app_shell::ui_scale::px(8.0))
                    .child(button)
            }));
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_action(cx.listener(|view, _: &FindEditor, window, cx| {
                view.open_search(window, cx);
            }))
            .on_action(cx.listener(|view, _: &FindNextEditor, _, cx| {
                view.move_search(true, cx);
            }))
            .on_action(cx.listener(|view, _: &FindPreviousEditor, _, cx| {
                view.move_search(false, cx);
            }))
            .on_action(cx.listener(|view, _: &CloseEditorSearch, window, cx| {
                view.close_search(window, cx);
            }))
            .children(search_bar)
            .children(goto_bar)
            .child(editor)
    }
}
