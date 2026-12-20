//! 侧栏动作菜单：AppRoot 持有 PopupMenu、焦点模态与收合链，视图只提交共享条目模型。

use gpui::{
    AnyElement, DismissEvent, Entity, Focusable as _, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Subscription, Window, anchored, deferred, div,
};
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::{FocusError, FocusRegistration};
use super::menu::{self, MenuEntry, MenuSurface};
use crate::app_shell::ui_scale as ui;

/// 同一时刻只允许一个侧栏菜单；位置、焦点注册与收合订阅只在打开期间存在。
pub(super) struct SidebarMenuState {
    pub(super) view: SideViewId,
    position: gpui::Point<gpui::Pixels>,
    menu: Entity<gpui_component::menu::PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

impl AppRoot {
    /// 打开侧栏菜单：先收合旧菜单，再注册焦点模态并聚焦菜单本身。
    pub(super) fn open_sidebar_menu(
        &mut self,
        view: SideViewId,
        position: Option<gpui::Point<gpui::Pixels>>,
        entries: Vec<MenuEntry>,
        view_focus: Option<gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if entries.is_empty() {
            return Ok(());
        }
        if self.sidebar_menu.is_some() {
            self.close_sidebar_menu(window, cx)?;
        }
        let trigger = self
            .side_view_focus
            .get(&view)
            .map(FocusRegistration::token)
            .unwrap_or_else(|| self.focus_manager.workspace_token());
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let keybinds = self.keybind_config.clone();
        let close_root = cx.weak_entity();
        let surface = MenuSurface::default()
            .scrollable()
            .action_context(view_focus)
            .before_action(move |window, cx| {
                let _ = close_root.update(cx, |root, cx| {
                    if let Err(error) = root.close_sidebar_menu(window, cx) {
                        log::warn!("侧栏菜单动作前收合失败: {error:?}");
                    }
                });
            });
        let menu = menu::build_popup_menu(window, cx, language, &keybinds, surface, entries);
        let registration =
            self.focus_manager
                .register(&menu.focus_handle(cx), trigger, None, true)?;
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
                if let Err(error) = root.close_sidebar_menu(window, cx) {
                    log::warn!("侧栏菜单收合失败: {error:?}");
                }
            });
        });
        self.sidebar_menu = Some(SidebarMenuState {
            view,
            position: position.unwrap_or_else(|| window.mouse_position()),
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_sidebar_menu(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> Result<(), FocusError> {
        let Some(state) = self.sidebar_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn render_sidebar_menu(&self) -> Option<AnyElement> {
        let state = self.sidebar_menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(state.position)
                    .child(
                        div()
                            .debug_selector(|| format!("{}-menu", side_view_slug(state.view)))
                            .child(state.menu.clone()),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// 每个视图固定的菜单调试前缀，测试与可访问性共用同一标识。
pub(super) fn side_view_slug(view: SideViewId) -> &'static str {
    match view {
        SideViewId::Nav => "nav",
        SideViewId::AgentHistory => "agent-history",
        SideViewId::Explorer => "explorer",
        SideViewId::Commit => "commit",
        SideViewId::AgentFiles => "agent-files",
    }
}
