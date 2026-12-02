//! 设置「应用」页的启动诊断只读面板。
//!
//! 只展示启动修复聚合计数与确认状态，不含路径、正文或第二份持久事实。

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    WeakEntity, div,
};
use gpui_component::ActiveTheme as _;

use super::AppRoot;
use crate::i18n::Message;

/// 应用页启动诊断面板：修复计数是当前启动事实，确认状态只影响提示重复。
pub(super) fn render_startup_report_panel(
    root: &WeakEntity<AppRoot>,
    cx: &Context<'_, super::settings_overlay::SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let (report, acknowledged) = root
        .upgrade()
        .map(|root| {
            let root = root.read(cx);
            (
                root.startup_report.clone(),
                root.startup_notices_ack.clone(),
            )
        })
        .unwrap_or_default();
    let mut panel = div()
        .debug_selector(|| "settings-startup-report".to_owned())
        .flex()
        .flex_col()
        .gap_1()
        .pt_3()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsStartupReportTitle)),
        );
    if report.has_repairs() {
        let line = |text: String, selector: &'static str| {
            div()
                .debug_selector(move || selector.to_owned())
                .text_sm()
                .child(text)
        };
        if report.workspace > 0 {
            panel = panel.child(line(
                language.format(
                    Message::SettingsStartupReportWorkspace,
                    &[("count", &report.workspace.to_string())],
                ),
                "settings-startup-report-workspace",
            ));
        }
        if report.sidebar_version_reset {
            panel = panel.child(line(
                language
                    .text(Message::SettingsStartupReportSidebarReset)
                    .to_owned(),
                "settings-startup-report-sidebar-reset",
            ));
        }
        if report.agent_files_version_reset {
            panel = panel.child(line(
                language
                    .text(Message::SettingsStartupReportAgentReset)
                    .to_owned(),
                "settings-startup-report-agent-reset",
            ));
        }
        if report.side_view_repaired > 0 {
            panel = panel.child(line(
                language.format(
                    Message::SettingsStartupReportSideViewRepaired,
                    &[("count", &report.side_view_repaired.to_string())],
                ),
                "settings-startup-report-side-view-repaired",
            ));
        }
        if report.side_view_damaged > 0 {
            panel = panel.child(line(
                language.format(
                    Message::SettingsStartupReportSideViewDamaged,
                    &[("count", &report.side_view_damaged.to_string())],
                ),
                "settings-startup-report-side-view-damaged",
            ));
        }
        if acknowledged.as_deref() == Some(report.fingerprint().as_str()) {
            panel = panel.child(
                div()
                    .debug_selector(|| "settings-startup-report-acknowledged".to_owned())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsStartupReportAcknowledged)),
            );
        }
    } else {
        panel = panel.child(
            div()
                .text_sm()
                .child(language.text(Message::SettingsStartupReportNone)),
        );
    }
    panel.into_any_element()
}
