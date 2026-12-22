//! 设置中心共享控件原语：模态骨架、文字行、按钮、开关与名称条目。

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FocusHandle, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, Stateful, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;

use crate::app_shell::ui_scale as ui;

use super::super::AppRoot;

/// 带语义色的说明文字行（`text_xs`）。
pub(in crate::app_shell::app_root) fn colored_xs(
    color: Hsla,
    text: impl Into<SharedString>,
) -> gpui::Div {
    div().text_xs().text_color(color).child(text.into())
}

pub(in crate::app_shell::app_root) fn muted_xs<T: 'static>(
    cx: &Context<'_, T>,
    text: impl Into<SharedString>,
) -> gpui::Div {
    colored_xs(cx.theme().muted_foreground, text)
}

pub(in crate::app_shell::app_root) fn danger_xs<T: 'static>(
    cx: &Context<'_, T>,
    text: impl Into<SharedString>,
) -> gpui::Div {
    colored_xs(cx.theme().danger, text)
}

pub(in crate::app_shell::app_root) fn accent_xs<T: 'static>(
    cx: &Context<'_, T>,
    text: impl Into<SharedString>,
) -> gpui::Div {
    colored_xs(cx.theme().accent, text)
}

pub(in crate::app_shell::app_root) fn warning_xs<T: 'static>(
    cx: &Context<'_, T>,
    text: impl Into<SharedString>,
) -> gpui::Div {
    colored_xs(cx.theme().warning, text)
}

pub(in crate::app_shell::app_root) fn sm_text(text: impl Into<SharedString>) -> gpui::Div {
    div().text_sm().child(text.into())
}

pub(in crate::app_shell::app_root) fn plain_xs(text: impl Into<SharedString>) -> gpui::Div {
    div().text_xs().child(text.into())
}

pub(in crate::app_shell::app_root) fn dialog_body() -> gpui::Div {
    div().flex().flex_col().gap_3()
}

pub(in crate::app_shell::app_root) fn dialog_actions() -> gpui::Div {
    div().flex().flex_row().justify_end().items_center().gap_3()
}

/// 设置二级对话框公共骨架：固定宽度、焦点捕获、Escape 收合与顶部遮罩。
pub(in crate::app_shell::app_root) fn app_dialog(
    cx: &Context<'_, AppRoot>,
    top: f32,
    selector: &'static str,
    width: f32,
    focus_handle: &FocusHandle,
    on_escape: impl Fn(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) + 'static,
    body: impl IntoElement,
) -> AnyElement {
    let dialog = div()
        .debug_selector(move || selector.to_owned())
        .track_focus(focus_handle)
        .on_key_down(
            cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    on_escape(root, window, cx);
                }
            }),
        )
        .w(ui::px(width))
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
        .child(body);
    super::super::render::modal_backdrop_top(cx, top, dialog)
}

/// 可点击文本触发器的公共身份：id 与 debug 选择器同名，左键激活。
pub(in crate::app_shell::app_root) fn action_trigger<T: 'static>(
    cx: &Context<'_, T>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    action: impl Fn(&mut T, &mut Window, &mut Context<'_, T>) + 'static,
) -> Stateful<gpui::Div> {
    let id = id.into();
    let debug = id.clone();
    div()
        .id(id)
        .debug_selector(move || debug.to_string())
        .cursor_pointer()
        .child(label.into())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| action(this, window, cx)),
        )
}

/// 对话框文本动作：统一内边距、字号、颜色并阻止事件冒泡。
pub(in crate::app_shell::app_root) fn text_action<T: 'static>(
    cx: &Context<'_, T>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    color: Hsla,
    action: impl Fn(&mut T, &mut Window, &mut Context<'_, T>) + 'static,
) -> AnyElement {
    action_trigger(cx, id, label, move |this, window, cx| {
        cx.stop_propagation();
        action(this, window, cx);
    })
    .px_2()
    .text_xs()
    .text_color(color)
    .into_any_element()
}

