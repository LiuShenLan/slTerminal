//! 面板组页签：布局顺序、完整列表与横向滚动的运行期接线。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Focusable as _,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Point,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, anchored, deferred, div,
};
use gpui_component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar},
};
use slterm_workspace::{
    PanelGroupId, ProjectId, ProjectLayout, ProjectRegistryError, ProjectSnapshot, RunIntent,
    TerminalId, ViewKey,
};

use super::command_registry::{CommandId, CommandParameters, CommandSource, CommandTarget};
use super::commands::AppRootError;
use super::{AppRoot, TabListMenu};
use crate::i18n::{Message, UiLanguage};

fn tab_list_command_item(
    root: &WeakEntity<AppRoot>,
    language: UiLanguage,
    message: Message,
    id: CommandId,
    group_id: PanelGroupId,
) -> PopupMenuItem {
    let root = root.clone();
    PopupMenuItem::new(language.text(message)).on_click(move |_, window, cx| {
        let _ = root.update(cx, |root, cx| {
            if let Err(error) = root.close_tab_list_menu(window, cx) {
                log::warn!("完整页签列表命令前收合失败: {error:?}");
                return;
            }
            if let Err(error) = root.execute_command(
                id,
                CommandSource::Menu,
                CommandTarget::Focused,
                Some(CommandParameters::CloseGroup {
                    group_id,
                    document_decisions: Default::default(),
                }),
                window,
                cx,
            ) {
                log::warn!("组内批量关闭失败: {error}");
            }
        });
    })
}

impl AppRoot {
    /// 滚动偏移属于运行期展示态；组身份与激活项仍以布局快照为准。
    pub(super) fn reconcile_tab_scrolls(&mut self, previous: Option<&ProjectSnapshot>) {
        self.tab_scrolls.retain(|(project_id, group_id), _| {
            self.snapshot
                .registry()
                .project(*project_id)
                .and_then(|project| project.layout().group(*group_id))
                .is_some()
        });
        for project in self.snapshot.registry().projects() {
            let project_id = project.id();
            let layout = project.layout();
            for group_id in layout.group_ids() {
                let group = &layout.group(group_id).expect("树中的组必须存在");
                let active_index = group
                    .views()
                    .iter()
                    .position(|view| view == group.active())
                    .expect("激活视图必须属于当前组");
                let changed = previous
                    .and_then(|snapshot| snapshot.registry().project(project_id))
                    .and_then(|project| project.layout().group(group_id))
                    .is_none_or(|old| {
                        old.views() != group.views() || old.active() != group.active()
                    });
                let scroll = self.tab_scrolls.entry((project_id, group_id)).or_default();
                if changed {
                    scroll.scroll_to_item(active_index);
                }
            }
        }
    }

