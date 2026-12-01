//! 设置「应用」页的活动栏按钮恢复与顺序重置入口。
//!
//! 面板只读取真实组织状态并复用活动栏命令，不复制侧栏组织语义。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, WeakEntity, div,
};
use gpui_component::ActiveTheme as _;
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::command_registry::{CommandId, CommandSource, CommandTarget};
use crate::i18n::Message;

pub(super) fn render_sidebar_panel(
    root: &WeakEntity<AppRoot>,
    cx: &Context<'_, super::settings_overlay::SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let state = root
        .upgrade()
        .map(|root| root.read(cx).side_views.state().clone());
    let hidden_count = state
        .as_ref()
        .map(|state| state.hidden_buttons().len())
        .unwrap_or(0);
    let has_visible = state
        .as_ref()
        .is_some_and(|state| !state.visible_buttons().is_empty());

    let action = |label: Message, enabled: bool, command: CommandId| {
        let root = root.clone();
        div()
            .id(gpui::ElementId::Name(
                format!("settings-sidebar-{}", command.slug()).into(),
            ))
            .debug_selector({
                let value = command.slug().to_owned();
                move || format!("settings-sidebar-{}", value)
            })
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(cx.theme().list_hover))
            })
            .when(!enabled, |button| button.opacity(0.45))
            .text_sm()
            .text_color(if enabled {
                cx.theme().foreground
            } else {
                cx.theme().muted_foreground
            })
            .child(language.text(label))
            .when(enabled, |button| {
                button.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_view, _, window, cx| {
                        let Some(root) = root.upgrade() else {
                            return;
                        };
                        if let Err(error) = root.update(cx, |root, cx| {
                            root.execute_command(
                                command,
                                CommandSource::Application,
                                CommandTarget::SideButton(SideViewId::Nav),
                                None,
                                window,
                                cx,
                            )
                        }) {
                            log::warn!("设置页活动栏命令失败: {error}");
                        }
                    }),
                )
            })
            .into_any_element()
    };

    let mut panel = div()
        .debug_selector(|| "settings-sidebar-organization".to_owned())
        .flex()
        .flex_col()
        .gap_2()
        .pt_4()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SidebarOrganizationTitle)),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.format(
                    Message::SidebarOrganizationHiddenCount,
                    &[("count", &hidden_count.to_string())],
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(action(
                    Message::SidebarOrganizationRestore,
                    hidden_count > 0,
                    CommandId::RestoreHiddenSideButtons,
                ))
                .child(action(
                    Message::SidebarOrganizationReset,
                    has_visible,
                    CommandId::ResetSideButtonOrder,
                )),
        );
    panel = panel.child(div().h(ui::px(1.0)).w_full().bg(cx.theme().border));
    panel.into_any_element()
}
