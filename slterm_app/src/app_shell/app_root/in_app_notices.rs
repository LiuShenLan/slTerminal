//! 应用内通知保留面：进程级错误与警告独立于系统 toast 与桌面开关。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;

use super::AppRoot;
use crate::notify::{AlertSeverity, IN_APP_NOTICE_LIMIT, NoticeAction};

impl AppRoot {
    /// 事件泵排出新增通知；同一文本与严重度只保留一份，超出上限淘汰最旧。
    pub(super) fn poll_in_app_notices(&mut self, cx: &mut Context<'_, Self>) {
        let incoming = crate::notify::drain_in_app_notices();
        if incoming.is_empty() {
            return;
        }
        for notice in incoming {
            if self.in_app_notices.iter().any(|existing| {
                existing.text == notice.text
                    && existing.severity == notice.severity
                    && existing.action == notice.action
            }) {
                continue;
            }
            self.in_app_notices.push(notice);
        }
        while self.in_app_notices.len() > IN_APP_NOTICE_LIMIT {
            self.in_app_notices.remove(0);
        }
        cx.notify();
    }

    /// 用户处理启动修复提示：后台记录报告指纹，同一报告不再重复打扰。
    fn acknowledge_startup_repairs(&mut self, cx: &mut Context<'_, Self>) {
        let fingerprint = self.startup_report.fingerprint();
        if self.startup_notices_ack.as_deref() == Some(fingerprint.as_str()) {
            return;
        }
        self.startup_notices_ack = Some(fingerprint.clone());
        let Some(local_root) = self.side_view_persistence.local_root() else {
            return;
        };
        let task = super::task_service::TaskId::StartupNoticeAck;
        if self.tasks.is_registered(task) {
            return;
        }
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with(
            task,
            super::task_service::CancellationToken::new(),
            move || {
                let saved = executor.spawn(async move {
                    super::startup_notices::save_ack(&local_root, &fingerprint)
                });
                cx.spawn(async move |this, cx| {
                    let result = saved.await;
                    let _ = this.update(cx, |root, _| {
                        root.tasks.complete(task);
                        if let Err(error) = result {
                            log::warn!("启动修复报告确认写入失败: {error}");
                        }
                    });
                })
            },
        );
        if registration.is_err() {
            log::debug!("启动修复报告确认任务未登记");
        }
    }

    /// 用户关闭一条通知；带来源的最后一条通知负责清除对应任务栏错误。
    pub(super) fn dismiss_in_app_notice(&mut self, id: u64, cx: &mut Context<'_, Self>) {
        let action = self
            .in_app_notices
            .iter()
            .find(|notice| notice.id == id)
            .and_then(|notice| notice.action);
        if action == Some(NoticeAction::OpenSettingsAcknowledgeRepairs) {
            self.acknowledge_startup_repairs(cx);
        }
        let Some(source) = self
            .in_app_notices
            .iter()
            .find(|notice| notice.id == id)
            .and_then(|notice| notice.source)
        else {
            let before = self.in_app_notices.len();
            self.in_app_notices.retain(|notice| notice.id != id);
            if self.in_app_notices.len() != before {
                cx.notify();
            }
            return;
        };
        self.in_app_notices.retain(|notice| notice.id != id);
        if !self
            .in_app_notices
            .iter()
            .any(|notice| notice.source == Some(source))
        {
            crate::notify::apply_taskbar_signal(
                crate::taskbar::TaskbarSignal::ProcessErrorCleared(source),
                crate::windowing::focus::published_hwnd(),
            );
        }
        cx.notify();
    }

