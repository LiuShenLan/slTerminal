//! 侧栏动作菜单单点：AppRoot 持有 PopupMenu、焦点模态与收合链，视图只提交条目模型。

use gpui::{
    AnyElement, ClickEvent, DismissEvent, Entity, Focusable as _, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, anchored, deferred, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::{FocusError, FocusRegistration};
use crate::app_shell::ui_scale as ui;
use crate::i18n::Message;

/// 菜单动作回调：菜单在动作前先收合并还焦，再把事件交回视图。
pub(super) type SidebarMenuAction = Box<dyn Fn(&mut Window, &mut gpui::App)>;

/// 菜单条目：视图只声明文案、启用条件与动作，表面与焦点归 AppRoot。
pub(super) struct SidebarMenuEntry {
    label: Message,
    debug: &'static str,
    enabled: bool,
    disabled_reason: Option<Message>,
    danger: bool,
    shortcut: Option<super::command_registry::CommandId>,
    on_click: SidebarMenuAction,
}

impl SidebarMenuEntry {
    pub(super) fn new(
        label: Message,
        debug: &'static str,
        on_click: impl Fn(&mut Window, &mut gpui::App) + 'static,
    ) -> Self {
        Self {
            label,
            debug,
            enabled: true,
            disabled_reason: None,
            danger: false,
            shortcut: None,
            on_click: Box::new(on_click),
        }
    }

    pub(super) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(super) fn disabled_reason(mut self, reason: Message) -> Self {
        self.disabled_reason = Some(reason);
        self
    }

    pub(super) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(super) fn shortcut(mut self, command: super::command_registry::CommandId) -> Self {
        self.shortcut = Some(command);
        self
    }
}

/// 同一时刻只允许一个侧栏菜单；位置、焦点注册与收合订阅只在打开期间存在。
pub(super) struct SidebarMenuState {
    pub(super) view: SideViewId,
    position: gpui::Point<gpui::Pixels>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

impl AppRoot {
    /// 打开侧栏菜单：先收合旧菜单，再注册焦点模态并聚焦菜单本身。
    pub(super) fn open_sidebar_menu(
        &mut self,
        view: SideViewId,
        position: Option<gpui::Point<gpui::Pixels>>,
        entries: Vec<SidebarMenuEntry>,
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
        let action_context = view_focus;
        let root = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            let mut menu = menu.scrollable(true);
            if let Some(context) = action_context.clone() {
                menu = menu.action_context(context);
            }
            for entry in entries {
                menu = menu.item(entry.into_popup_item(language, &keybinds, root.clone()));
            }
            menu
        });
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

impl SidebarMenuEntry {
    fn into_popup_item(
        self,
        language: crate::i18n::UiLanguage,
        keybinds: &super::keybind_config::KeybindConfig,
        root: gpui::WeakEntity<AppRoot>,
    ) -> PopupMenuItem {
        let SidebarMenuEntry {
            label,
            debug,
            enabled,
            disabled_reason,
            danger,
            shortcut,
            on_click,
        } = self;
        let text = shortcut
            .map(|command| {
                super::menu_shortcuts::shortcut_label(language, label, keybinds, command)
            })
            .unwrap_or_else(|| SharedString::from(language.text(label)));
        let reason = disabled_reason.map(|reason| SharedString::from(language.text(reason)));
        PopupMenuItem::element(move |_, cx| {
            let theme = cx.theme();
            let color = if !enabled {
                theme.muted_foreground
            } else if danger {
                theme.danger
            } else {
                theme.popover_foreground
            };
            let aria = text.to_string();
            let mut item = div()
                .id(debug)
                .aria_label(aria.clone())
                .debug_selector(move || debug.to_owned())
                .flex()
                .flex_col()
                .gap_0p5()
                .text_color(color)
                .child(div().child(text.clone()));
            if let Some(reason) = reason.as_ref() {
                let reason_id = format!("{debug}-reason");
                item = item.child(
                    div()
                        .debug_selector(move || reason_id.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(reason.clone()),
                );
            }
            item.into_any_element()
        })
        .disabled(!enabled)
        .on_click(move |_: &ClickEvent, window, cx| {
            let _ = root.update(cx, |root, cx| {
                if let Err(error) = root.close_sidebar_menu(window, cx) {
                    log::warn!("侧栏菜单动作前收合失败: {error:?}");
                }
            });
            on_click(window, cx);
        })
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
