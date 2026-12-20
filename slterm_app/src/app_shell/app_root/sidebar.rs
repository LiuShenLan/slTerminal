//! 生产侧栏：活动栏与双槽只读取 SideViewHost 的组织状态和实体。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, DismissEvent, Focusable as _, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Point,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, WeakEntity, Window, anchored,
    deferred, div, point, px,
};
use gpui_component::{ActiveTheme as _, Icon, IconName};
use slterm_sidebar::{ButtonMovement, ButtonPlacement, SideSlot, SidebarState, SidebarTransition};
use slterm_workspace::SideViewId;

use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

use super::command_registry::{CommandId, CommandParameters, CommandSource, CommandTarget};
use super::menu::{self, MenuAvailability, MenuEntry, MenuSurface};
pub(super) use super::sidebar_drag::SideButtonDropTarget;
use super::sidebar_drag::{
    SideButtonDragGeometry, effective_ratio, side_button_drop_target, side_button_insertion_y,
    side_drag_threshold_passed, side_slot_bounds,
};
use super::{
    ActivateSideButton, AdjustSidebarRatioDown, AdjustSidebarRatioDownLarge, AdjustSidebarRatioUp,
    AdjustSidebarRatioUpLarge, AdjustSidebarWidthLeft, AdjustSidebarWidthLeftLarge,
    AdjustSidebarWidthRight, AdjustSidebarWidthRightLarge, AppRoot, FocusFirstSideButton,
    FocusLastSideButton, FocusNextSideButton, FocusPreviousSideButton, OpenSideButtonMenu,
    ResetSidebarRatio, ResetSidebarWidth, SideButtonMenu, SidebarDivider, SidebarDrag,
};

pub(super) const ACTIVITY_BAR_WIDTH: f32 = 46.0;
pub(super) const ACTIVITY_BAR_KEY_CONTEXT: &str = "ActivityBar";
pub(super) const SIDEBAR_WIDTH_KEY_CONTEXT: &str = "SidebarWidthDivider";
pub(super) const SIDEBAR_RATIO_KEY_CONTEXT: &str = "SidebarRatioDivider";
const PROJECT_MIN_WIDTH: f32 = 200.0;
pub(super) const SIDE_SLOT_MIN_HEIGHT: f32 = 120.0;
pub(super) const DUAL_SLOT_MIN_HEIGHT: f32 = SIDE_SLOT_MIN_HEIGHT * 2.0 + slterm_split::DIVIDER_GAP;

/// 活动栏图标的封闭来源：组件库图标或自有编译期资产路径。
#[derive(Clone)]
pub(super) enum SideViewIcon {
    Component(IconName),
    Asset(&'static str),
}

/// 侧栏视图的单一描述表：图标、菜单标签与无障碍名称共用同一注册点。
pub(super) struct SideViewDescriptor {
    pub(super) id: SideViewId,
    pub(super) icon: SideViewIcon,
    pub(super) label: Message,
}

pub(super) const SIDE_VIEW_DESCRIPTORS: [SideViewDescriptor; 5] = [
    SideViewDescriptor {
        id: SideViewId::Nav,
        icon: SideViewIcon::Asset("icons/side-view-nav.svg"),
        label: Message::SidebarViewNav,
    },
    SideViewDescriptor {
        id: SideViewId::AgentHistory,
        icon: SideViewIcon::Asset("icons/side-view-agent-history.svg"),
        label: Message::SidebarViewAgentHistory,
    },
    SideViewDescriptor {
        id: SideViewId::Explorer,
        icon: SideViewIcon::Component(IconName::FolderOpen),
        label: Message::SidebarViewExplorer,
    },
    SideViewDescriptor {
        id: SideViewId::Commit,
        icon: SideViewIcon::Asset("icons/side-view-commit.svg"),
        label: Message::SidebarViewCommit,
    },
    SideViewDescriptor {
        id: SideViewId::AgentFiles,
        icon: SideViewIcon::Component(IconName::Bot),
        label: Message::SidebarViewAgentFiles,
    },
];

/// 描述符图标统一渲染：组件库图标与自有 SVG 共用尺寸与文字色。
pub(super) fn side_view_icon(icon: &SideViewIcon, color: Hsla) -> gpui::AnyElement {
    match icon {
        SideViewIcon::Component(icon) => Icon::new(icon.clone())
            .size(ui::px(15.0))
            .text_color(color)
            .into_any_element(),
        SideViewIcon::Asset(path) => gpui::svg()
            .path(*path)
            .size(ui::px(15.0))
            .text_color(color)
            .into_any_element(),
    }
}

pub(super) fn side_view_descriptor(view: SideViewId) -> &'static SideViewDescriptor {
    SIDE_VIEW_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.id == view)
        .expect("封闭 SideViewId 必须登记描述")
}

pub(super) fn divider_is_visible(state: &SidebarState, divider: SidebarDivider) -> bool {
    match divider {
        SidebarDivider::Width => state.is_visible(),
        SidebarDivider::Ratio => {
            state.is_visible()
                && SideSlot::ALL
                    .into_iter()
                    .all(|slot| state.open_view(slot).is_some())
        }
    }
}

/// 活动栏键盘焦点使用主题强调色，与打开态底色区分。
pub(super) fn side_button_focus_style(accent: Hsla) -> StyleRefinement {
    StyleRefinement::default().border_1().border_color(accent)
}

pub(super) enum SideButtonNavigation {
    Next,
    Previous,
    First,
    Last,
}

#[derive(Clone, Copy)]
pub(super) enum SideButtonCommand {
    Reorder(ButtonMovement),
    MoveToOtherSlot,
    MoveToSlot {
        slot: SideSlot,
        placement: ButtonPlacement,
        open_if_empty: bool,
    },
    RestoreHidden,
    Hide,
    ResetOrder,
}

