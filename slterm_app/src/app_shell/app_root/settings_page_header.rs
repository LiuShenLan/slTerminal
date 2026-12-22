//! 设置页头：恢复本页默认与手动检查更新入口。
//!
//! 页头只构造命令请求；恢复默认与更新检查的联网、结算都归 AppRoot。

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div,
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
    let element = div()
        .id(id)
        .focus_visible(|_| super::sidebar::side_button_focus_style(cx.theme().accent))
        .debug_selector(move || id.to_owned())
        .pb_1()
        .px_2()
        .text_xs()
        .cursor_pointer()
        .text_color(cx.theme().muted_foreground)
        .child(label);
    super::render::clickable_text(element, &focus, cx, activate).into_any_element()
}

/// 页头根动作：点击后经弱句柄转发到 AppRoot 方法。
fn header_root_action(
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
    root: &gpui::WeakEntity<super::AppRoot>,
    id: &'static str,
    label: SharedString,
    action: impl Fn(&mut super::AppRoot, &mut Window, &mut Context<'_, super::AppRoot>)
    + Clone
    + 'static,
) -> AnyElement {
    let root = root.clone();
    header_action(window, cx, id, label, move |_view, window, cx| {
        let _ = root.update(cx, |root, cx| action(root, window, cx));
    })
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
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(header_root_action(
                    window,
                    cx,
                    &self.root,
                    "settings-open-plan-balance",
                    language
                        .text(crate::i18n::Message::SettingsPlanBalanceOpen)
                        .to_owned()
                        .into(),
                    |root, window, cx| {
                        if let Err(error) = root.open_plan_balance_dialog(window, cx) {
                            log::warn!("套餐凭据对话框打开失败: {error:?}");
                        }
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
        if page == SettingsPageId::Application {
            row = row.child(header_root_action(
                window,
                cx,
                &self.root,
                "settings-open-cleanup",
                language
                    .text(crate::i18n::Message::CleanupOpen)
                    .to_owned()
                    .into(),
                |root, window, cx| {
                    if let Err(error) = root.open_cleanup_dialog(window, cx) {
                        log::warn!("清理对话框打开失败: {error:?}");
                    }
                },
            ));
            row = row.child(header_root_action(
                window,
                cx,
                &self.root,
                "settings-open-diagnostics",
                language
                    .text(crate::i18n::Message::DiagnosticsOpen)
                    .to_owned()
                    .into(),
                |root, window, cx| {
                    if let Err(error) = root.open_diagnostics_dialog(window, cx) {
                        log::warn!("诊断对话框打开失败: {error:?}");
                    }
                },
            ));
            row = row.child(header_root_action(
                window,
                cx,
                &self.root,
                "settings-check-updates",
                language
                    .text(crate::i18n::Message::UpdateCheckNow)
                    .to_owned()
                    .into(),
                |root, window, cx| root.check_for_updates_now(window, cx),
            ));
        }
        row.into_any_element()
    }
}
