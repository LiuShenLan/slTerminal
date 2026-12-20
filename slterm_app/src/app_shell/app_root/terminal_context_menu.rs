//! 终端内容右键菜单：复制、粘贴与搜索复用该终端的视图动作。

use gpui::{
    AnyElement, Context, DismissEvent, Focusable as _, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, Point, Window, anchored, deferred, div,
};
use slterm_workspace::TerminalId;

use super::AppRoot;
use super::commands::AppRootError;
use super::menu::{self, MenuAvailability, MenuEntry, MenuSurface};
use crate::app_shell::ui_scale as ui;
use crate::i18n::Message;

impl AppRoot {
    /// 打开终端右键菜单；视图只发位置请求，执行仍回到同一终端实体。
    pub(super) fn open_terminal_context_menu(
        &mut self,
        terminal_id: TerminalId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        if self.tab_list_menu.is_some() {
            self.close_tab_list_menu(window, cx)?;
        }
        if self.tab_context_menu.is_some() {
            self.close_tab_context_menu(window, cx)?;
        }
        if self.terminal_context_menu.is_some() {
            self.close_terminal_context_menu(window, cx)?;
        }
        let project_id = self
            .snapshot
            .terminal(terminal_id)
            .map(|record| record.project_id())
            .ok_or(AppRootError::MissingPanel)?;
        let (panel_id, view) = self
            .terminal_panel(project_id, terminal_id, cx)
            .ok_or(AppRootError::MissingPanel)?;
        let trigger = self
            .panel_focus
            .get(&panel_id)
            .map(super::focus_manager::FocusRegistration::token)
            .ok_or(AppRootError::MissingPanel)?;
        let copy_enabled = view.read(cx).has_selection();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let keybinds = self.keybind_config.clone();
        let root = cx.weak_entity();
        let copy_root = root.clone();
        let paste_root = root.clone();
        let search_root = root.clone();
        let copy_availability = if copy_enabled {
            MenuAvailability::Available
        } else {
            MenuAvailability::Unavailable(Message::TerminalMenuCopyDisabledReason)
        };
        let entries = vec![
            MenuEntry::with_availability(
                copy_availability,
                Message::TerminalMenuCopy,
                "terminal-context-menu-copy",
                move |window, cx| {
                    let _ = copy_root.update(cx, |root, cx| {
                        if let Err(error) = root.terminal_context_menu_copy(window, cx) {
                            log::warn!("终端菜单复制失败: {error}");
                        }
                    });
                },
            ),
            MenuEntry::new(
                Message::TerminalMenuPaste,
                "terminal-context-menu-paste",
                move |window, cx| {
                    let _ = paste_root.update(cx, |root, cx| {
                        if let Err(error) = root.terminal_context_menu_paste(window, cx) {
                            log::warn!("终端菜单粘贴失败: {error}");
                        }
                    });
                },
            ),
            MenuEntry::new(
                Message::TerminalMenuSearch,
                "terminal-context-menu-search",
                move |window, cx| {
                    let _ = search_root.update(cx, |root, cx| {
                        if let Err(error) = root.terminal_context_menu_search(window, cx) {
                            log::warn!("终端菜单搜索失败: {error}");
                        }
                    });
                },
            ),
        ];
        let menu = menu::build_popup_menu(
            window,
            cx,
            language,
            &keybinds,
            MenuSurface::default(),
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
                if let Err(error) = root.close_terminal_context_menu(window, cx) {
                    log::warn!("终端右键菜单收合失败: {error:?}");
                }
            });
        });
        self.terminal_context_menu = Some(super::TerminalContextMenu {
            terminal_id,
            position,
            copy_enabled,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_terminal_context_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.terminal_context_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn render_terminal_context_menu(&self) -> Option<AnyElement> {
        let state = self.terminal_context_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(state.position)
                    .child(
                        div()
                            .debug_selector(|| "terminal-context-menu".to_owned())
                            .child(state.menu.clone()),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// 复制菜单项：与 Ctrl+Shift+C 共用同一选区复制与反馈。
    pub(super) fn terminal_context_menu_copy(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let view = self.take_terminal_menu_view(cx);
        self.close_terminal_context_menu(window, cx)?;
        let Some(view) = view else {
            return Ok(());
        };
        view.update(cx, |view, cx| {
            view.copy_selection(true, window, cx);
        });
        Ok(())
    }

    /// 粘贴菜单项：与快捷键共用同一超限拒绝、确认与括号粘贴编码。
    pub(super) fn terminal_context_menu_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let view = self.take_terminal_menu_view(cx);
        self.close_terminal_context_menu(window, cx)?;
        let Some(view) = view else {
            return Ok(());
        };
        view.update(cx, |view, cx| view.paste(window, cx));
        Ok(())
    }

    /// 搜索菜单项：打开同一终端瞬态搜索。
    pub(super) fn terminal_context_menu_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let view = self.take_terminal_menu_view(cx);
        self.close_terminal_context_menu(window, cx)?;
        let Some(view) = view else {
            return Ok(());
        };
        view.update(cx, |view, cx| view.open_terminal_search(cx));
        Ok(())
    }

    fn take_terminal_menu_view(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::Entity<crate::gpui_terminal::view::TerminalView>> {
        let state = self.terminal_context_menu.as_ref()?;
        let project_id = self
            .snapshot
            .terminal(state.terminal_id)
            .map(|record| record.project_id())?;
        let (_, view) = self.terminal_panel(project_id, state.terminal_id, cx)?;
        Some(view)
    }

    /// 菜单目标仍需对应当前项目中的真实终端面板；失效时渲染帧主动收合。
    pub(super) fn terminal_context_menu_target_valid(
        &self,
        terminal_id: TerminalId,
        cx: &Context<'_, Self>,
    ) -> bool {
        let Some(project_id) = self
            .snapshot
            .terminal(terminal_id)
            .map(|record| record.project_id())
        else {
            return false;
        };
        self.terminal_panel(project_id, terminal_id, cx).is_some()
    }
}
