//! 侧栏动作菜单：AppRoot 持有 PopupMenu、焦点模态与收合链，视图只提交共享条目模型。

use gpui::{
    AnyElement, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, Point, Subscription, Window, anchored, deferred, div, point,
};
use gpui_component::menu::PopupMenu;
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::{FocusError, FocusRegistration, FocusToken};
use super::menu::{self, MenuEntry, MenuSurface};
use crate::app_shell::ui_scale as ui;

/// 同一时刻只允许一个侧栏菜单；位置、焦点注册与收合订阅只在打开期间存在。
pub(super) struct SidebarMenuState {
    pub(super) view: SideViewId,
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 已注册焦点模态的弹出菜单：菜单实体、焦点注册与收合订阅同生共死。
pub(super) struct ModalPopup {
    pub(super) menu: Entity<PopupMenu>,
    pub(super) registration: FocusRegistration,
    pub(super) dismiss: Subscription,
}

impl AppRoot {
    /// 唯一模态弹窗安装口：构建菜单、注册焦点模态并订阅收合。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn install_modal_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        surface: MenuSurface,
        entries: Vec<MenuEntry>,
        trigger: FocusToken,
        project_id: Option<slterm_workspace::ProjectId>,
        close: impl Fn(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) -> Result<(), FocusError>
        + 'static,
        failure: &'static str,
    ) -> Result<ModalPopup, AppRootError> {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let keybinds = self.keybind_config.clone();
        let menu = menu::build_popup_menu(window, cx, language, &keybinds, surface, entries);
        let registration = self.focus_manager.register_modal(
            &menu.focus_handle(cx),
            trigger,
            project_id,
            window,
            cx,
        )?;
        let dismiss = super::events::subscribe_popup_dismiss(&menu, window, cx, close, failure);
        Ok(ModalPopup {
            menu,
            registration,
            dismiss,
        })
    }

    /// 取出并收合菜单状态，先还焦再注销注册。
    pub(super) fn close_modal_state<S>(
        &mut self,
        state: Option<S>,
        registration: impl FnOnce(&S) -> &FocusRegistration,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), FocusError> {
        let Some(state) = state else {
            return Ok(());
        };
        self.close_modal_focus(registration(&state), window, cx)
    }

    /// 打开侧栏菜单：先收合旧菜单，再注册焦点模态并聚焦菜单本身。
    pub(super) fn open_sidebar_menu(
        &mut self,
        view: SideViewId,
        position: Option<Point<Pixels>>,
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
        let modal = self.install_modal_popup(
            window,
            cx,
            surface,
            entries,
            trigger,
            None,
            |root, window, cx| root.close_sidebar_menu(window, cx),
            "侧栏菜单收合失败",
        )?;
        self.sidebar_menu = Some(SidebarMenuState {
            view,
            position: position.unwrap_or_else(|| window.mouse_position()),
            menu: modal.menu,
            registration: modal.registration,
            _dismiss: modal.dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_sidebar_menu(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> Result<(), FocusError> {
        let state = self.sidebar_menu.take();
        self.close_modal_state(state, |state| &state.registration, window, cx)
    }

    pub(super) fn render_sidebar_menu(&self) -> Option<AnyElement> {
        let state = self.sidebar_menu.as_ref()?;
        Some(render_anchored_popup(
            Some(state.position),
            point(ui::px(0.0), ui::px(0.0)),
            format!("{}-menu", side_view_slug(state.view)),
            state.menu.clone(),
        ))
    }
}

/// 锚定菜单统一渲染：窗口边距、位置与前置优先级只在单点维护。
pub(super) fn render_anchored_popup(
    position: Option<Point<Pixels>>,
    offset: Point<Pixels>,
    selector: String,
    menu: Entity<PopupMenu>,
) -> AnyElement {
    let mut anchor = anchored().snap_to_window_with_margin(ui::px(8.0));
    anchor = match position {
        Some(position) => anchor.position(position),
        None => anchor.offset(offset),
    };
    deferred(anchor.child(div().debug_selector(move || selector.clone()).child(menu)))
        .with_priority(1)
        .into_any_element()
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