    /// 顶部居中通知条；模态面与关闭决定面仍在其上。
    pub(super) fn render_in_app_notices(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if self.in_app_notices.is_empty() {
            return None;
        }
        Some(
            div()
                .absolute()
                .top(ui::px(8.0))
                .left(ui::px(0.0))
                .right(ui::px(0.0))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .debug_selector(|| "in-app-notices".to_owned())
                .children(self.in_app_notices.iter().map(|notice| {
                    let (color, background) = match notice.severity {
                        AlertSeverity::Error => {
                            (cx.theme().danger, cx.theme().danger.opacity(0.12))
                        }
                        AlertSeverity::Warning => {
                            (cx.theme().warning, cx.theme().warning.opacity(0.12))
                        }
                        AlertSeverity::Info => {
                            (cx.theme().foreground, cx.theme().border.opacity(0.5))
                        }
                    };
                    let id = notice.id;
                    let action_focus = window
                        .use_keyed_state(format!("in-app-notice-action-focus-{id}"), cx, |_, cx| {
                            cx.focus_handle().tab_stop(true)
                        })
                        .read(cx)
                        .clone();
                    let dismiss_focus = window
                        .use_keyed_state(
                            format!("in-app-notice-dismiss-focus-{id}"),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone();
                    div()
                        .id(("in-app-notice", id))
                        .max_w(ui::px(560.0))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(color.opacity(0.5))
                        .bg(background)
                        .debug_selector(|| "in-app-notice".to_owned())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(color)
                                .child(notice.text.clone()),
                        )
                        .when(notice.action.is_some(), |element| {
                            let action = notice.action.expect("动作分支必须存在");
                            let language =
                                cx.global::<crate::app_shell::config::Settings>().language;
                            let label = match action {
                                NoticeAction::OpenSettings
                                | NoticeAction::OpenSettingsAcknowledgeRepairs => {
                                    language.text(crate::i18n::Message::NotifyOpenSettings)
                                }
                                NoticeAction::ReopenUpdatePrompt => {
                                    language.text(crate::i18n::Message::NotifyShowUpdate)
                                }
                            };
                            element.child(
                                div()
                                    .id(("in-app-notice-action", id))
                                    .track_focus(&action_focus)
                                    .tab_stop(true)
                                    .focus_visible(|_| {
                                        super::sidebar::side_button_focus_style(cx.theme().accent)
                                    })
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(cx.theme().accent)
                                    .debug_selector(|| "in-app-notice-action".to_owned())
                                    .on_key_down(cx.listener(
                                        move |root, event: &KeyDownEvent, window, cx| {
                                            if !matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                return;
                                            }
                                            match action {
                                                NoticeAction::OpenSettings
                                                | NoticeAction::OpenSettingsAcknowledgeRepairs => {
                                                    if let Err(error) =
                                                        root.open_settings_from_request(window, cx)
                                                    {
                                                        log::warn!(
                                                            "通知动作打开设置失败: {error:?}"
                                                        );
                                                    }
                                                }
                                                NoticeAction::ReopenUpdatePrompt => {
                                                    if let Some(result) =
                                                        root.last_update_result.clone()
                                                    {
                                                        root.on_update_available(
                                                            result, window, cx,
                                                        );
                                                    }
                                                }
                                            }
                                            root.dismiss_in_app_notice(id, cx);
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |root, _, window, cx| {
                                            match action {
                                                NoticeAction::OpenSettings
                                                | NoticeAction::OpenSettingsAcknowledgeRepairs => {
                                                    if let Err(error) =
                                                        root.open_settings_from_request(window, cx)
                                                    {
                                                        log::warn!(
                                                            "通知动作打开设置失败: {error:?}"
                                                        );
                                                    }
                                                }
                                                NoticeAction::ReopenUpdatePrompt => {
                                                    if let Some(result) =
                                                        root.last_update_result.clone()
                                                    {
                                                        root.on_update_available(
                                                            result, window, cx,
                                                        );
                                                    }
                                                }
                                            }
                                            root.dismiss_in_app_notice(id, cx);
                                        }),
                                    )
                                    .child(label),
                            )
                        })
                        .child(
                            div()
                                .id(("in-app-notice-dismiss", id))
                                .track_focus(&dismiss_focus)
                                .tab_stop(true)
                                .focus_visible(|_| {
                                    super::sidebar::side_button_focus_style(cx.theme().accent)
                                })
                                .cursor_pointer()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .debug_selector(|| "in-app-notice-dismiss".to_owned())
                                .on_key_down(cx.listener(
                                    move |root, event: &KeyDownEvent, _, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            root.dismiss_in_app_notice(id, cx);
                                        }
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |root, _, _, cx| {
                                        root.dismiss_in_app_notice(id, cx)
                                    }),
                                )
                                .child("×"),
                        )
                }))
                .into_any_element(),
        )
    }
}