/// 带边距的边框触发器基础：由调用方补充尺寸、状态色与点击行为。
pub(in crate::app_shell::app_root) fn framed_trigger(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    border_color: Hsla,
    text_color: Hsla,
) -> Stateful<gpui::Div> {
    let id = id.into();
    let debug = id.clone();
    div()
        .id(id)
        .debug_selector(move || debug.to_string())
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(border_color)
        .text_color(text_color)
        .child(label.into())
}

/// 开关轨道与滑块：调用方持有外层身份、焦点与点击语义。
pub(in crate::app_shell::app_root) fn switch_track<T: 'static>(
    element: Stateful<gpui::Div>,
    cx: &Context<'_, T>,
    enabled: bool,
) -> Stateful<gpui::Div> {
    element
        .w(ui::px(36.0))
        .h(ui::px(20.0))
        .rounded_full()
        .border_1()
        .border_color(if enabled {
            cx.theme().accent
        } else {
            cx.theme().border
        })
        .bg(if enabled {
            cx.theme().accent.opacity(0.35)
        } else {
            cx.theme().transparent
        })
        .child(
            div()
                .size(ui::px(14.0))
                .m(ui::px(3.0))
                .rounded_full()
                .when(enabled, |dot| dot.ml(ui::px(19.0)))
                .bg(if enabled {
                    cx.theme().accent
                } else {
                    cx.theme().muted_foreground
                }),
        )
}

/// 可选中的文本 pill；禁用态按调用场景整行淡出或仅文字淡出。
#[derive(Clone, Copy)]
pub(in crate::app_shell::app_root) enum PillDisabled {
    DimText,
    DimWhole,
}

pub(in crate::app_shell::app_root) fn pill_button<T: 'static>(
    cx: &Context<'_, T>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    disabled: PillDisabled,
    action: impl Fn(&mut T, &mut Window, &mut Context<'_, T>) + 'static,
) -> AnyElement {
    let id = id.into();
    let debug = id.clone();
    let element = div()
        .id(id)
        .debug_selector(move || debug.to_string())
        .px_2()
        .h(ui::px(22.0))
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .text_xs()
        .border_color(if selected {
            cx.theme().accent
        } else {
            cx.theme().border
        })
        .text_color(if !enabled && matches!(disabled, PillDisabled::DimText) {
            cx.theme().muted_foreground.opacity(0.4)
        } else if selected {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .when(
            !enabled && matches!(disabled, PillDisabled::DimWhole),
            |element| element.opacity(0.5),
        )
        .child(label.into());
    if enabled {
        element
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| action(view, window, cx)),
            )
            .into_any_element()
    } else {
        element.into_any_element()
    }
}

/// 可移除名称条目：名称与移除按钮身份由调用方指定。
pub(in crate::app_shell::app_root) fn removable_chip<T: 'static>(
    cx: &Context<'_, T>,
    id: String,
    remove_id: String,
    label: impl Into<SharedString>,
    enabled: bool,
    on_remove: impl Fn(&mut T, &mut Window, &mut Context<'_, T>) + 'static,
) -> AnyElement {
    let outer_debug = id.clone();
    let remove_debug = remove_id.clone();
    let remove = div()
        .id(SharedString::from(remove_id))
        .debug_selector(move || remove_debug.clone())
        .text_color(cx.theme().muted_foreground)
        .child("×");
    let remove = if enabled {
        remove
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    on_remove(view, window, cx);
                }),
            )
            .into_any_element()
    } else {
        remove.into_any_element()
    };
    div()
        .id(SharedString::from(id))
        .debug_selector(move || outer_debug.clone())
        .px_2()
        .h(ui::px(20.0))
        .flex()
        .items_center()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().foreground)
        .child(label.into())
        .child(remove)
        .into_any_element()
}

pub(in crate::app_shell::app_root) fn hairline<T: 'static>(cx: &Context<'_, T>) -> gpui::Div {
    div().h(ui::px(1.0)).w_full().bg(cx.theme().border)
}
