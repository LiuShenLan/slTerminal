//! 设置「关于」页：版本、许可与第三方声明。
//!
//! 许可与第三方文本在编译期嵌入可执行文件，页面加载不执行文件 I/O；
//! 版本值来自构建元数据，不在 i18n 目录重复维护。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;

use super::settings_overlay::SettingsView;
use crate::i18n::Message;

/// 仓库根许可全文；随可执行文件编译期嵌入。
pub(super) const LICENSE_TEXT: &str =
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../LICENSE"));
/// 仓库根第三方声明；随可执行文件编译期嵌入。
pub(super) const THIRD_PARTY_TEXT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../THIRD-PARTY-NOTICES"
));
/// 版本单源：构建元数据；i18n 只提供标签。
pub(super) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 只读长文本块：固定最大高度内滚动，避免许可全文拉长整页。
fn long_text_block(
    debug_id: &'static str,
    text: &'static str,
    max_height: gpui::Pixels,
    cx: &Context<'_, SettingsView>,
) -> AnyElement {
    div()
        .id(gpui::ElementId::Name(debug_id.into()))
        .debug_selector(move || debug_id.to_owned())
        .max_h(max_height)
        .overflow_y_scroll()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .p_2()
        .text_xs()
        .line_height(ui::px(16.0))
        .text_color(cx.theme().muted_foreground)
        .child(SharedString::from(text))
        .into_any_element()
}

pub(super) fn render_about_page(
    view: &SettingsView,
    cx: &mut Context<'_, SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let version = language.format(Message::SettingsAboutVersion, &[("version", APP_VERSION)]);
    let notices_open = view.about_notices_open;
    div()
        .debug_selector(|| "settings-about".to_owned())
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .debug_selector(|| "settings-about-version".to_owned())
                .flex()
                .flex_row()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(crate::brand::NAME),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(version),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsAboutLicenseType)),
        )
        .child(
            div()
                .pt_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsAboutLicenseText)),
        )
        .child(
            div()
                .debug_selector(|| "settings-about-license".to_owned())
                .child(long_text_block(
                    "settings-about-license-text",
                    LICENSE_TEXT,
                    ui::px(320.0),
                    cx,
                )),
        )
        .child(
            div()
                .id("settings-about-third-party-toggle")
                .debug_selector(|| "settings-about-third-party-toggle".to_owned())
                .pt_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .text_xs()
                .text_color(cx.theme().foreground)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.about_notices_open = !view.about_notices_open;
                        cx.notify();
                    }),
                )
                .child(if notices_open { "▾" } else { "▸" })
                .child(language.text(Message::SettingsAboutThirdParty)),
        )
        .when(notices_open, |element| {
            element.child(
                div()
                    .debug_selector(|| "settings-about-third-party-text".to_owned())
                    .child(long_text_block(
                        "settings-about-third-party-body",
                        THIRD_PARTY_TEXT,
                        ui::px(240.0),
                        cx,
                    )),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod settings_about_tests {
    use super::{APP_VERSION, LICENSE_TEXT, THIRD_PARTY_TEXT};

    /// 嵌入文本必须来自真实仓库文件，版本与构建元数据同源。
    #[test]
    fn embedded_license_notices_and_version_are_complete() {
        assert_eq!(APP_VERSION, env!("CARGO_PKG_VERSION"));
        assert!(
            LICENSE_TEXT.contains("GNU GENERAL PUBLIC LICENSE"),
            "许可全文必须包含 GPL 标题"
        );
        assert!(
            THIRD_PARTY_TEXT.to_lowercase().contains("third"),
            "第三方声明必须包含真实内容"
        );
    }
}