fn side_button_command_parts(command: SideButtonCommand) -> (CommandId, Option<CommandParameters>) {
    match command {
        SideButtonCommand::Reorder(movement) => (
            CommandId::ReorderSideButton,
            Some(CommandParameters::SideButtonMovement(movement)),
        ),
        SideButtonCommand::MoveToOtherSlot => (CommandId::MoveSideButtonToOtherSlot, None),
        SideButtonCommand::MoveToSlot {
            slot,
            placement,
            open_if_empty,
        } => (
            CommandId::MoveSideButtonToSlot,
            Some(CommandParameters::SideButtonPlacement {
                slot,
                placement,
                open_if_empty,
            }),
        ),
        SideButtonCommand::RestoreHidden => (CommandId::RestoreHiddenSideButtons, None),
        SideButtonCommand::Hide => (CommandId::HideSideButton, None),
        SideButtonCommand::ResetOrder => (CommandId::ResetSideButtonOrder, None),
    }
}

#[derive(Clone, Copy)]
pub(super) enum SidebarGeometryCommand {
    SetWidth(u32),
    ResetWidth,
    SetRatio(f32),
    ResetRatio,
}

impl AppRoot {
    /// 动作布局校验与渲染共用实际侧栏占宽；窗口压缩只影响本次绘制。
    pub(super) fn visible_sidebar_width(&self, viewport_width: f32) -> f32 {
        let state = self.side_views.state();
        if !state.is_visible() {
            return 0.0;
        }
        let available = (viewport_width
            - ui::px(ACTIVITY_BAR_WIDTH).as_f32()
            - ui::px(PROJECT_MIN_WIDTH).as_f32())
        .max(0.0);
        (f32::from(state.width()) * ui::ui_scale()).min(available)
    }

    fn execute_sidebar_action(
        &mut self,
        id: CommandId,
        target: CommandTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(error) =
            self.execute_command(id, CommandSource::Keyboard, target, None, window, cx)
        {
            log::warn!("侧栏键盘命令失败: {error}");
        }
    }

    pub(super) fn adjust_sidebar_width(
        &mut self,
        delta: f32,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let logical =
            self.visible_sidebar_width(f32::from(window.viewport_size().width)) / ui::ui_scale();
        self.change_sidebar_geometry(
            SidebarGeometryCommand::SetWidth((logical + delta).round().max(0.0) as u32),
            cx,
        )
    }

    pub(super) fn adjust_sidebar_ratio(
        &mut self,
        delta: f32,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let visible = effective_ratio(
            self.side_views.state(),
            super::content_viewport_size(window).height,
        );
        self.change_sidebar_geometry(SidebarGeometryCommand::SetRatio(visible + delta), cx)
    }

