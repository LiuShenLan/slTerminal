//! 运行面板宿主：稳定视图键绑定封闭的终端或文档实体。

use gpui::{
    AnyElement, AnyView, App, Entity, FocusHandle, Focusable as _, IntoElement as _, Subscription,
    ViewElement,
};
use slterm_workspace::{PanelId, ViewKey};

use crate::app_shell::markdown::MarkdownView;
use crate::app_shell::text_view::{DocumentTextView, PagedTextView};
use crate::gpui_terminal::view::TerminalView;

use super::document_recovery::DocumentRecoveryView;
use super::panel_render_guard::{GuardedPanelView, PanelRenderGuard};

pub(crate) struct EditorContent {
    pub(crate) view: Entity<DocumentTextView>,
    _save_subscription: Subscription,
}

impl EditorContent {
    #[allow(dead_code)] // 消费点归 Diff 复合视图保留保存订阅。
    pub(crate) fn into_parts(self) -> (Entity<DocumentTextView>, Subscription) {
        (self.view, self._save_subscription)
    }

    pub(crate) fn new(view: Entity<DocumentTextView>, save_subscription: Subscription) -> Self {
        Self {
            view,
            _save_subscription: save_subscription,
        }
    }
}

pub(crate) struct MarkdownContent {
    pub(crate) view: Entity<MarkdownView>,
    _save_subscription: Subscription,
}

impl MarkdownContent {
    pub(crate) fn new(view: Entity<MarkdownView>, save_subscription: Subscription) -> Self {
        Self {
            view,
            _save_subscription: save_subscription,
        }
    }
}

pub(crate) enum PanelContent {
    Terminal(Entity<TerminalView>),
    Editor(EditorContent),
    Markdown(MarkdownContent),
    #[allow(dead_code)] // 消费点归共享 Document Diff 面板。
    Diff(Entity<super::diff::DiffView>),
    Paged(Entity<PagedTextView>),
    GitShow(Entity<super::git_show::GitShowView>),
    Recovery(Entity<DocumentRecoveryView>),
    Settings(Entity<super::settings_overlay::SettingsView>),
}

pub(crate) struct PanelHost {
    pub(crate) id: PanelId,
    pub(crate) view_key: ViewKey,
    pub(crate) content: PanelContent,
    pub(super) render_guard: PanelRenderGuard,
}

impl PanelHost {
    pub(crate) fn new(id: PanelId, view_key: ViewKey, content: PanelContent) -> Self {
        Self {
            id,
            view_key,
            content,
            render_guard: PanelRenderGuard::new(),
        }
    }

    /// 面板内容被外部重载或恢复替换时清除故障态。
    pub(crate) fn replace_content(&mut self, content: PanelContent) {
        self.content = content;
        self.render_guard.reset();
    }

    pub(crate) fn render_element(&self) -> AnyElement {
        let inner: AnyView = match &self.content {
            PanelContent::Terminal(view) => view.clone().into(),
            PanelContent::Editor(editor) => editor.view.clone().into(),
            PanelContent::Markdown(markdown) => markdown.view.clone().into(),
            PanelContent::Diff(view) => view.clone().into(),
            PanelContent::Paged(view) => view.clone().into(),
            PanelContent::GitShow(view) => view.clone().into(),
            PanelContent::Recovery(view) => view.clone().into(),
            PanelContent::Settings(view) => view.clone().into(),
        };
        ViewElement::new(GuardedPanelView::new(inner, self.render_guard.clone())).into_any_element()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn request_render_panic_for_test(&self) {
        self.render_guard.request_panic_for_test();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn render_failed_for_test(&self) -> bool {
        self.render_guard.is_failed()
    }
    pub(crate) fn terminal(&self) -> Option<&Entity<TerminalView>> {
        match &self.content {
            PanelContent::Terminal(terminal) => Some(terminal),
            _ => None,
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn paged(&self) -> Option<&Entity<PagedTextView>> {
        match &self.content {
            PanelContent::Paged(view) => Some(view),
            _ => None,
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn editor(&self) -> Option<&Entity<DocumentTextView>> {
        match &self.content {
            PanelContent::Editor(editor) => Some(&editor.view),
            _ => None,
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn markdown(&self) -> Option<&Entity<MarkdownView>> {
        match &self.content {
            PanelContent::Markdown(markdown) => Some(&markdown.view),
            _ => None,
        }
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.content {
            PanelContent::Terminal(terminal) => terminal.read(cx).focus_handle.clone(),
            PanelContent::Editor(editor) => editor.view.read(cx).focus_handle(cx),
            PanelContent::Markdown(markdown) => markdown.view.read(cx).focus_handle(cx),
            PanelContent::Diff(view) => view.read(cx).focus_handle(cx),
            PanelContent::Paged(paged) => paged.read(cx).focus_handle(cx),
            PanelContent::GitShow(view) => view.read(cx).focus_handle(cx),
            PanelContent::Recovery(recovery) => recovery.read(cx).focus_handle.clone(),
            PanelContent::Settings(view) => view.read(cx).focus_handle.clone(),
        }
    }
}
