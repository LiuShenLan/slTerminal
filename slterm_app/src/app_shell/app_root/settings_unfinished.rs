//! 设置「应用」页末尾的未完成操作区：失败关闭事实与损坏侧栏状态。
//!
//! 本区只读运行期事实并复用既有重试／写通道；不进入静态字段表，
//! 因此页级「恢复默认」不会清理这些事实。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, WeakEntity, div,
};
use gpui_component::ActiveTheme as _;
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::close_failure::{CloseFailureLabel, CloseFailureTarget, close_failure_label_text};
use super::settings_overlay::SettingsView;
use crate::i18n::Message;

pub(super) fn render_unfinished_panel(
    root: &WeakEntity<AppRoot>,
    confirm: Option<SideViewId>,
    cx: &Context<'_, SettingsView>,
) -> Option<AnyElement> {
    let root_entity = root.upgrade()?;
    let (rows, damaged, pending_hooks, hook_applying) = {
        let root = root_entity.read(cx);
        (
            root.close_failure_rows(),
            root.damaged_side_view_ids(),
            root.agent_hook_uninstall_pending
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            root.agent_hook_uninstall_pending
                .iter()
                .map(|hook| root.agent_hook_applying.contains(hook))
                .collect::<Vec<_>>(),
        )
    };
    if rows.is_empty() && damaged.is_empty() && pending_hooks.is_empty() {
        return None;
    }
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let mut panel = div()
        .debug_selector(|| "settings-unfinished".to_owned())
        .flex()
        .flex_col()
        .gap_2()
        .pt_4()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsUnfinishedTitle)),
        );
    if !pending_hooks.is_empty() {
        panel = panel.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsUnfinishedHookUninstallTitle)),
        );
        panel = panel.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsUnfinishedHookUninstallBody)),
        );
        for (index, hook) in pending_hooks.into_iter().enumerate() {
            panel = panel.child(
                div()
                    .id(("settings-unfinished-hook", index))
                    .debug_selector(move || format!("settings-unfinished-hook-{index}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(div().text_sm().child(hook.label()))
                    .child(hook_uninstall_retry_button(
                        &root_entity.downgrade(),
                        hook,
                        hook_applying.get(index).copied().unwrap_or(false),
                        index,
                        cx,
                    )),
            );
        }
    }
    if !rows.is_empty() {
        panel = panel.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsUnfinishedBody)),
        );
        for (index, row) in rows.into_iter().enumerate() {
            let members = row
                .members
                .into_iter()
                .map(|member| {
                    div().pl_2().text_color(cx.theme().muted_foreground).child(
                        member.unwrap_or_else(|| {
                            language
                                .text(Message::NotifyCloseFailureUntitled)
                                .to_owned()
                        }),
                    )
                })
                .collect::<Vec<_>>();
            let state = if row.running {
                language.text(Message::SettingsUnfinishedRunning)
            } else {
                language.text(super::close_failure::stage_message(row.stage))
            };
            let retry = retry_button(root, row.target, row.running, index, cx);
            panel = panel.child(
                div()
                    .id(("settings-unfinished-row", index))
                    .debug_selector(move || format!("settings-unfinished-row-{index}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .child(row_label(&row.label, language))
                    .children(members)
                    .child(div().text_color(cx.theme().muted_foreground).child(state))
                    .child(retry),
            );
        }
    }
    if !damaged.is_empty() {
        panel = panel
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsUnfinishedDamagedTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsUnfinishedDamagedBody)),
            );
        for id in damaged {
            panel = panel.child(damaged_row(
                root.clone(),
                id,
                confirm == Some(id),
                language,
                cx,
            ));
        }
    }
    Some(
        panel
            .child(div().h(ui::px(1.0)).w_full().bg(cx.theme().border))
            .into_any_element(),
    )
}

fn hook_uninstall_retry_button(
    root: &WeakEntity<AppRoot>,
    hook: slterm_settings::AgentHook,
    applying: bool,
    index: usize,
    cx: &Context<'_, SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let root = root.clone();
    div()
        .id(gpui::ElementId::Name(
            format!("settings-unfinished-hook-retry-{index}").into(),
        ))
        .debug_selector(move || format!("settings-unfinished-hook-retry-{index}"))
        .self_end()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .text_sm()
        .when(applying, |button| button.opacity(0.45))
        .when(!applying, |button| {
            button
                .cursor_pointer()
                .hover(|button| button.bg(cx.theme().list_hover))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _window, cx| {
                view.unfinished_reset_confirm = None;
                let Some(root) = root.upgrade() else {
                    return;
                };
                if applying {
                    root.update(cx, |_, cx| {
                        super::events::notify_file_operation_busy(cx);
                    });
                    return;
                }
                root.update(cx, |root, cx| root.retry_agent_hook_uninstall(hook, cx));
                cx.notify();
            }),
        )
        .child(language.text(Message::SettingsUnfinishedRetry))
        .into_any_element()
}

fn row_label(label: &CloseFailureLabel, language: crate::i18n::UiLanguage) -> String {
    close_failure_label_text(label, language)
}