    pub(super) fn render_tab_bar(
        &self,
        project_id: ProjectId,
        group_id: PanelGroupId,
        layout: &ProjectLayout,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let group = layout.group(group_id).expect("渲染中的组必须存在");
        let views = group.views().to_vec();
        let active_index = views
            .iter()
            .position(|view| view == group.active())
            .expect("激活视图必须属于当前组");
        let scroll = self
            .tab_scrolls
            .get(&(project_id, group_id))
            .expect("渲染前必须已建立页签滚动状态")
            .clone();
        let display_titles = views
            .iter()
            .map(|view| self.tab_display_title(view, &views, cx))
            .collect::<Vec<_>>();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let clicked_views = views.clone();
        let root = cx.weak_entity();
        let click_root = root.clone();
        let tabs = views.into_iter().enumerate().map(|(index, view)| {
            let mut tab = Tab::new().label(display_titles[index].clone());
            // CLI 状态来自 AgentHub 仲裁器；工作=实心圆、阻塞=实心方、完成=空心圆，
            // 形状与颜色双重区分（不只靠颜色）。
            let status = match &view {
                ViewKey::Terminal { terminal_id, .. } => {
                    Some(self.terminal_agent_status(*terminal_id, cx))
                }
                _ => None,
            };
            let status_badge = match status {
                Some(crate::ai_agents::AgentStatus::Working) => Some(
                    div()
                        .w(ui::px(6.0))
                        .h(ui::px(6.0))
                        .rounded_full()
                        .bg(cx.theme().accent),
                ),
                Some(crate::ai_agents::AgentStatus::Blocked) => Some(
                    div()
                        .w(ui::px(6.0))
                        .h(ui::px(6.0))
                        .rounded_sm()
                        .bg(cx.theme().danger),
                ),
                Some(crate::ai_agents::AgentStatus::Done) => Some(
                    div()
                        .w(ui::px(6.0))
                        .h(ui::px(6.0))
                        .rounded_full()
                        .border_1()
                        .border_color(cx.theme().foreground),
                ),
                _ => None,
            };
            if let Some(badge) = status_badge {
                tab = tab
                    .prefix(badge.debug_selector(move || format!("app-root-tab-status-{index}")));
            }
            // 共享 Document 脏态直接投影到页签，并提供单面板关闭入口。
            let dirty = match &view {
                ViewKey::Editor { document_id, .. }
                | ViewKey::Markdown { document_id, .. }
                | ViewKey::Diff { document_id, .. } => self
                    .documents
                    .session(*document_id)
                    .is_some_and(|session| session.is_dirty()),
                _ => false,
            };
            let close_root = root.clone();
            let close_view = view.clone();
            let close_selector = format!("app-root-tab-close-{index}");
            let close_button = Button::new(format!("tab-close-{index}"))
                .ghost()
                .xsmall()
                .label("×")
                .tooltip(language.text(Message::TabbarCloseTab))
                .debug_selector(move || close_selector.clone())
                .on_click(move |_, window, cx| {
                    let _ = close_root.update(cx, |root, cx| {
                        if let Err(error) = root.close_view_from_request(
                            close_view.clone(),
                            Default::default(),
                            false,
                            window,
                            cx,
                        ) {
                            log::warn!("页签关闭面板失败: {error}");
                        }
                    });
                });
            let suffix = div()
                .flex()
                .items_center()
                .gap_1()
                .when(dirty, |element| {
                    element.child(
                        div()
                            .w(ui::px(6.0))
                            .h(ui::px(6.0))
                            .rounded_full()
                            .bg(cx.theme().foreground)
                            .debug_selector(move || format!("app-root-tab-dirty-{index}")),
                    )
                })
                .child(close_button);
            tab = tab.suffix(suffix);
            // 覆盖层承载 tooltip；终端页签同时承载右键菜单，不改变页签布局。
            let hover_selector = match &view {
                ViewKey::Terminal { terminal_id, .. } => format!("app-root-tab-{terminal_id}"),
                _ => format!("app-root-tab-tooltip-{index}"),
            };
            let tooltip = self.tab_tooltip(&view, cx);
            let mut overlay = div()
                .id(format!("tab-hover-{index}"))
                .absolute()
                .inset_0()
                .debug_selector(move || hover_selector.clone())
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                });
            if let ViewKey::Terminal { terminal_id, .. } = &view {
                let terminal_id = *terminal_id;
                let menu_root = root.clone();
                let menu_view = ViewKey::Terminal {
                    project_id,
                    terminal_id,
                };
                overlay = overlay.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    let _ = menu_root.update(cx, |root, cx| {
                        if let Err(error) = root.open_tab_context_menu(
                            menu_view.clone(),
                            event.position,
                            window,
                            cx,
                        ) {
                            log::warn!("页签右键菜单打开失败: {error}");
                        }
                    });
                });
            }
            tab = tab.child(overlay);
            tab
        });
        let list_root = cx.weak_entity();
        let list_selector = format!("app-root-tab-list-{group_id}");
        let complete_list = Button::new("complete-list")
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(language.text(Message::TabbarCompleteList))
            .debug_selector(move || list_selector.clone())
            .on_click(move |event, window, cx| {
                let _ = list_root.update(cx, |root, cx| {
                    if let Err(error) = root.open_tab_list(group_id, event.position(), window, cx) {
                        log::warn!("打开完整页签列表失败: {error}");
                    }
                });
            });
        let new_terminal_root = cx.weak_entity();
        let new_terminal_button = Button::new("new-terminal")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip(language.text(Message::TabbarNewTerminal))
            .debug_selector(|| "app-root-new-terminal".to_owned())
            .on_click(move |_, window, cx| {
                let _ = new_terminal_root.update(cx, |root, cx| {
                    root.new_terminal_from_pointer(window, cx);
                });
            });
        let suffix = div()
            .flex()
            .items_center()
            .gap_1()
            .child(new_terminal_button)
            .child(complete_list);
        div()
            .w_full()
            .flex_shrink_0()
            .debug_selector(move || format!("app-root-tab-bar-{group_id}"))
            .child(
                TabBar::new(format!("app-root-tabs-{project_id}-{group_id}"))
                    .w_full()
                    .track_scroll(&scroll)
                    .selected_index(active_index)
                    .on_click(move |index, window, cx| {
                        let Some(view) = clicked_views.get(*index).cloned() else {
                            return;
                        };
                        let _ = click_root.update(cx, |root, cx| {
                            if let Err(error) = root.activate_view(view, window, cx) {
                                log::warn!("页签激活视图失败: {error}");
                            }
                        });
                    })
                    .suffix(suffix)
                    .children(tabs),
            )
            .children(self.render_tab_list_menu(group_id))
            .children(self.render_tab_context_menu(group_id))
            .into_any_element()
    }

    fn open_tab_list(
        &mut self,
        group_id: PanelGroupId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        if self.terminal_context_menu.is_some() {
            self.close_terminal_context_menu(window, cx)?;
        }
        if self.tab_context_menu.is_some() {
            self.close_tab_context_menu(window, cx)?;
        }
        if self.tab_list_menu.is_some() {
            self.close_tab_list_menu(window, cx)?;
        }
        self.sync_focus(window, cx);
        let project_id = self.active_project()?;
        let project = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let group = project
            .layout()
            .group(group_id)
            .ok_or(slterm_workspace::LayoutError::GroupNotFound)?;
        let active = group.active().clone();
        let views = group.views().to_vec();
        let active_index = views
            .iter()
            .position(|view| view == group.active())
            .expect("激活视图必须属于当前组");
        let titles: Vec<_> = views
            .iter()
            .map(|view| self.tab_display_title(view, &views, cx))
            .collect();
        let panel_id = self.panel_for_view(project_id, &active, cx)?;
        let trigger = self
            .panel_focus
            .get(&panel_id)
            .map(super::focus_manager::FocusRegistration::token)
            .ok_or(AppRootError::MissingPanel)?;
        let root = cx.weak_entity();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let menu = PopupMenu::build(window, cx, |mut menu, _, _| {
            menu = menu.scrollable(true);
            for (index, (view, title)) in views.iter().zip(titles).enumerate() {
                let root = root.clone();
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(title)
                        .checked(index == active_index)
                        .on_click(move |_, window, cx| {
                            let _ = root.update(cx, |root, cx| {
                                if let Err(error) = root.close_tab_list_menu(window, cx) {
                                    log::warn!("完整页签列表关闭失败: {error:?}");
                                    return;
                                }
                                if let Err(error) = root.activate_view(view.clone(), window, cx) {
                                    log::warn!("完整列表激活视图失败: {error}");
                                }
                            });
                        }),
                );
            }
            if views.len() > 1 {
                menu = menu.item(tab_list_command_item(
                    &root,
                    language,
                    Message::LayoutMenuCloseOthers,
                    CommandId::CloseOtherViews,
                    group_id,
                ));
            }
            menu = menu.item(tab_list_command_item(
                &root,
                language,
                Message::LayoutMenuCloseAll,
                CommandId::CloseAllViews,
                group_id,
            ));
            menu
        });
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
                if let Err(error) = root.close_tab_list_menu(window, cx) {
                    log::warn!("完整页签列表收合失败: {error:?}");
                }
            });
        });
        self.tab_list_menu = Some(TabListMenu {
            group: group_id,
            position,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_tab_list_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.tab_list_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn render_tab_list_menu(&self, group_id: PanelGroupId) -> Option<AnyElement> {
        let state = self
            .tab_list_menu
            .as_ref()
            .filter(|state| state.group == group_id)?;
        Some(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(state.position)
                    .child(
                        div()
                            .debug_selector(|| "app-root-tab-list-menu".to_owned())
                            .child(state.menu.clone()),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// 页签右键菜单：重连只对已退出终端启用，重命名写同一自定义标题。
    pub(super) fn open_tab_context_menu(
        &mut self,
        view: ViewKey,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        if self.terminal_context_menu.is_some() {
            self.close_terminal_context_menu(window, cx)?;
        }
        if self.tab_list_menu.is_some() {
            self.close_tab_list_menu(window, cx)?;
        }
        if self.tab_context_menu.is_some() {
            self.close_tab_context_menu(window, cx)?;
        }
        self.sync_focus(window, cx);
        let ViewKey::Terminal {
            project_id,
            terminal_id,
        } = &view
        else {
            return Err(AppRootError::MissingPanel);
        };
        let project_id = *project_id;
        let terminal_id = *terminal_id;
        let record = self
            .snapshot
            .terminal(terminal_id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        let group_id = self.group_for_view(project_id, &view)?;
        let panel_id = self.panel_for_view(project_id, &view, cx)?;
        let trigger = self
            .panel_focus
            .get(&panel_id)
            .map(super::focus_manager::FocusRegistration::token)
            .ok_or(AppRootError::MissingPanel)?;
        let reconnect_enabled = record.run_intent() == RunIntent::Exited;
        let root = cx.weak_entity();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let reconnect_label = super::menu_shortcuts::shortcut_label(
            language,
            Message::TerminalReconnect,
            &self.keybind_config,
            CommandId::ReconnectTerminal,
        );
        let menu = PopupMenu::build(window, cx, |mut menu, _, _| {
            let reconnect_root = root.clone();
            let rename_root = root.clone();
            menu = menu
                .item(
                    PopupMenuItem::new(reconnect_label)
                        .disabled(!reconnect_enabled)
                        .on_click(move |_, window, cx| {
                            let _ = reconnect_root.update(cx, |root, cx| {
                                if let Err(error) = root.reconnect_from_tab_menu(window, cx) {
                                    log::warn!("页签菜单重连失败: {error}");
                                }
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(language.text(Message::TerminalRename)).on_click(
                        move |_, window, cx| {
                            let _ = rename_root.update(cx, |root, cx| {
                                if let Err(error) = root.close_tab_context_menu(window, cx) {
                                    log::warn!("页签菜单重命名前收合失败: {error:?}");
                                    return;
                                }
                                if let Err(error) =
                                    root.begin_terminal_rename(terminal_id, window, cx)
                                {
                                    log::warn!("终端重命名打开失败: {error}");
                                }
                            });
                        },
                    ),
                );
            menu
        });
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
                if let Err(error) = root.close_tab_context_menu(window, cx) {
                    log::warn!("页签右键菜单收合失败: {error:?}");
                }
            });
        });
        self.tab_context_menu = Some(super::TabContextMenu {
            view,
            group: group_id,
            position,
            menu,
            registration,
            _dismiss: dismiss,
            reconnect_enabled,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_tab_context_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.tab_context_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn render_tab_context_menu(&self, group_id: PanelGroupId) -> Option<AnyElement> {
        let state = self
            .tab_context_menu
            .as_ref()
            .filter(|state| state.group == group_id)?;
        Some(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(state.position)
                    .child(
                        div()
                            .debug_selector(|| "app-root-tab-context-menu".to_owned())
                            .child(state.menu.clone()),
                    ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// 菜单重连入口：与退出横幅共用同一重连命令。
    pub(super) fn reconnect_from_tab_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(menu) = self.tab_context_menu.as_ref() else {
            return Ok(());
        };
        let ViewKey::Terminal { terminal_id, .. } = &menu.view else {
            return Err(AppRootError::MissingPanel);
        };
        let terminal_id = *terminal_id;
        self.close_tab_context_menu(window, cx)?;
        self.reconnect_terminal(terminal_id, cx)
    }

    /// 打开终端重命名输入面；当前标题作为草稿，留空表示恢复默认。
    pub(super) fn begin_terminal_rename(
        &mut self,
        terminal_id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        let record = self
            .snapshot
            .terminal(terminal_id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        if self
            .terminal_rename_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.terminal_id == terminal_id)
        {
            return Ok(());
        }
        self.cancel_terminal_rename(window, cx)?;
        let view = ViewKey::Terminal {
            project_id: record.project_id(),
            terminal_id,
        };
        let initial = record
            .custom_title()
            .map(str::to_owned)
            .unwrap_or_else(|| self.tab_title(&view, cx));
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let placeholder = language.text(Message::TerminalRenamePlaceholder).to_owned();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(initial, window, cx);
            state
        });
        let enter = cx.subscribe_in(&input, window, |root, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                root.commit_terminal_rename(window, cx);
            }
        });
        let focus_handle = input.read(cx).focus_handle(cx);
        let registration = self.focus_manager.register(
            &focus_handle,
            self.focus_manager.workspace_token(),
            None,
            true,
        )?;
        if let Err(error) = self.focus_manager.open_modal(
            self.focus_manager.workspace_token(),
            self.focus_manager.workspace_token(),
            registration.token(),
            window,
            cx,
        ) {
            let _ = self.focus_manager.unregister(registration.token());
            return Err(error.into());
        }
        self.terminal_rename_dialog = Some(super::TerminalRenameDialog {
            terminal_id,
            input,
            focus_handle,
            registration,
            _enter: enter,
            error: None,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn commit_terminal_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.terminal_rename_dialog.as_ref() else {
            return;
        };
        let terminal_id = dialog.terminal_id;
        let text = dialog.input.read(cx).value().trim().to_owned();
        let title = (!text.is_empty()).then_some(text);
        match self.rename_terminal(terminal_id, title, cx) {
            Ok(()) => {
                if let Err(error) = self.cancel_terminal_rename(window, cx) {
                    log::warn!("终端重命名收合失败: {error:?}");
                }
            }
            Err(error) => {
                log::warn!("终端重命名失败: {error}");
                if let Some(dialog) = self.terminal_rename_dialog.as_mut() {
                    dialog.error = Some(Message::TerminalRenameRejected);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn cancel_terminal_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(dialog) = self.terminal_rename_dialog.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(dialog.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    /// 重命名输入面：Enter 提交、Escape 取消，错误保留输入面。
    pub(super) fn render_terminal_rename(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let dialog = self.terminal_rename_dialog.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mut body = div()
            .debug_selector(|| "terminal-rename-dialog".to_owned())
            .track_focus(&dialog.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.cancel_terminal_rename(window, cx)
                {
                    log::warn!("终端重命名取消失败: {error:?}");
                }
            }))
            .w(ui::px(420.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .text_sm()
                    .child(language.text(Message::TerminalRenameTitle)),
            )
            .child(
                div()
                    .debug_selector(|| "terminal-rename-input".to_owned())
                    .child(Input::new(&dialog.input).w_full()),
            );
        if let Some(error) = dialog.error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(language.text(error)),
            );
        }
        body = body.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .debug_selector(|| "terminal-rename-cancel".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .child(language.text(Message::EditorCancel))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, window, cx| {
                                if let Err(error) = root.cancel_terminal_rename(window, cx) {
                                    log::warn!("终端重命名取消失败: {error:?}");
                                }
                            }),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "terminal-rename-confirm".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .child(language.text(Message::EditorSave))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, window, cx| {
                                root.commit_terminal_rename(window, cx);
                            }),
                        ),
                ),
        );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(120.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(body),
                )
                .into_any_element(),
        )
    }

    /// 页签显示标题：同名文件用项目相对路径消歧；无法消歧时保留稳定编号。
    pub(super) fn tab_display_title(
        &self,
        view: &ViewKey,
        siblings: &[ViewKey],
        cx: &App,
    ) -> String {
        let base = self.tab_title(view, cx);
        let duplicated = siblings
            .iter()
            .filter(|other| self.tab_title(other, cx) == base)
            .count()
            > 1;
        if !duplicated {
            return base;
        }
        match view {
            ViewKey::Editor { document_id, .. }
            | ViewKey::Markdown { document_id, .. }
            | ViewKey::Diff { document_id, .. } => {
                if let Some(path) = self.document_display_path(view, *document_id) {
                    return path;
                }
            }
            ViewKey::Terminal { terminal_id, .. } => {
                if let Some(record) = self.snapshot.terminal(*terminal_id) {
                    return format!("{base} · {}", record.number());
                }
            }
            _ => {}
        }
        let index = siblings.iter().position(|other| other == view).unwrap_or(0);
        format!("{base} · {}", index + 1)
    }

    /// 页签 tooltip：文档给出完整规范路径，终端给出清洗后的完整标题。
    pub(super) fn tab_tooltip(&self, view: &ViewKey, cx: &App) -> String {
        match view {
            ViewKey::Editor { document_id, .. }
            | ViewKey::Markdown { document_id, .. }
            | ViewKey::Diff { document_id, .. } => self
                .snapshot
                .document(*document_id)
                .map(|location| {
                    location
                        .canonical_path()
                        .as_path()
                        .to_string_lossy()
                        .into_owned()
                })
                .unwrap_or_else(|| self.tab_title(view, cx)),
            ViewKey::Terminal {
                project_id,
                terminal_id,
            } => self
                .raw_terminal_title(*project_id, *terminal_id, cx)
                .map(|raw| sanitize_title(&raw, TITLE_TOOLTIP_LIMIT))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| self.tab_title(view, cx)),
            _ => self.tab_title(view, cx),
        }
    }

    /// 终端标题的原始来源：自定义标题优先，否则是最新 OSC 标题。
    fn raw_terminal_title(
        &self,
        project_id: slterm_workspace::ProjectId,
        terminal_id: slterm_workspace::TerminalId,
        cx: &App,
    ) -> Option<String> {
        let record = self.snapshot.terminal(terminal_id)?;
        if let Some(custom) = record.custom_title() {
            return Some(custom.to_owned());
        }
        self.terminal_panel(project_id, terminal_id, cx)
            .map(|(_, terminal)| terminal.read(cx).title.clone())
            .filter(|title| !title.is_empty())
    }

    /// 文档显示路径：优先项目相对路径，项目外使用完整规范路径。
    fn document_display_path(
        &self,
        view: &ViewKey,
        document_id: slterm_document::DocumentId,
    ) -> Option<String> {
        let location = self.snapshot.document(document_id)?;
        let path = location.canonical_path().as_path();
        let relative = view
            .project_id()
            .and_then(|project_id| self.snapshot.registry().project(project_id))
            .map(|project| project.root().as_path())
            .and_then(|root| path.strip_prefix(root).ok())
            .filter(|relative| !relative.as_os_str().is_empty());
        Some(match relative {
            Some(relative) => relative.to_string_lossy().replace('\\', "/"),
            None => path.to_string_lossy().into_owned(),
        })
    }

    /// 终端是否有自定义/OSC 标题；仅用于导航回退 CLI 显示名。
    pub(super) fn terminal_has_display_title(
        &self,
        project_id: slterm_workspace::ProjectId,
        terminal_id: slterm_workspace::TerminalId,
        cx: &App,
    ) -> bool {
        self.raw_terminal_title(project_id, terminal_id, cx)
            .is_some_and(|raw| !sanitize_title(&raw, TITLE_DISPLAY_LIMIT).is_empty())
    }

    pub(super) fn tab_title(&self, view: &ViewKey, cx: &App) -> String {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        match view {
            ViewKey::Terminal {
                project_id,
                terminal_id,
            } => {
                let record = self
                    .snapshot
                    .terminal(*terminal_id)
                    .expect("布局中的终端必须有逻辑记录");
                let fallback = || {
                    let number = record.number().to_string();
                    language.format(Message::PanelTerminal, &[("number", &number)])
                };
                match self.raw_terminal_title(*project_id, *terminal_id, cx) {
                    Some(raw) => {
                        let title = sanitize_title(&raw, TITLE_DISPLAY_LIMIT);
                        if title.is_empty() {
                            fallback()
                        } else {
                            shell_path_title(&title, language).unwrap_or(title)
                        }
                    }
                    None => fallback(),
                }
            }
            ViewKey::Editor { document_id, .. } | ViewKey::Markdown { document_id, .. } => self
                .document_file_name(*document_id)
                .expect("布局中的文档必须有规范位置"),
            ViewKey::Diff { document_id, .. } => {
                let name = self
                    .document_file_name(*document_id)
                    .expect("布局中的差异文档必须有规范位置");
                language.format(Message::PanelDiff, &[("name", &name)])
            }
            ViewKey::GitShow { repo_path, .. } => {
                let name = repo_path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .unwrap_or(repo_path.as_str());
                language.format(Message::PanelGitShow, &[("name", name)])
            }
            ViewKey::Settings { .. } | ViewKey::AppSettingsOverlay => {
                language.text(Message::PanelSettings).to_owned()
            }
            ViewKey::SideView { side_view_id } => language
                .text(super::sidebar::side_view_descriptor(*side_view_id).label)
                .to_owned(),
        }
    }

    fn document_file_name(&self, document_id: slterm_document::DocumentId) -> Option<String> {
        self.snapshot.document(document_id).and_then(|location| {
            location
                .canonical_path()
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
    }
}

const TITLE_DISPLAY_LIMIT: usize = 128;
const TITLE_TOOLTIP_LIMIT: usize = 1024;

/// 把 Shell 默认发送的 exe 完全路径标题归一为本地化显示名。
///
/// 只接受 Windows 绝对路径且 basename 命中受支持 Shell；其它 OSC 标题
/// 原样保留。用户自定义标题在更上游已优先，不经过本函数。
fn shell_path_title(raw: &str, language: crate::i18n::UiLanguage) -> Option<String> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    let absolute = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || text.starts_with(r"\\");
    if !absolute {
        return None;
    }
    let basename = text.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    let message = match basename.as_str() {
        "pwsh.exe" => Message::PanelShellPwsh,
        "powershell.exe" => Message::PanelShellWindowsPowershell,
        "cmd.exe" => Message::PanelShellCmd,
        _ => return None,
    };
    Some(language.text(message).to_owned())
}

/// OSC/自定义标题是不可信输入：压成单行、去控制与双向控制符，并按标量值限长。
fn sanitize_title(raw: &str, limit: usize) -> String {
    let mut output = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for character in raw.chars() {
        if character.is_whitespace() {
            pending_space = !output.is_empty();
            continue;
        }
        if character.is_control()
            || matches!(
                character,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        {
            continue;
        }
        if pending_space {
            if count == limit {
                truncated = true;
                break;
            }
            output.push(' ');
            count += 1;
            pending_space = false;
        }
        if count == limit {
            truncated = true;
            break;
        }
        output.push(character);
        count += 1;
    }
    let mut output = output.trim_end().to_owned();
    if truncated {
        output.push('…');
    }
    output
}

#[cfg(test)]
mod title_sanitize_tests {
    use super::{sanitize_title, shell_path_title};

    #[test]
    fn shell_path_titles_normalize_to_localized_names() {
        use crate::i18n::UiLanguage;

        let zh = UiLanguage::ZhCn;
        assert_eq!(
            shell_path_title(
                r"C:\Program Files\WindowsApps\Microsoft.PowerShell_7.7.0.0_x64__8wekyb3d8bbwe\pwsh.exe",
                zh
            )
            .as_deref(),
            Some("PowerShell")
        );
        assert_eq!(
            shell_path_title(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                zh
            )
            .as_deref(),
            Some("Windows PowerShell")
        );
        assert_eq!(
            shell_path_title(r"C:\Windows\System32\cmd.exe", zh).as_deref(),
            Some("命令提示符")
        );
        assert_eq!(shell_path_title("Claude Code", zh), None);
        assert_eq!(shell_path_title("pwsh.exe", zh), None, "非绝对路径不归一");
        assert_eq!(shell_path_title(r"\\server\share\notepad.exe", zh), None);
        assert_eq!(
            shell_path_title(r"D:\tools\pwsh.EXE", zh).as_deref(),
            Some("PowerShell")
        );
    }

    #[test]
    fn title_is_single_line_without_controls_or_bidi_overrides() {
        assert_eq!(
            sanitize_title("a\n\tb\u{202E}c\u{2066}d  e", 128),
            "a bcd e"
        );
        assert_eq!(sanitize_title("\u{0007}\r\n", 128), "");
    }

    #[test]
    fn title_is_bounded_and_marked_when_truncated() {
        let long = "界".repeat(200);
        let title = sanitize_title(&long, 128);
        assert_eq!(title.chars().count(), 129);
        assert!(title.ends_with('…'));
    }
}
