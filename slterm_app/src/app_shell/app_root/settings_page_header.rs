//! 设置页头：恢复本页默认与手动检查更新入口。
//!
//! 页头只构造命令请求；恢复默认与更新检查的联网、结算都归 AppRoot。

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, SharedString, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;

use super::settings_overlay::SettingsView;
use crate::settings_state::SettingsPageId;

/// 页头动作：鼠标点击与键盘 Enter/Space 共用同一激活闭包，焦点句柄按动作身份持久化。
fn header_action(
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
    id: &'static str,
    label: SharedString,
    activate: impl Fn(&mut SettingsView, &mut Window, &mut Context<'_, SettingsView>) + Clone + 'static,
) -> AnyElement {
    let focus = SettingsView::control_focus(window, cx, format!("header-{id}"));
    let activate_key = activate.clone();
    div()
        .id(id)
        .track_focus(&focus)
        .tab_stop(true)
        .focus_visible(|_| super::sidebar::side_button_focus_style(cx.theme().accent))
        .debug_selector(move || id.to_owned())
        .pb_1()
        .px_2()
        .text_xs()
        .cursor_pointer()
        .text_color(cx.theme().muted_foreground)
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                activate_key(view, window, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| activate(view, window, cx)),
        )
        .child(label)
        .into_any_element()
}

impl SettingsView {
    /// 页头按页选择动作：检查更新只出现在「应用」页。
    pub(super) fn render_page_header(
        &self,
        page: SettingsPageId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        if page == SettingsPageId::PlanBalance {
            let plan_root = self.root.clone();
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(header_action(
                    window,
                    cx,
                    "settings-open-plan-balance",
                    language
                        .text(crate::i18n::Message::SettingsPlanBalanceOpen)
                        .to_owned()
                        .into(),
                    move |_view, window, cx| {
                        let _ = plan_root.update(cx, |root, cx| {
                            if let Err(error) = root.open_plan_balance_dialog(window, cx) {
                                log::warn!("套餐凭据对话框打开失败: {error:?}");
                            }
                        });
                    },
                ))
                .into_any_element();
        }
        let reset_root = self.root.clone();
        let reset = header_action(
            window,
            cx,
            "settings-reset-page",
            language
                .text(crate::i18n::Message::SettingsResetPage)
                .to_owned()
                .into(),
            move |view, _window, cx| {
                // Agent 基础页的结构化配置不走标量字段表，复用同一页内恢复入口。
                if page == SettingsPageId::AgentBasic {
                    view.reset_agent_basic_page(cx);
                    return;
                }
                let _ = reset_root.update(cx, |root, cx| {
                    root.restore_settings_page_defaults(page, cx);
                });
            },
        );
        let mut row = div().flex().flex_row().items_center().gap_3().child(reset);
        if page == SettingsPageId::Appearance {
            let theme_root = self.root.clone();
            row = row.child(header_action(
                window,
                cx,
                "settings-open-theme-library",
                language
                    .text(crate::i18n::Message::SettingsAppearanceThemeLibrary)
                    .to_owned()
                    .into(),
                move |_view, window, cx| {
                    let _ = theme_root.update(cx, |root, cx| {
                        if let Err(error) = root.open_theme_library_dialog(window, cx) {
                            log::warn!("主题库对话框打开失败: {error:?}");
                        }
                    });
                },
            ));
        }
        if page == SettingsPageId::Application {
            let backup_root = self.root.clone();
            row = row.child(header_action(
                window,
                cx,
                "settings-open-backup",
                language
                    .text(crate::i18n::Message::BackupOpen)
                    .to_owned()
                    .into(),
                move |_view, window, cx| {
                    let _ = backup_root.update(cx, |root, cx| {
                        if let Err(error) = root.open_backup_dialog(window, cx) {
                            log::warn!("备份对话框打开失败: {error:?}");
                        }
                    });
                },
            ));
            let cleanup_root = self.root.clone();
            row = row.child(header_action(
                window,
                cx,
                "settings-open-cleanup",
                language
                    .text(crate::i18n::Message::CleanupOpen)
                    .to_owned()
                    .into(),
                move |_view, window, cx| {
                    let _ = cleanup_root.update(cx, |root, cx| {
                        if let Err(error) = root.open_cleanup_dialog(window, cx) {
                            log::warn!("清理对话框打开失败: {error:?}");
                        }
                    });
                },
            ));
            let diagnostics_root = self.root.clone();
            row = row.child(header_action(
                window,
                cx,
                "settings-open-diagnostics",
                language
                    .text(crate::i18n::Message::DiagnosticsOpen)
                    .to_owned()
                    .into(),
                move |_view, window, cx| {
                    let _ = diagnostics_root.update(cx, |root, cx| {
                        if let Err(error) = root.open_diagnostics_dialog(window, cx) {
                            log::warn!("诊断对话框打开失败: {error:?}");
                        }
                    });
                },
            ));
            let check_root = self.root.clone();
            row = row.child(header_action(
                window,
                cx,
                "settings-check-updates",
                language
                    .text(crate::i18n::Message::UpdateCheckNow)
                    .to_owned()
                    .into(),
                move |_view, window, cx| {
                    let _ = check_root.update(cx, |root, cx| {
                        root.check_for_updates_now(window, cx);
                    });
                },
            ));
        }
        row.into_any_element()
    }
}
