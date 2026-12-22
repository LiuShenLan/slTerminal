//! Editor 状态条：语言、编码／BOM、行尾与只读原因。
//!
//! 状态条只读当前视图元数据；编码与只读原因不得另建运行态副本。

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};
use gpui_component::{ActiveTheme as _, h_flex};
use slterm_document::{DocumentEncoding, LineEnding};

use super::DocumentTextView;
use crate::app_shell::config::Settings;
use crate::i18n::Message;

impl DocumentTextView {
    fn encoding_label(&self) -> &'static str {
        match (self.encoding.encoding, self.encoding.bom) {
            (DocumentEncoding::Utf8, false) => "UTF-8",
            (DocumentEncoding::Utf8, true) => "UTF-8 BOM",
            (DocumentEncoding::Utf16Le, true) => "UTF-16 LE BOM",
            (DocumentEncoding::Utf16Le, false) => "UTF-16 LE",
            (DocumentEncoding::Utf16Be, true) => "UTF-16 BE BOM",
            (DocumentEncoding::Utf16Be, false) => "UTF-16 BE",
            (DocumentEncoding::Gbk, _) => "GBK",
            (DocumentEncoding::Gb18030, _) => "GB18030",
        }
    }

    fn line_ending_label(&self) -> &'static str {
        match self.encoding.line_ending {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
        }
    }

    fn status_entries(&self, language: crate::i18n::UiLanguage) -> [(&'static str, String); 3] {
        let effective = self.current_language();
        let entries = [
            (
                "language",
                Message::EditorStatusLanguage,
                effective.as_str(),
            ),
            (
                "encoding",
                Message::EditorStatusEncoding,
                self.encoding_label(),
            ),
            (
                "line-ending",
                Message::EditorStatusLineEnding,
                self.line_ending_label(),
            ),
        ];
        entries.map(|(name, message, value)| (name, language.format(message, &[("value", value)])))
    }

    fn read_only_message(&self) -> Option<Message> {
        self.read_only.then_some(if self.manual_read_only {
            Message::EditorStatusReadOnlyManual
        } else {
            Message::EditorStatusReadOnlyInherent
        })
    }

    /// 状态条左侧信息；可编辑时没有只读原因条目。
    pub(super) fn status_bar(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        let language = cx.global::<Settings>().language;
        let entity = cx.entity().entity_id();
        let mut row = h_flex()
            .id("editor-status-bar")
            .debug_selector(|| "editor-status-bar".to_owned())
            .gap_3()
            .items_center()
            .min_w_0()
            .text_xs()
            .text_color(cx.theme().muted_foreground);
        for (name, text) in self.status_entries(language) {
            let selector = format!("editor-status-{name}-{entity}");
            row = row.child(
                div()
                    .id(format!("editor-status-{name}"))
                    .debug_selector(move || selector.clone())
                    .child(text),
            );
        }
        if let Some(message) = self.read_only_message() {
            let selector = format!("editor-status-read-only-{entity}");
            row = row.child(
                div()
                    .id("editor-status-read-only")
                    .debug_selector(move || selector.clone())
                    .text_color(cx.theme().warning_foreground)
                    .child(language.text(message)),
            );
        }
        div().flex_1().min_w_0().child(row).into_any_element()
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
impl DocumentTextView {}
