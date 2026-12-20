//! Editor 语言选择器：使用 AppRoot 唯一的模态焦点与语法共享链。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, DismissEvent, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Point, Subscription, Window, anchored, deferred, div,
};
use gpui_component::menu::PopupMenu;
use slterm_document::LanguageId;
use slterm_workspace::{ProjectId, ViewKey};

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::{FocusError, FocusRegistration};
use super::menu::{self, MenuEntry, MenuSurface};
use crate::app_shell::text_view::DocumentTextView;
use crate::i18n::Message;

/// 当前语言菜单只持展示与焦点资源；覆盖事实仍归对应 Editor ViewState。
pub(super) struct LanguageSelectorMenu {
    pub(super) view_key: ViewKey,
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

impl AppRoot {
    pub(super) fn open_language_selector(
        &mut self,
        project_id: ProjectId,
        view_key: ViewKey,
        view: Entity<DocumentTextView>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        if self.language_selector_menu.is_some() {
            self.close_language_selector_menu(window, cx)?;
        }
        self.sync_focus(window, cx);
        let panel_id = self.panel_for_view(project_id, &view_key, cx)?;
        let trigger = self
            .panel_focus
            .get(&panel_id)
            .map(FocusRegistration::token)
            .ok_or(AppRootError::MissingPanel)?;
        let selected = view.read(cx).language_override();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let automatic_label = language.text(Message::EditorLanguageAuto).to_owned();
        let keybinds = self.keybind_config.clone();
        let root = cx.weak_entity();
        let entries = std::iter::once(None)
            .chain(LanguageId::ALL.into_iter().map(Some))
            .map(|language_override| {
                let debug = language_override.map_or_else(
                    || "app-root-language-menu-item-auto".to_owned(),
                    |language| format!("app-root-language-menu-item-{}", language.as_str()),
                );
                let label = language_override
                    .map(|language| language.as_str().to_owned())
                    .unwrap_or_else(|| automatic_label.clone());
                let root = root.clone();
                let view = view.clone();
                let view_key = view_key.clone();
                MenuEntry::new(label, debug, move |window, cx| {
                    let _ = root.update(cx, |root, cx| {
                        if let Err(error) = root.select_language_override(
                            project_id,
                            view_key.clone(),
                            view.clone(),
                            language_override,
                            window,
                            cx,
                        ) {
                            log::warn!("选择 Editor 语言失败: {error}");
                        }
                    });
                })
                .checked(selected == language_override)
            })
            .collect();
        let menu = menu::build_popup_menu(
            window,
            cx,
            language,
            &keybinds,
            MenuSurface::default().scrollable(),
            entries,
        );
        let registration =
            self.focus_manager
                .register(&menu.focus_handle(cx), trigger, Some(project_id), true)?;
        if let Err(error) =
            self.focus_manager
                .open_modal(trigger, trigger, registration.token(), window, cx)
        {
            let _ = self.focus_manager.unregister(registration.token());
            return Err(error.into());
        }
        let root = cx.weak_entity();
        let dismiss = window.subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
            let _ = root.update(cx, |root, cx| {
                if let Err(error) = root.close_language_selector_menu(window, cx) {
                    log::warn!("语言选择器收合失败: {error:?}");
                }
            });
        });
        self.language_selector_menu = Some(LanguageSelectorMenu {
            view_key,
            position,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    fn select_language_override(
        &mut self,
        project_id: ProjectId,
        view_key: ViewKey,
        view: Entity<DocumentTextView>,
        language_override: Option<LanguageId>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        match &view_key {
            ViewKey::Diff { .. } => self.select_diff_language_override(
                project_id,
                view_key.clone(),
                view,
                language_override,
                window,
                cx,
            ),
            ViewKey::Editor { document_id, .. } => {
                self.close_language_selector_menu(window, cx)?;
                self.panel_for_view(project_id, &view_key, cx)?;
                let language = view.read(cx).effective_language(language_override);
                let syntax = self.document_syntax(*document_id, language)?;
                view.update(cx, |view, cx| {
                    view.apply_language_override(language_override, syntax, cx);
                });
                Ok(())
            }
            _ => Err(AppRootError::MissingPanel),
        }
    }

    /// Diff 侧选择语言：右侧共享语法与左侧固定 HEAD 同步切换。
    pub(super) fn select_diff_language_override(
        &mut self,
        project_id: ProjectId,
        view_key: ViewKey,
        view: Entity<DocumentTextView>,
        language_override: Option<LanguageId>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let ViewKey::Diff { document_id, .. } = &view_key else {
            return Err(AppRootError::MissingPanel);
        };
        let document_id = *document_id;
        self.close_language_selector_menu(window, cx)?;
        let panel = self.panel_for_view(project_id, &view_key, cx)?;
        let language = view.read(cx).effective_language(language_override);
        let syntax = self.document_syntax(document_id, language)?;
        view.update(cx, |view, cx| {
            view.apply_language_override(language_override, syntax, cx);
        });
        let diff = self.diff_view(panel, cx)?;
        diff.update(cx, |diff, cx| {
            diff.apply_language_override(language_override, cx)
        });
        Ok(())
    }

    pub(super) fn close_language_selector_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), FocusError> {
        let Some(state) = self.language_selector_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn render_language_selector_menu(&self) -> Option<AnyElement> {
        let state = self.language_selector_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(state.position)
                    .child(
                        div()
                            .debug_selector(|| "app-root-language-selector-menu".to_owned())
                            .child(state.menu.clone()),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}