fn retry_button(
    root: &WeakEntity<AppRoot>,
    target: CloseFailureTarget,
    running: bool,
    index: usize,
    cx: &Context<'_, SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let root = root.clone();
    div()
        .id(gpui::ElementId::Name(
            format!("settings-unfinished-retry-{index}").into(),
        ))
        .debug_selector(move || format!("settings-unfinished-retry-{index}"))
        .self_end()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .text_sm()
        .when(running, |button| button.opacity(0.45))
        .when(!running, |button| {
            button
                .cursor_pointer()
                .hover(|button| button.bg(cx.theme().list_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| {
                        view.unfinished_reset_confirm = None;
                        let Some(root) = root.upgrade() else {
                            return;
                        };
                        root.update(cx, |root, cx| {
                            root.retry_close_failure_target(target, window, cx)
                        });
                        cx.notify();
                    }),
                )
        })
        .child(language.text(Message::SettingsUnfinishedRetry))
        .into_any_element()
}

fn damaged_row(
    root: WeakEntity<AppRoot>,
    id: SideViewId,
    confirming: bool,
    language: crate::i18n::UiLanguage,
    cx: &Context<'_, SettingsView>,
) -> AnyElement {
    let label = language.text(super::sidebar::side_view_descriptor(id).label);
    let in_flight = root
        .read_with(cx, |root, _| root.side_view_state_reset_in_flight(id))
        .unwrap_or(false);
    let mut actions = div().flex().flex_row().gap_2();
    if confirming {
        actions = actions
            .child(confirm_button(
                root.clone(),
                id,
                language,
                cx,
                Message::SettingsUnfinishedResetConfirm,
            ))
            .child(cancel_button(id, language, cx));
    } else {
        actions = actions.child({
            div()
                .id(gpui::ElementId::Name(
                    format!("settings-unfinished-reset-{}", id.id_str()).into(),
                ))
                .debug_selector(move || format!("settings-unfinished-reset-{}", id.id_str()))
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .text_sm()
                .when(in_flight, |button| button.opacity(0.45))
                .when(!in_flight, |button| {
                    button
                        .cursor_pointer()
                        .hover(|button| button.bg(cx.theme().list_hover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                view.unfinished_reset_confirm = Some(id);
                                cx.notify();
                            }),
                        )
                })
                .child(language.text(Message::SettingsUnfinishedReset))
                .into_any_element()
        });
    }
    div()
        .id(gpui::ElementId::Name(
            format!("settings-unfinished-damaged-{}", id.id_str()).into(),
        ))
        .debug_selector(move || format!("settings-unfinished-damaged-{}", id.id_str()))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .p_2()
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .child(label)
        .child(actions)
        .into_any_element()
}

fn confirm_button(
    root: WeakEntity<AppRoot>,
    id: SideViewId,
    language: crate::i18n::UiLanguage,
    cx: &Context<'_, SettingsView>,
    label: Message,
) -> AnyElement {
    div()
        .id(gpui::ElementId::Name(
            format!("settings-unfinished-reset-confirm-{}", id.id_str()).into(),
        ))
        .debug_selector(move || format!("settings-unfinished-reset-confirm-{}", id.id_str()))
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .cursor_pointer()
        .hover(|button| button.bg(cx.theme().list_hover))
        .text_sm()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _, cx| {
                if view.unfinished_reset_confirm != Some(id) {
                    return;
                }
                view.unfinished_reset_confirm = None;
                if let Some(root) = root.upgrade()
                    && let Err(error) =
                        root.update(cx, |root, cx| root.begin_side_view_state_reset(id, cx))
                {
                    log::warn!("损坏侧栏状态重置请求失败: {error}");
                }
                cx.notify();
            }),
        )
        .child(language.text(label))
        .into_any_element()
}

fn cancel_button(
    id: SideViewId,
    language: crate::i18n::UiLanguage,
    cx: &Context<'_, SettingsView>,
) -> AnyElement {
    div()
        .id(gpui::ElementId::Name(
            format!("settings-unfinished-reset-cancel-{}", id.id_str()).into(),
        ))
        .debug_selector(move || format!("settings-unfinished-reset-cancel-{}", id.id_str()))
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .cursor_pointer()
        .hover(|button| button.bg(cx.theme().list_hover))
        .text_sm()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, _, cx| {
                view.unfinished_reset_confirm = None;
                cx.notify();
            }),
        )
        .child(language.text(Message::SettingsUnfinishedResetCancel))
        .into_any_element()
}

impl AppRoot {
    /// 停用成功或用户恢复启用：卸载待完成事实随真实状态消失。
    pub(in crate::app_shell::app_root) fn resolve_hook_uninstall_pending(
        &mut self,
        hook: slterm_settings::AgentHook,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent_hook_uninstall_pending.remove(&hook)
            && self.agent_hook_uninstall_pending.is_empty()
        {
            super::events::clear_hook_uninstall_taskbar();
        }
        let _ = cx;
    }
}
