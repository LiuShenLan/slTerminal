//! Document 视图底栏按钮：语言、自动换行、行尾与手动只读。

use gpui::{AnyElement, Context, InteractiveElement as _, IntoElement as _, div};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};

use slterm_document::LanguageId;

use super::{DocumentTextEvent, DocumentTextView};

impl DocumentTextView {
    pub(super) fn language_selector(&self, cx: &mut Context<'_, Self>) -> Option<Button> {
        if !self.allow_language_override {
            return None;
        }
        let id = format!("document-language-selector-{}", cx.entity().entity_id());
        let selector = id.clone();
        let effective = self.current_language();
        Some(
            Button::new(id)
                .debug_selector(move || selector.clone())
                .label(effective.as_str())
                .ghost()
                .small()
                .on_click(cx.listener(|view, event: &gpui::ClickEvent, _, cx| {
                    view.open_language_selector(event.position(), cx);
                })),
        )
    }

    fn action_button(
        &self,
        kind: &str,
        label: impl Into<gpui::SharedString>,
        cx: &mut Context<'_, Self>,
        on_click: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> Button {
        let id = format!("document-{kind}-{}", cx.entity().entity_id());
        let selector = id.clone();
        Button::new(id)
            .debug_selector(move || selector.clone())
            .label(label)
            .ghost()
            .small()
            .on_click(cx.listener(move |view, _, _, cx| on_click(view, cx)))
    }

    pub(super) fn wrap_button(&self, cx: &mut Context<'_, Self>) -> AnyElement {
        if self.wrap_locked {
            return div().into_any_element();
        }
        let label = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(crate::i18n::Message::EditorWrap)
            .to_owned();
        self.action_button("wrap-toggle", label, cx, |view, cx| view.toggle_wrap(cx))
            .into_any_element()
    }

    pub(super) fn line_ending_button(&self, cx: &mut Context<'_, Self>) -> Option<Button> {
        if !self.allow_language_override || self.inherently_read_only {
            return None;
        }
        let label = match self.encoding.line_ending {
            slterm_document::LineEnding::Lf => "LF",
            slterm_document::LineEnding::Crlf => "CRLF",
        };
        Some(self.action_button("line-ending", label, cx, |_, cx| {
            cx.emit(DocumentTextEvent::ToggleLineEnding);
        }))
    }

    pub(super) fn read_only_button(&self, cx: &mut Context<'_, Self>) -> Option<Button> {
        if !self.allow_language_override || self.inherently_read_only {
            return None;
        }
        let message = if self.manual_read_only {
            crate::i18n::Message::EditorEditable
        } else {
            crate::i18n::Message::EditorReadOnly
        };
        let label = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned();
        Some(self.action_button("read-only", label, cx, |_, cx| {
            cx.emit(DocumentTextEvent::ToggleManualReadOnly);
        }))
    }

    pub(super) fn save_as_button(&self, cx: &mut Context<'_, Self>) -> Option<Button> {
        if !self.allow_language_override || self.read_only {
            return None;
        }
        let label = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(crate::i18n::Message::EditorSaveAs)
            .to_owned();
        Some(self.action_button("save-as", label, cx, |_, cx| {
            cx.emit(DocumentTextEvent::SaveAs);
        }))
    }

    pub(super) fn system_open_button(&self, cx: &mut Context<'_, Self>) -> Option<Button> {
        if self.automatic_language != LanguageId::Html {
            return None;
        }
        let label = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(crate::i18n::Message::EditorOpenSystem)
            .to_owned();
        Some(self.action_button("system-open", label, cx, |_, cx| {
            cx.emit(DocumentTextEvent::OpenInSystem);
        }))
    }
}