    pub(super) fn focused_side_view(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<SideViewId> {
        SideViewId::ALL.into_iter().find(|view| {
            self.side_views
                .instance(*view)
                .and_then(|instance| instance.read(cx).focus_handle.as_ref())
                .is_some_and(|focus| focus.contains_focused(window, cx))
        })
    }

    pub(super) fn focused_side_button(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<SideViewId> {
        let focused = window.focused(cx)?;
        SideViewId::ALL.into_iter().find(|view| {
            self.side_buttons
                .get(view)
                .is_some_and(|button| button.handle == focused)
        })
    }

    fn focused_sidebar_divider(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<SidebarDivider> {
        let focused = window.focused(cx)?;
        [SidebarDivider::Width, SidebarDivider::Ratio]
            .into_iter()
            .find(|divider| {
                self.side_dividers
                    .get(divider)
                    .is_some_and(|separator| separator.handle == focused)
            })
    }

    fn focus_side_button(
        &mut self,
        view: SideViewId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let token = self.side_buttons[&view].registration.token();
        self.focus_manager.request_focus(token, window, cx)
    }

    pub(super) fn focus_activity_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let focused_view = self.focused_side_view(window, cx);
        self.sync_focus(window, cx);
        let state = self.side_views.state();
        let target = focused_view
            .filter(|view| state.button_is_visible(*view))
            .or_else(|| {
                state
                    .visible_buttons()
                    .into_iter()
                    .find(|view| state.open_slot(*view).is_some())
            })
            .or_else(|| state.visible_buttons().first().copied());
        if let Some(view) = target {
            self.focus_side_button(view, window, cx)?;
        }
        Ok(())
    }

    pub(super) fn navigate_side_buttons(
        &mut self,
        navigation: SideButtonNavigation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let current = self.focused_side_button(window, cx);
        let buttons = self.side_views.state().visible_buttons();
        if buttons.is_empty() {
            return Ok(());
        }
        let current =
            current.and_then(|view| buttons.iter().position(|candidate| *candidate == view));
        let last = buttons.len() - 1;
        let index = match navigation {
            SideButtonNavigation::Next => current.map_or(0, |index| (index + 1).min(last)),
            SideButtonNavigation::Previous => current.map_or(0, |index| index.saturating_sub(1)),
            SideButtonNavigation::First => 0,
            SideButtonNavigation::Last => last,
        };
        self.focus_side_button(buttons[index], window, cx)?;
        Ok(())
    }

    fn side_button_menu_entry(
        root: &WeakEntity<Self>,
        message: Message,
        debug: &'static str,
        view: SideViewId,
        command: SideButtonCommand,
        availability: MenuAvailability,
    ) -> MenuEntry {
        let root = root.clone();
        let id = side_button_command_parts(command).0;
        MenuEntry::with_availability(availability, message, debug, move |window, cx| {
            let _ = root.update(cx, |this, cx| {
                let (id, parameters) = side_button_command_parts(command);
                if let Err(error) = this.execute_command(
                    id,
                    CommandSource::Menu,
                    CommandTarget::SideButton(view),
                    parameters,
                    window,
                    cx,
                ) {
                    log::warn!("侧栏菜单命令失败: {error}");
                }
            });
        })
        .shortcut(id)
    }

    fn build_side_button_menu(
        view: SideViewId,
        target_slot: SideSlot,
        has_hidden: bool,
        at_top: bool,
        at_bottom: bool,
        root: WeakEntity<Self>,
    ) -> Vec<MenuEntry> {
        let move_message = match target_slot {
            SideSlot::Upper => Message::SidebarButtonMoveUpper,
            SideSlot::Lower => Message::SidebarButtonMoveLower,
        };
        let mut entries = Vec::new();
        for (message, debug, command, availability) in [
            (
                Message::SidebarButtonMoveUp,
                "app-root-side-button-menu-move-up",
                SideButtonCommand::Reorder(ButtonMovement::Up),
                if at_top {
                    MenuAvailability::Unavailable(Message::SidebarButtonMoveUpDisabled)
                } else {
                    MenuAvailability::Available
                },
            ),
            (
                Message::SidebarButtonMoveDown,
                "app-root-side-button-menu-move-down",
                SideButtonCommand::Reorder(ButtonMovement::Down),
                if at_bottom {
                    MenuAvailability::Unavailable(Message::SidebarButtonMoveDownDisabled)
                } else {
                    MenuAvailability::Available
                },
            ),
            (
                Message::SidebarButtonMoveTop,
                "app-root-side-button-menu-move-top",
                SideButtonCommand::Reorder(ButtonMovement::Top),
                if at_top {
                    MenuAvailability::Unavailable(Message::SidebarButtonMoveUpDisabled)
                } else {
                    MenuAvailability::Available
                },
            ),
            (
                Message::SidebarButtonMoveBottom,
                "app-root-side-button-menu-move-bottom",
                SideButtonCommand::Reorder(ButtonMovement::Bottom),
                if at_bottom {
                    MenuAvailability::Unavailable(Message::SidebarButtonMoveDownDisabled)
                } else {
                    MenuAvailability::Available
                },
            ),
            (
                move_message,
                "app-root-side-button-menu-move-other-slot",
                SideButtonCommand::MoveToOtherSlot,
                MenuAvailability::Available,
            ),
            (
                Message::SidebarButtonRemove,
                "app-root-side-button-menu-remove",
                SideButtonCommand::Hide,
                MenuAvailability::Available,
            ),
        ] {
            entries.push(Self::side_button_menu_entry(
                &root,
                message,
                debug,
                view,
                command,
                availability,
            ));
        }
        entries.push(MenuEntry::separator());
        entries.push(Self::side_button_menu_entry(
            &root,
            Message::SidebarButtonResetOrder,
            "app-root-side-button-menu-reset-order",
            view,
            SideButtonCommand::ResetOrder,
            MenuAvailability::Available,
        ));
        if has_hidden {
            entries.push(Self::side_button_menu_entry(
                &root,
                Message::SidebarButtonRestoreRemoved,
                "app-root-side-button-menu-restore-removed",
                view,
                SideButtonCommand::RestoreHidden,
                MenuAvailability::Available,
            ));
        }
        entries
    }

    /// 键盘与右键共用同一个菜单实体和收合订阅。
    pub(super) fn open_side_button_menu(
        &mut self,
        view: SideViewId,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.side_button_menu.is_some() {
            self.close_side_button_menu(window, cx)?;
        }
        self.focus_side_button(view, window, cx)?;
        let button = &self.side_buttons[&view];
        let trigger = button.registration.token();
        let slot = self.side_views.state().button_slot(view);
        let buttons = self.side_views.state().buttons(slot);
        let at_top = buttons.first() == Some(&view);
        let at_bottom = buttons.last() == Some(&view);
        let target_slot = match slot {
            SideSlot::Upper => SideSlot::Lower,
            SideSlot::Lower => SideSlot::Upper,
        };
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let has_hidden = self.side_views.state().has_hidden_buttons();
        let root = cx.weak_entity();
        let keybinds = self.keybind_config.clone();
        let entries =
            Self::build_side_button_menu(view, target_slot, has_hidden, at_top, at_bottom, root);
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
            let _ = root.update(cx, |this, cx| {
                if let Err(error) = this.close_side_button_menu(window, cx) {
                    log::warn!("按钮菜单关闭失败: {error:?}");
                }
            });
        });
        self.side_button_menu = Some(SideButtonMenu {
            view,
            position,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    fn close_side_button_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.side_button_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn settings_menu_entry(
        root: &WeakEntity<Self>,
        message: Message,
        debug: &'static str,
        command: CommandId,
    ) -> MenuEntry {
        let root = root.clone();
        MenuEntry::new(message, debug, move |window, cx| {
            let _ = root.update(cx, |this, cx| {
                if let Err(error) = this.execute_command(
                    command,
                    CommandSource::Menu,
                    CommandTarget::SideButton(SideViewId::Nav),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("设置按钮菜单命令失败: {error}");
                }
            });
        })
        .shortcut(command)
    }

    /// 固定设置按钮右键菜单：恢复已移除入口与重置可见入口顺序。
    pub(super) fn open_settings_button_menu(
        &mut self,
        position: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.settings_button_menu.is_some() {
            self.close_settings_button_menu(window, cx)?;
        }
        let trigger = self.settings_button_focus.registration.token();
        self.focus_manager.request_focus(trigger, window, cx)?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let has_hidden = self.side_views.state().has_hidden_buttons();
        let has_visible = !self.side_views.state().visible_buttons().is_empty();
        let root = cx.weak_entity();
        let keybinds = self.keybind_config.clone();
        let mut entries = Vec::new();
        if has_hidden {
            entries.push(Self::settings_menu_entry(
                &root,
                Message::SidebarOrganizationRestore,
                "app-root-settings-menu-restore",
                CommandId::RestoreHiddenSideButtons,
            ));
        }
        if has_visible {
            entries.push(Self::settings_menu_entry(
                &root,
                Message::SidebarOrganizationReset,
                "app-root-settings-menu-reset",
                CommandId::ResetSideButtonOrder,
            ));
        }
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
            let _ = root.update(cx, |this, cx| {
                if let Err(error) = this.close_settings_button_menu(window, cx) {
                    log::warn!("设置按钮菜单关闭失败: {error:?}");
                }
            });
        });
        self.settings_button_menu = Some(super::SettingsButtonMenu {
            position: Some(position),
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    fn close_settings_button_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.settings_button_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn render_settings_button_menu(&self) -> Option<AnyElement> {
        let state = self.settings_button_menu.as_ref()?;
        let mut anchor = anchored().snap_to_window_with_margin(ui::px(8.0));
        anchor = match state.position {
            Some(position) => anchor.position(position),
            None => anchor.offset(point(ui::px(34.0), ui::px(0.0))),
        };
        Some(
            deferred(
                anchor.child(
                    div()
                        .debug_selector(|| "app-root-settings-menu".to_owned())
                        .child(state.menu.clone()),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    pub(super) fn organize_side_button(
        &mut self,
        view: SideViewId,
        command: SideButtonCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        self.close_side_button_menu(window, cx)?;
        self.close_settings_button_menu(window, cx)?;
        self.sync_focus(window, cx);
        let previous_state = self.side_views.state().clone();
        let control = self.side_view_persistence.controller(cx);
        let transition = match command {
            SideButtonCommand::Reorder(movement) => self.side_views.reorder_button(view, movement),
            SideButtonCommand::MoveToOtherSlot => {
                let target = match self.side_views.state().button_slot(view) {
                    SideSlot::Upper => SideSlot::Lower,
                    SideSlot::Lower => SideSlot::Upper,
                };
                match self.side_views.move_button_to_slot(
                    view,
                    target,
                    ButtonPlacement::End,
                    control,
                ) {
                    Ok(transition) => transition,
                    Err(error) => {
                        return Err(error.into());
                    }
                }
            }
            SideButtonCommand::MoveToSlot {
                slot,
                placement,
                open_if_empty,
            } => self
                .side_views
                .place_button(view, slot, placement, open_if_empty, control)?,
            SideButtonCommand::RestoreHidden => self.side_views.restore_hidden_buttons(control),
            SideButtonCommand::Hide => self.side_views.set_button_hidden(view, true, control),
            SideButtonCommand::ResetOrder => self.side_views.reset_button_order(),
        };
        let button_return = matches!(command, SideButtonCommand::Hide).then_some(view);
        self.apply_sidebar_effects(transition, None, button_return, &previous_state, window, cx)?;
        Ok(())
    }

    fn render_side_button_menu(&self, view: SideViewId) -> Option<AnyElement> {
        let state = self
            .side_button_menu
            .as_ref()
            .filter(|state| state.view == view)?;
        let mut anchor = anchored().snap_to_window_with_margin(ui::px(8.0));
        anchor = match state.position {
            Some(position) => anchor.position(position),
            None => anchor.offset(point(ui::px(34.0), ui::px(0.0))),
        };
        Some(
            deferred(
                anchor.child(
                    div()
                        .debug_selector(|| "app-root-side-button-menu".to_owned())
                        .child(state.menu.clone()),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Host 已提交实体转换；这里统一协调弱焦点节点、还焦和组织状态落盘。
    fn apply_sidebar_effects(
        &mut self,
        transition: SidebarTransition,
        focused_before: Option<SideViewId>,
        button_return: Option<SideViewId>,
        previous_state: &SidebarState,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let mut first_error = None;
        self.sidebar_drag = None;
        self.side_button_drag = None;
        let divider_return = self
            .focused_sidebar_divider(window, cx)
            .filter(|divider| !divider_is_visible(self.side_views.state(), *divider))
            .and_then(|_| {
                transition.closed.first().copied().or_else(|| {
                    SideSlot::ALL
                        .into_iter()
                        .find_map(|slot| previous_state.open_view(slot))
                })
            });
        let return_from = focused_before
            .filter(|view| transition.closed.contains(view) || !transition.is_visible)
            .or(divider_return);
        for view in &transition.closed {
            let registration = self
                .side_view_focus
                .remove(view)
                .expect("关闭的 SideView 必须持有焦点注册");
            if let Err(error) = self.focus_manager.unregister(registration.token())
                && first_error.is_none()
            {
                first_error = Some(error.into());
            }
        }
        if transition
            .closed
            .contains(&slterm_workspace::SideViewId::Nav)
        {
            self.cleanup_nav_rename_focus(cx);
        }
        for view in transition.opened.iter().copied() {
            let handle = self
                .side_views
                .instance(view)
                .and_then(|instance| instance.read(cx).focus_handle.clone())
                .expect("生产 SideView 必须在注册前安装焦点句柄");
            let parent = self.focus_manager.workspace_token();
            let registration =
                match self
                    .focus_manager
                    .register(&handle, parent, None, transition.is_visible)
                {
                    Ok(registration) => registration,
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error.into());
                        }
                        continue;
                    }
                };
            let previous = self.side_view_focus.insert(view, registration);
            debug_assert!(previous.is_none());
        }
        if let Err(error) = self.sync_sidebar_focus_visibility()
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if self.side_views.state() != previous_state {
            self.side_view_persistence
                .save_sidebar_state(self.side_views.state());
        }
        // 新实例创建后立即接线；根未变时零副作用。
        self.sync_side_view_roots(window, cx);

        if let Some(view) = transition.focus {
            if let Some(registration) = self.side_view_focus.get(&view) {
                if let Err(error) =
                    self.focus_manager
                        .request_focus(registration.token(), window, cx)
                    && first_error.is_none()
                {
                    first_error = Some(error.into());
                }
            } else if first_error.is_none() {
                first_error = Some(super::focus_manager::FocusError::Unavailable.into());
            }
        } else if let Some(view) = return_from {
            let token = self
                .side_views
                .state()
                .button_is_visible(view)
                .then_some(view)
                .or_else(|| self.side_views.state().visible_buttons().first().copied())
                .and_then(|view| self.side_buttons.get(&view))
                .map(|button| button.registration.token())
                .unwrap_or_else(|| self.focus_manager.workspace_token());
            if let Err(error) = self.focus_manager.restore_focus(&[token], window, cx)
                && first_error.is_none()
            {
                first_error = Some(error.into());
            }
        } else if let Some(view) =
            button_return.filter(|view| !self.side_views.state().button_is_visible(*view))
        {
            let previous = previous_state.visible_buttons();
            let index = previous
                .iter()
                .position(|candidate| *candidate == view)
                .unwrap_or(0);
            let visible = self.side_views.state().visible_buttons();
            let target = visible.get(index).copied().or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|previous| visible.get(previous).copied())
            });
            let token = target
                .and_then(|view| self.side_buttons.get(&view))
                .map(|button| button.registration.token())
                .unwrap_or_else(|| self.focus_manager.workspace_token());
            if let Err(error) = self.focus_manager.request_focus(token, window, cx)
                && first_error.is_none()
            {
                first_error = Some(error.into());
            }
        }
        cx.notify();
        if let Some(error) = first_error {
            Err(error)
        } else {
            Ok(())
        }
    }

    fn sync_sidebar_focus_visibility(&mut self) -> Result<(), super::commands::AppRootError> {
        let mut first_error = None;
        let state = self.side_views.state();
        let visible = state.is_visible();
        let mut updates = Vec::new();
        for view in SideViewId::ALL {
            if let Some(registration) = self.side_view_focus.get(&view) {
                updates.push((registration.token(), visible));
            }
            if let Some(button) = self.side_buttons.get(&view) {
                updates.push((button.registration.token(), state.button_is_visible(view)));
            }
        }
        updates.push((self.settings_button_focus.registration.token(), true));
        for divider in [SidebarDivider::Width, SidebarDivider::Ratio] {
            let registration = &self.side_dividers[&divider].registration;
            updates.push((registration.token(), divider_is_visible(state, divider)));
        }
        for (token, visible) in updates {
            let result = if visible {
                self.focus_manager.present_nonmodal(token)
            } else {
                self.focus_manager.set_visible(token, false)
            };
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Some(error) = first_error {
            Err(error.into())
        } else {
            Ok(())
        }
    }

    /// 侧栏运行态可见性：侧栏展开且视图位于任一槽位。
    pub(super) fn side_view_runtime_visible(&self, view: SideViewId) -> bool {
        let state = self.side_views.state();
        state.is_visible() && state.open_slot(view).is_some()
    }

    pub(super) fn activate_side_view(
        &mut self,
        view: SideViewId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let focused_before = self.focused_side_view(window, cx);
        self.sync_focus(window, cx);
        let previous_state = self.side_views.state().clone();
        let control = self.side_view_persistence.controller(cx);
        let transition =
            self.side_views
                .activate_shortcut(view, focused_before == Some(view), control);
        self.apply_sidebar_effects(
            transition,
            focused_before,
            None,
            &previous_state,
            window,
            cx,
        )?;
        // 打开导航时按当前 Agent 状态重投影，避免只依赖历史事件。
        if view == slterm_workspace::SideViewId::Nav {
            self.sync_nav_rows(cx);
            self.request_project_root_recheck(window, cx);
        }
        Ok(())
    }

    pub(super) fn click_side_view(
        &mut self,
        view: SideViewId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let focused_before = self.focused_side_view(window, cx);
        self.sync_focus(window, cx);
        let previous_state = self.side_views.state().clone();
        let control = self.side_view_persistence.controller(cx);
        let transition = self.side_views.click_button(view, control)?;
        self.apply_sidebar_effects(
            transition,
            focused_before,
            None,
            &previous_state,
            window,
            cx,
        )?;
        if view == slterm_workspace::SideViewId::Nav {
            self.sync_nav_rows(cx);
            self.request_project_root_recheck(window, cx);
        }
        Ok(())
    }

    pub(super) fn toggle_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let focused_before = self.focused_side_view(window, cx);
        self.sync_focus(window, cx);
        let previous_state = self.side_views.state().clone();
        let control = self.side_view_persistence.controller(cx);
        let transition = self.side_views.toggle_sidebar(control);
        self.apply_sidebar_effects(
            transition,
            focused_before,
            None,
            &previous_state,
            window,
            cx,
        )
    }

    pub(super) fn render_activity_bar(&self, cx: &Context<'_, Self>) -> AnyElement {
        div()
            .key_context(ACTIVITY_BAR_KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &FocusNextSideButton, window, cx| {
                this.execute_sidebar_action(
                    CommandId::FocusNextSideButton,
                    CommandTarget::Focused,
                    window,
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &FocusPreviousSideButton, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::FocusPreviousSideButton,
                        CommandTarget::Focused,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(cx.listener(|this, _: &FocusFirstSideButton, window, cx| {
                this.execute_sidebar_action(
                    CommandId::FocusFirstSideButton,
                    CommandTarget::Focused,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &FocusLastSideButton, window, cx| {
                this.execute_sidebar_action(
                    CommandId::FocusLastSideButton,
                    CommandTarget::Focused,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &ActivateSideButton, window, cx| {
                this.execute_sidebar_action(
                    CommandId::ActivateSideButton,
                    CommandTarget::Focused,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &OpenSideButtonMenu, window, cx| {
                this.execute_sidebar_action(
                    CommandId::OpenSideButtonMenu,
                    CommandTarget::Focused,
                    window,
                    cx,
                );
            }))
            .w(ui::px(ACTIVITY_BAR_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .pt_2()
            .pb_2()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(self.render_side_button_group(SideSlot::Upper, cx))
            .child(div().flex_1().min_h_0())
            .child(self.render_side_button_group(SideSlot::Lower, cx))
            // 固定底部配置按钮：不参与视图排序、换区或隐藏，与 Ctrl+, 共用
            // 同一 OpenSettings 命令入口。
            .child(self.render_settings_button(cx))
            .into_any_element()
    }

    pub(super) fn open_settings_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(error) = self.execute_command(
            CommandId::OpenSettings,
            CommandSource::Pointer,
            CommandTarget::Focused,
            None,
            window,
            cx,
        ) {
            log::warn!("打开设置浮层命令失败: {error}");
        }
    }

    fn render_settings_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let label = language.text(Message::SidebarSettingsButton).to_owned();
        let focus = self.settings_button_focus.handle.clone();
        div()
            .id("app-root-settings-button")
            .debug_selector(|| "app-root-settings-button".to_owned())
            .relative()
            .track_focus(&focus)
            .focus_visible(|_| side_button_focus_style(cx.theme().sidebar_focus_border()))
            .aria_label(label)
            .mt_1()
            .size(ui::px(34.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.open_settings_overlay(window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.open_settings_overlay(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if let Err(error) = this.open_settings_button_menu(event.position, window, cx) {
                        log::warn!("设置按钮菜单打开失败: {error}");
                    }
                }),
            )
            .child(
                Icon::new(IconName::Settings)
                    .size(ui::px(15.0))
                    .text_color(cx.theme().muted_foreground),
            )
            .when(self.settings_unread, |element| {
                element.child(
                    div()
                        .absolute()
                        .top(ui::px(5.0))
                        .right(ui::px(5.0))
                        .size(ui::px(6.0))
                        .rounded_full()
                        .bg(cx.theme().warning)
                        .debug_selector(|| "settings-entry-unread".to_owned()),
                )
            })
            .children(self.render_settings_button_menu())
            .into_any_element()
    }

    fn render_side_button_group(&self, slot: SideSlot, cx: &Context<'_, Self>) -> AnyElement {
        let buttons = self
            .side_views
            .state()
            .buttons(slot)
            .iter()
            .copied()
            .filter(|view| self.side_views.state().button_is_visible(*view))
            .map(|view| self.render_side_view_button(view, cx));
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .children(buttons)
            .into_any_element()
    }

    fn render_side_view_button(&self, view: SideViewId, cx: &Context<'_, Self>) -> AnyElement {
        let active = self.side_views.state().open_slot(view).is_some();
        let focus = self.side_buttons[&view].handle.clone();
        let descriptor = side_view_descriptor(view);
        let label = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(descriptor.label)
            .to_owned();
        let tooltip = label.clone();
        div()
            .id(gpui::SharedString::from(format!(
                "side-view-button-{}",
                view.id_str()
            )))
            .track_focus(&focus)
            .focus_visible(|_| side_button_focus_style(cx.theme().sidebar_focus_border()))
            .relative()
            .size(ui::px(34.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .aria_label(label)
            .cursor_pointer()
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .debug_selector(move || format!("app-root-side-button-{}", view.id_str()))
            .when(active, |button| {
                button.bg(cx.theme().sidebar_selected_bg()).child(
                    div()
                        .absolute()
                        .left(ui::px(-6.0))
                        .top(ui::px(8.0))
                        .w(ui::px(2.0))
                        .h(ui::px(18.0))
                        .bg(cx.theme().accent),
                )
            })
            .when(
                self.side_button_drag
                    .as_ref()
                    .is_some_and(|drag| drag.moved && drag.view == view),
                |button| button.opacity(0.5).cursor(gpui::CursorStyle::ClosedHand),
            )
            .hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.begin_side_button_drag(view, event, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.finish_side_button_drag(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if let Err(error) = this.execute_command(
                        CommandId::OpenSideButtonMenu,
                        CommandSource::Pointer,
                        CommandTarget::SideButton(view),
                        Some(CommandParameters::SideButtonMenuPosition(event.position)),
                        window,
                        cx,
                    ) {
                        log::warn!("侧栏按钮菜单打开失败: {error}");
                    }
                }),
            )
            .child(side_view_icon(
                &descriptor.icon,
                if active {
                    cx.theme().foreground
                } else {
                    cx.theme().muted_foreground
                },
            ))
            .children(self.render_side_button_menu(view))
            .into_any_element()
    }

    pub(super) fn side_drag_geometry(&self, window: &Window) -> SideButtonDragGeometry {
        SideButtonDragGeometry {
            content_top: ui::px(super::titlebar::TITLE_BAR_HEIGHT).as_f32(),
            content_height: super::content_viewport_size(window).height,
            activity_bar_width: ui::px(ACTIVITY_BAR_WIDTH).as_f32(),
            sidebar_width: self.visible_sidebar_width(f32::from(window.viewport_size().width)),
        }
    }

    fn begin_side_button_drag(
        &mut self,
        view: SideViewId,
        event: &MouseDownEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() {
            return;
        }
        self.side_button_drag = Some(super::SideButtonDrag {
            view,
            start: event.position,
            pointer: event.position,
            moved: false,
            target: None,
        });
        cx.notify();
    }

    fn update_side_button_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() {
            self.side_button_drag = None;
            cx.notify();
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_side_button_drag(cx);
            return;
        }
        let geometry = self.side_drag_geometry(window);
        let state = self.side_views.state();
        let Some(drag) = self.side_button_drag.as_mut() else {
            return;
        };
        drag.pointer = event.position;
        if !drag.moved && side_drag_threshold_passed(drag.start, event.position) {
            drag.moved = true;
        }
        if drag.moved {
            drag.target = side_button_drop_target(state, geometry, event.position);
        }
        cx.notify();
    }

    /// 拖出窗口、松开在窗口外或区域失效时取消，不提交最后一次落点。
    pub(super) fn cancel_side_button_drag(&mut self, cx: &mut Context<'_, Self>) {
        if self.side_button_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn finish_side_button_drag(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(drag) = self.side_button_drag.take() else {
            return;
        };
        cx.notify();
        if self.close_in_progress || self.application_close.is_some() {
            return;
        }
        if !drag.moved {
            if let Err(error) = self.execute_command(
                CommandId::ActivateSideButton,
                CommandSource::Pointer,
                CommandTarget::SideButton(drag.view),
                None,
                window,
                cx,
            ) {
                log::warn!("侧栏按钮操作失败: {error}");
            }
            return;
        }
        let Some(target) = drag.target else {
            return;
        };
        if let Err(error) = self.execute_command(
            CommandId::MoveSideButtonToSlot,
            CommandSource::Pointer,
            CommandTarget::SideButton(drag.view),
            Some(CommandParameters::SideButtonPlacement {
                slot: target.slot,
                placement: target.placement,
                open_if_empty: true,
            }),
            window,
            cx,
        ) {
            log::warn!("侧栏按钮拖动落点失败: {error}");
        }
    }

    fn begin_sidebar_drag(
        &mut self,
        divider: SidebarDivider,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() {
            self.sidebar_drag = None;
            cx.notify();
            return;
        }
        let token = self.side_dividers[&divider].registration.token();
        if let Err(error) = self.focus_manager.request_focus(token, window, cx) {
            log::warn!("侧栏分隔线送焦失败: {error:?}");
        }
        if event.click_count >= 2 {
            self.sidebar_drag = None;
            let (id, target) = match divider {
                SidebarDivider::Width => (
                    CommandId::ResetSidebarWidth,
                    CommandTarget::SidebarWidthDivider,
                ),
                SidebarDivider::Ratio => (
                    CommandId::ResetSidebarRatio,
                    CommandTarget::SidebarRatioDivider,
                ),
            };
            if let Err(error) =
                self.execute_command(id, CommandSource::Pointer, target, None, window, cx)
            {
                log::warn!("分隔线双击复位失败: {error}");
            }
            return;
        }
        self.sidebar_drag = Some(match divider {
            SidebarDivider::Width => SidebarDrag::Width {
                start_x: event.position.x.into(),
                start_width: self.visible_sidebar_width(f32::from(window.viewport_size().width)),
            },
            SidebarDivider::Ratio => SidebarDrag::Ratio {
                start_y: event.position.y.into(),
                start_ratio: effective_ratio(
                    self.side_views.state(),
                    super::content_viewport_size(window).height,
                ),
            },
        });
        cx.notify();
    }

    fn update_sidebar_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() {
            self.sidebar_drag = None;
            cx.notify();
            return;
        }
        let Some(drag) = self.sidebar_drag else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_sidebar_drag(cx);
            return;
        }
        match drag {
            SidebarDrag::Width {
                start_x,
                start_width,
            } => {
                let width = (start_width + f32::from(event.position.x) - start_x) / ui::ui_scale();
                if let Err(error) = self.change_sidebar_geometry(
                    SidebarGeometryCommand::SetWidth(width.round().max(0.0) as u32),
                    cx,
                ) {
                    log::warn!("侧栏宽度拖动失败: {error}");
                }
            }
            SidebarDrag::Ratio {
                start_y,
                start_ratio,
            } => {
                let height = super::content_viewport_size(window)
                    .height
                    .max(ui::px(DUAL_SLOT_MIN_HEIGHT).as_f32());
                let ratio = start_ratio + (f32::from(event.position.y) - start_y) / height;
                if let Err(error) =
                    self.change_sidebar_geometry(SidebarGeometryCommand::SetRatio(ratio), cx)
                {
                    log::warn!("侧栏比例拖动失败: {error}");
                }
            }
        }
    }

    fn finish_sidebar_drag(&mut self, cx: &mut Context<'_, Self>) {
        if self.sidebar_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_side_button_drag_overlay(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let drag = self.side_button_drag.as_ref()?;
        let state = self.side_views.state();
        let geometry = self.side_drag_geometry(window);
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mut overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor_pointer()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.update_side_button_drag(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.finish_side_button_drag(window, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_side_button_drag(cx)),
            );
        if drag.moved
            && let Some(target) = drag.target
        {
            let (top, height) = side_slot_bounds(state, geometry, target.slot);
            overlay = overlay.child(
                div()
                    .debug_selector(|| "app-root-side-button-drag-target".to_owned())
                    .absolute()
                    .left_0()
                    .top(px(top))
                    .w(px(geometry.activity_bar_width + geometry.sidebar_width))
                    .h(px(height))
                    .bg(cx.theme().drop_target_fill())
                    .border_1()
                    .border_color(cx.theme().drop_target_border()),
            );
            let source_slot = state.button_slot(drag.view);
            if source_slot == target.slot {
                let line_y =
                    side_button_insertion_y(state, geometry, target.slot, target.placement);
                overlay = overlay.child(
                    div()
                        .debug_selector(|| "app-root-side-button-insert-line".to_owned())
                        .absolute()
                        .left_0()
                        .top(px(line_y))
                        .w(px(geometry.activity_bar_width))
                        .h(ui::px(2.0))
                        .bg(cx.theme().drop_insert_line()),
                );
            } else if state.open_slot(drag.view).is_some()
                && let Some(target_view) = state.open_view(target.slot)
            {
                // 跨槽落入非空槽：目标视图保持，源视图经关闭效果收起。
                let target_label = language
                    .text(side_view_descriptor(target_view).label)
                    .to_owned();
                let will_close = language.text(Message::SidebarDragWillClose).to_owned();
                overlay = overlay.child(
                    div()
                        .debug_selector(|| "app-root-side-button-drag-will-close".to_owned())
                        .absolute()
                        .left(px(geometry.activity_bar_width + ui::px(8.0).as_f32()))
                        .top(px(f32::from(drag.pointer.y) + ui::px(12.0).as_f32()))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .text_color(cx.theme().popover_foreground)
                        .child(target_label)
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(will_close),
                        ),
                );
            }
        }
        Some(overlay.into_any_element())
    }

    pub(super) fn render_sidebar_drag_overlay(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let drag = self.sidebar_drag?;
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.update_sidebar_drag(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
            );
        Some(
            match drag {
                SidebarDrag::Width { .. } => overlay.cursor_col_resize(),
                SidebarDrag::Ratio { .. } => overlay.cursor_row_resize(),
            }
            .into_any_element(),
        )
    }

    pub(super) fn change_sidebar_geometry(
        &mut self,
        command: SidebarGeometryCommand,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.close_in_progress || self.application_close.is_some() {
            return Err(super::commands::AppRootError::Closing);
        }
        let previous_state = self.side_views.state().clone();
        let result = match command {
            SidebarGeometryCommand::SetWidth(width) => {
                self.side_views.set_width(width);
                Ok(())
            }
            SidebarGeometryCommand::ResetWidth => {
                self.side_views.reset_width();
                Ok(())
            }
            SidebarGeometryCommand::SetRatio(ratio) => self.side_views.set_ratio(ratio),
            SidebarGeometryCommand::ResetRatio => {
                self.side_views.reset_ratio();
                Ok(())
            }
        };
        result?;
        if self.side_views.state() != &previous_state {
            self.side_view_persistence
                .save_sidebar_state(self.side_views.state());
            cx.notify();
        }
        Ok(())
    }

    /// 宽度分隔栏命中区跨出侧栏边界；设置浮层未遮挡指针命中，打开时不部署该层。
    pub(super) fn render_sidebar_width_overlay(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        (self.sidebar_has_open_view() && self.settings_overlay.is_none())
            .then(|| self.render_sidebar_width_divider(window, cx))
    }

    fn sidebar_has_open_view(&self) -> bool {
        let state = self.side_views.state();
        state.is_visible()
            && SideSlot::ALL
                .into_iter()
                .any(|slot| state.open_view(slot).is_some())
    }

    fn render_sidebar_width_divider(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let focus = self.side_dividers[&SidebarDivider::Width].handle.clone();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let visible_width = self.visible_sidebar_width(f32::from(window.viewport_size().width));
        div()
            .id("sidebar-width-divider")
            .role(gpui::Role::Slider)
            .accessibility_id("sidebar-width-divider")
            .aria_label(language.text(Message::SidebarWidthDivider))
            .aria_numeric_value(f64::from(visible_width))
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(f64::from(SidebarState::MAX_WIDTH))
            .aria_numeric_value_step(16.0)
            .key_context(SIDEBAR_WIDTH_KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &AdjustSidebarWidthLeft, window, cx| {
                this.execute_sidebar_action(
                    CommandId::AdjustSidebarWidthLeft,
                    CommandTarget::SidebarWidthDivider,
                    window,
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &AdjustSidebarWidthRight, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::AdjustSidebarWidthRight,
                        CommandTarget::SidebarWidthDivider,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(
                cx.listener(|this, _: &AdjustSidebarWidthLeftLarge, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::AdjustSidebarWidthLeftLarge,
                        CommandTarget::SidebarWidthDivider,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(
                cx.listener(|this, _: &AdjustSidebarWidthRightLarge, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::AdjustSidebarWidthRightLarge,
                        CommandTarget::SidebarWidthDivider,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(cx.listener(|this, _: &ResetSidebarWidth, window, cx| {
                this.execute_sidebar_action(
                    CommandId::ResetSidebarWidth,
                    CommandTarget::SidebarWidthDivider,
                    window,
                    cx,
                );
            }))
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(ui::px(ACTIVITY_BAR_WIDTH).as_f32() + visible_width
                - ui::px(slterm_split::DIVIDER_GAP).as_f32()))
            .w(ui::px(slterm_split::HIT_SLOP + slterm_split::DIVIDER_GAP))
            .cursor_col_resize()
            .hover(|style| style.bg(cx.theme().divider_hover()))
            .track_focus(&focus)
            .focus_visible(|_| side_button_focus_style(cx.theme().sidebar_focus_border()))
            .debug_selector(|| "app-root-sidebar-width-divider".to_owned())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.begin_sidebar_drag(SidebarDivider::Width, event, window, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
            )
            .into_any_element()
    }

    fn render_sidebar_ratio_divider(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let focus = self.side_dividers[&SidebarDivider::Ratio].handle.clone();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let visible_ratio = effective_ratio(
            self.side_views.state(),
            super::content_viewport_size(window).height,
        );
        div()
            .id("sidebar-ratio-divider")
            .role(gpui::Role::Slider)
            .accessibility_id("sidebar-ratio-divider")
            .aria_label(language.text(Message::SidebarRatioDivider))
            .aria_numeric_value(f64::from(visible_ratio * 100.0))
            .aria_min_numeric_value(f64::from(SidebarState::MIN_RATIO * 100.0))
            .aria_max_numeric_value(f64::from(SidebarState::MAX_RATIO * 100.0))
            .aria_numeric_value_step(2.0)
            .key_context(SIDEBAR_RATIO_KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &AdjustSidebarRatioUp, window, cx| {
                this.execute_sidebar_action(
                    CommandId::AdjustSidebarRatioUp,
                    CommandTarget::SidebarRatioDivider,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &AdjustSidebarRatioDown, window, cx| {
                this.execute_sidebar_action(
                    CommandId::AdjustSidebarRatioDown,
                    CommandTarget::SidebarRatioDivider,
                    window,
                    cx,
                );
            }))
            .on_action(
                cx.listener(|this, _: &AdjustSidebarRatioUpLarge, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::AdjustSidebarRatioUpLarge,
                        CommandTarget::SidebarRatioDivider,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(
                cx.listener(|this, _: &AdjustSidebarRatioDownLarge, window, cx| {
                    this.execute_sidebar_action(
                        CommandId::AdjustSidebarRatioDownLarge,
                        CommandTarget::SidebarRatioDivider,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(cx.listener(|this, _: &ResetSidebarRatio, window, cx| {
                this.execute_sidebar_action(
                    CommandId::ResetSidebarRatio,
                    CommandTarget::SidebarRatioDivider,
                    window,
                    cx,
                );
            }))
            .relative()
            .h(ui::px(slterm_split::DIVIDER_GAP))
            .w_full()
            .flex_shrink_0()
            .track_focus(&focus)
            .focus_visible(|_| side_button_focus_style(cx.theme().sidebar_focus_border()))
            .debug_selector(|| "app-root-sidebar-ratio-divider".to_owned())
            .bg(cx.theme().border)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(-ui::px(slterm_split::HIT_SLOP))
                    .h(ui::px(
                        slterm_split::HIT_SLOP * 2.0 + slterm_split::DIVIDER_GAP,
                    ))
                    .cursor_row_resize()
                    .hover(|style| style.bg(cx.theme().divider_hover()))
                    .debug_selector(|| "app-root-sidebar-ratio-divider-hit".to_owned())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.begin_sidebar_drag(SidebarDivider::Ratio, event, window, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.finish_sidebar_drag(cx)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_sidebar(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let state = self.side_views.state();
        if !state.is_visible() {
            return None;
        }
        let open = SideSlot::ALL
            .into_iter()
            .filter_map(|slot| state.open_view(slot))
            .collect::<Vec<_>>();
        if open.is_empty() {
            return None;
        }
        let viewport = super::content_viewport_size(window);
        let viewport_height = viewport.height;
        let dual_slots = open.len() == 2;
        let container_height = if dual_slots {
            viewport_height.max(ui::px(DUAL_SLOT_MIN_HEIGHT).as_f32())
        } else {
            viewport_height
        };
        let upper_height = container_height * effective_ratio(state, viewport_height);
        let mut column = div()
            .relative()
            .w_full()
            .h(px(container_height))
            .flex_shrink_0()
            .flex()
            .flex_col();
        let count = open.len();
        for (index, view) in open.into_iter().enumerate() {
            let instance = self
                .side_views
                .instance(view)
                .expect("已打开槽位必须持有对应 SideView 实体")
                .clone();
            let slot = if dual_slots && index == 0 {
                div()
                    .w_full()
                    .h(px(upper_height))
                    .min_h_0()
                    .flex_shrink_0()
                    .child(instance)
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(instance)
                    .into_any_element()
            };
            column = column.child(slot);
            if index + 1 < count {
                column = column.child(self.render_sidebar_ratio_divider(window, cx));
            }
        }
        Some(
            div()
                .id("sidebar")
                .relative()
                .debug_selector(|| "app-root-sidebar".to_owned())
                .w(px(self.visible_sidebar_width(viewport.width)))
                .h_full()
                .flex_shrink_0()
                .overflow_y_scroll()
                .border_r_1()
                .border_color(cx.theme().sidebar_border)
                .bg(cx.theme().sidebar)
                .child(column)
                .into_any_element(),
        )
    }
}
