//! AppRoot 渲染：只读项目快照与运行面板，不复制布局树。

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, SharedString, Styled as _, Window, div, px, relative,
};
use gpui_component::{ActiveTheme as _, button::Button};
use slterm_split::{DIVIDER_GAP, HIT_SLOP, SplitDirection, SplitTree};
use slterm_workspace::{LogicalSize, PanelGroupId, ProjectLayout, ViewKey};

use crate::app_shell::ui_scale as ui;
use crate::i18n::Message;

use super::command_registry::{
    CommandId, CommandOutcome, CommandParameters, CommandSource, CommandTarget,
};
use super::project_view::ProjectView;
use super::{
    ActivateAgentFiles, ActivateAgentHistory, ActivateCommit, ActivateExplorer, ActivateNav,
    AddProject, AdjustSplitDown, AdjustSplitLeft, AdjustSplitRight, AdjustSplitUp, AppRoot,
    CloseActivePanel, CloseActiveTerminal, FocusActivityBar, FocusNextPanel, FocusPreviousPanel,
    MoveProject, NewTerminal, OpenLayoutMenu, OpenSettings, RenameProject, ShowProjectInExplorer,
    SplitDown, SplitRight, ToggleSidebar, ZoomUiIn, ZoomUiOut, ZoomUiReset,
};
use crate::app_shell::theme::SidebarColors as _;

/// 模态对话框统一遮罩：全窗拦截点击并居中承载内容。
pub(super) fn modal_backdrop(cx: &Context<'_, AppRoot>, dialog: impl IntoElement) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(cx.theme().background.opacity(0.7))
        .flex()
        .items_center()
        .justify_center()
        .child(dialog)
        .into_any_element()
}

/// 顶部锚定的模态遮罩：保留既有 top 偏置与居中横排。
pub(super) fn modal_backdrop_top(
    cx: &Context<'_, AppRoot>,
    top: f32,
    dialog: impl IntoElement,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(cx.theme().background.opacity(0.7))
        .child(
            div()
                .absolute()
                .top(ui::px(top))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(dialog),
        )
        .into_any_element()
}

/// 可点击文本原语：鼠标按下与 Enter/Space 共用一个激活闭包，焦点与 tab 序一致。
pub(super) fn clickable_text<T: 'static>(
    element: gpui::Stateful<gpui::Div>,
    focus: &gpui::FocusHandle,
    cx: &mut Context<'_, T>,
    activate: impl Fn(&mut T, &mut Window, &mut Context<'_, T>) + Clone + 'static,
) -> gpui::Stateful<gpui::Div> {
    let key_activate = activate.clone();
    element
        .track_focus(focus)
        .tab_stop(true)
        .on_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    key_activate(this, window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| activate(this, window, cx)),
        )
}

impl AppRoot {
    /// 分屏空间校验只使用项目内容区，不把活动栏和侧栏宽度算给面板。
    pub(super) fn project_viewport(&self, window: &Window) -> LogicalSize {
        let viewport = super::content_viewport_size(window);
        let width = viewport.width
            - ui::px(super::sidebar::ACTIVITY_BAR_WIDTH).as_f32()
            - self.visible_sidebar_width(viewport.width);
        LogicalSize::new(width.max(0.0), viewport.height)
    }

    /// 鼠标入口统一回到命令目录，避免按钮复制终端创建链。
    pub(super) fn new_terminal_from_pointer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let shell = self.shell.clone();
        if let Err(error) = self.execute_command(
            CommandId::NewTerminal,
            CommandSource::Pointer,
            CommandTarget::Focused,
            Some(CommandParameters::NewTerminal {
                shell,
                project_root: None,
                cwd: None,
            }),
            window,
            cx,
        ) {
            super::events::notify_new_terminal_failed(cx);
            log::warn!("新建终端命令失败: {error}");
        }
    }

    /// 只铺陈活跃项目；隐藏项目的实体仍由 ProjectView 强持。
    fn render_active_project(&self, cx: &Context<'_, Self>) -> AnyElement {
        let Some(project_id) = self.snapshot.registry().active() else {
            return self.render_no_project_empty(cx);
        };
        let Some(project) = self.snapshot.registry().project(project_id) else {
            return self.render_no_project_empty(cx);
        };
        let Some(project_entity) = self.projects.get(&project_id) else {
            return self.render_no_project_empty(cx);
        };
        let project_view = project_entity.read(cx);
        let layout = project.layout();
        let content = layout
            .tree()
            .map(|tree| {
                self.render_split_node(tree, project_id, layout, project_view, &mut Vec::new(), cx)
            })
            .unwrap_or_else(|| self.render_project_empty(cx));
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .track_focus(&project_view.focus_handle)
            .key_context(super::layout::PROJECT_LAYOUT_KEY_CONTEXT)
            .debug_selector(|| "app-root-content".to_owned())
            .child(content)
            .into_any_element()
    }

    fn render_split_node(
        &self,
        node: &SplitTree<PanelGroupId>,
        project_id: slterm_workspace::ProjectId,
        layout: &ProjectLayout,
        project: &ProjectView,
        path: &mut Vec<bool>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        match node {
            SplitTree::Leaf(group_id) => self.render_group(*group_id, layout, project, cx),
            SplitTree::Split {
                direction,
                ratio,
                first,
                second,
                ..
            } => {
                let direction = *direction;
                let committed_ratio = *ratio;
                let ratio = self
                    .split_drag
                    .as_ref()
                    .filter(|drag| {
                        drag.project_id == project_id && drag.path.as_slice() == path.as_slice()
                    })
                    .map(|drag| drag.preview)
                    .unwrap_or(committed_ratio);
                path.push(false);
                let first = self.render_split_node(first, project_id, layout, project, path, cx);
                path.pop();
                path.push(true);
                let second = self.render_split_node(second, project_id, layout, project, path, cx);
                path.pop();
                let divider_path = format!("{path:?}");
                let split_path = path.clone();
                let divider_focus = self
                    .split_dividers
                    .get(&(project_id, split_path.clone()))
                    .expect("渲染前必须已注册当前分隔线")
                    .handle
                    .clone();
                let left_path = split_path.clone();
                let right_path = split_path.clone();
                let up_path = split_path.clone();
                let down_path = split_path.clone();
                let hit_path = split_path.clone();
                let hit_debug_path = divider_path.clone();
                let hit_id = SharedString::from(format!("split-divider-hit-{divider_path}"));
                let hit = div()
                    .id(hit_id)
                    .map(|hit| match direction {
                        SplitDirection::LeftRight => hit
                            .top_0()
                            .bottom_0()
                            .left(px(-ui::px(HIT_SLOP).as_f32()))
                            .w(ui::px(HIT_SLOP * 2.0 + DIVIDER_GAP))
                            .cursor_col_resize(),
                        SplitDirection::TopBottom => hit
                            .left_0()
                            .right_0()
                            .top(px(-ui::px(HIT_SLOP).as_f32()))
                            .h(ui::px(HIT_SLOP * 2.0 + DIVIDER_GAP))
                            .cursor_row_resize(),
                    })
                    .absolute()
                    .hover(|style| style.bg(cx.theme().divider_hover()))
                    .debug_selector(move || format!("app-root-divider-hit-{hit_debug_path}"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event, window, cx| {
                            this.begin_split_drag(
                                super::SplitDragTarget {
                                    project_id,
                                    path: hit_path.clone(),
                                    direction,
                                    ratio: committed_ratio,
                                },
                                event,
                                window,
                                cx,
                            );
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.finish_split_drag(window, cx)),
                    );
                let divider = div()
                    .relative()
                    .flex_shrink_0()
                    .track_focus(&divider_focus)
                    .key_context(super::layout::SPLIT_DIVIDER_KEY_CONTEXT)
                    .focus_visible(|style| style.bg(cx.theme().accent))
                    .on_action(cx.listener(move |this, _: &AdjustSplitLeft, window, cx| {
                        this.resize_split_action(
                            left_path.clone(),
                            committed_ratio,
                            -0.02,
                            window,
                            cx,
                        );
                    }))
                    .on_action(cx.listener(move |this, _: &AdjustSplitRight, window, cx| {
                        this.resize_split_action(
                            right_path.clone(),
                            committed_ratio,
                            0.02,
                            window,
                            cx,
                        );
                    }))
                    .on_action(cx.listener(move |this, _: &AdjustSplitUp, window, cx| {
                        this.resize_split_action(
                            up_path.clone(),
                            committed_ratio,
                            -0.02,
                            window,
                            cx,
                        );
                    }))
                    .on_action(cx.listener(move |this, _: &AdjustSplitDown, window, cx| {
                        this.resize_split_action(
                            down_path.clone(),
                            committed_ratio,
                            0.02,
                            window,
                            cx,
                        );
                    }))
                    .debug_selector(move || format!("app-root-divider-{divider_path}"))
                    .map(|bar| match direction {
                        SplitDirection::LeftRight => bar.w(ui::px(DIVIDER_GAP)).h_full(),
                        SplitDirection::TopBottom => bar.h(ui::px(DIVIDER_GAP)).w_full(),
                    })
                    .bg(cx.theme().border.opacity(0.35))
                    .child(hit);
                div()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .map(|element| match direction {
                        SplitDirection::LeftRight => element.flex_row(),
                        SplitDirection::TopBottom => element.flex_col(),
                    })
                    .child(
                        div()
                            .min_w_0()
                            .min_h_0()
                            .map(|element| match direction {
                                SplitDirection::LeftRight => element.h_full().w(relative(ratio)),
                                SplitDirection::TopBottom => element.w_full().h(relative(ratio)),
                            })
                            .child(first),
                    )
                    .child(divider)
                    .child(div().flex_1().min_w_0().min_h_0().child(second))
                    .into_any_element()
            }
        }
    }
}

impl AppRoot {
    fn render_group(
        &self,
        group_id: PanelGroupId,
        layout: &ProjectLayout,
        project: &ProjectView,
        cx: &Context<'_, AppRoot>,
    ) -> AnyElement {
        let active = layout.group(group_id).map(|group| group.active());
        let content = active.and_then(|active| {
            project
                .panels
                .values()
                .find(|panel| &panel.view_key == active)
                .map(|panel| panel.render_element())
        });
        let terminal_id = active.and_then(|active| match active {
            ViewKey::Terminal { terminal_id, .. } => Some(*terminal_id),
            _ => None,
        });
        let terminal_selector = terminal_id.map(|id| format!("app-root-terminal-{id}"));
        let tab_bar = self.render_tab_bar(layout.project_id(), group_id, layout, cx);
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .debug_selector(move || format!("app-root-group-{group_id}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    if let Some(terminal_id) = terminal_id
                        && let Err(error) = this.activate_terminal(terminal_id, window, cx)
                    {
                        log::warn!("鼠标激活终端失败: {error}");
                    }
                }),
            )
            .child(tab_bar)
            .children(content.map(|content| {
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .debug_selector(move || {
                        terminal_selector
                            .clone()
                            .unwrap_or_else(|| "app-root-view".to_owned())
                    })
                    .child(content)
            }))
            .children(self.render_layout_menu(group_id))
            .into_any_element()
    }
}

impl AppRoot {
    /// 无活跃项目：typed 说明与添加项目／打开设置两个真实入口。
    fn render_no_project_empty(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let root = cx.weak_entity();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .debug_selector(|| "app-root-empty".to_owned())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::LayoutNoActiveProject)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child({
                                let root = root.clone();
                                Button::new("empty-add-project")
                                    .label(language.text(Message::SidebarNavAddProject))
                                    .debug_selector(|| "app-root-empty-add-project".to_owned())
                                    .on_click(move |_, window, cx| {
                                        let _ = root.update(cx, |root, cx| {
                                            root.start_add_project(window, cx);
                                        });
                                    })
                            })
                            .child(
                                Button::new("empty-open-settings")
                                    .label(language.text(Message::SidebarSettingsButton))
                                    .debug_selector(|| "app-root-empty-open-settings".to_owned())
                                    .on_click(move |_, window, cx| {
                                        let _ = root.update(cx, |root, cx| {
                                            root.open_settings_overlay(window, cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 活跃项目布局为空时的主区空态；按钮走统一命令目录。
    fn render_project_empty(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let root = cx.weak_entity();
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .debug_selector(|| "app-root-empty".to_owned())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::LayoutEmptyProjectHint)),
                    )
                    .child(
                        Button::new("empty-new-terminal")
                            .label(language.text(Message::SettingsShortcutsNewTerminal))
                            .debug_selector(|| "app-root-empty-new-terminal".to_owned())
                            .on_click(move |_, window, cx| {
                                let _ = root.update(cx, |root, cx| {
                                    root.new_terminal_from_pointer(window, cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        // 菜单目标已关闭/移除：在渲染下一帧前收合，避免悬空动作或焦点模态残留。
        if let Some(terminal_id) = self
            .terminal_context_menu
            .as_ref()
            .map(|state| state.terminal_id)
            && !self.terminal_context_menu_target_valid(terminal_id, cx)
            && let Err(error) = self.close_terminal_context_menu(window, cx)
        {
            log::warn!("终端右键菜单自动收合失败: {error:?}");
        }
        // 视图手势只登记意图；设置校验、持久化与热应用统一在本帧后执行。
        let intents = crate::app_shell::settings_intents::take_all();
        if !intents.is_empty() {
            cx.defer_in(window, move |root, _window, cx| {
                root.apply_settings_intents(intents, cx);
            });
        }
        // Explorer 根接线幂等且只读项目快照；实际后台读取延迟到 effect 周期。
        if self.side_view_roots_generation != Some(self.snapshot_generation) {
            self.side_view_roots_generation = Some(self.snapshot_generation);
            cx.defer_in(window, |root, window, cx| {
                root.sync_side_view_roots(window, cx)
            });
        }
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .track_focus(&self.workspace_focus)
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::OpenSettings,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("打开设置浮层命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomUiIn, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ZoomUiIn,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("放大界面命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomUiOut, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ZoomUiOut,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("缩小界面命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomUiReset, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ZoomUiReset,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("重置界面缩放命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &NewTerminal, window, cx| {
                let shell = this.shell.clone();
                if let Err(error) = this.execute_command(
                    CommandId::NewTerminal,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    Some(CommandParameters::NewTerminal {
                        shell,
                        project_root: None,
                        cwd: None,
                    }),
                    window,
                    cx,
                ) {
                    log::warn!("新建终端命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                let viewport = this.project_viewport(window);
                let shell = this.shell.clone();
                if let Err(error) = this.execute_command(
                    CommandId::SplitRight,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    Some(CommandParameters::Split {
                        ratio: 0.5,
                        viewport,
                        shell,
                    }),
                    window,
                    cx,
                ) {
                    log::warn!("横向拆分终端命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                let viewport = this.project_viewport(window);
                let shell = this.shell.clone();
                if let Err(error) = this.execute_command(
                    CommandId::SplitDown,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    Some(CommandParameters::Split {
                        ratio: 0.5,
                        viewport,
                        shell,
                    }),
                    window,
                    cx,
                ) {
                    log::warn!("纵向拆分终端命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &OpenLayoutMenu, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::OpenLayoutMenu,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("打开布局菜单失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ToggleSidebar,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("切换侧栏命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateNav, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ActivateNavView,
                    CommandSource::Keyboard,
                    CommandTarget::SideView(slterm_workspace::SideViewId::Nav),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("激活导航视图命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateExplorer, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ActivateExplorerView,
                    CommandSource::Keyboard,
                    CommandTarget::SideView(slterm_workspace::SideViewId::Explorer),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("激活文件视图命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateCommit, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ActivateCommitView,
                    CommandSource::Keyboard,
                    CommandTarget::SideView(slterm_workspace::SideViewId::Commit),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("激活提交视图命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateAgentHistory, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ActivateAgentHistoryView,
                    CommandSource::Keyboard,
                    CommandTarget::SideView(slterm_workspace::SideViewId::AgentHistory),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("激活 Agent 历史视图命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ActivateAgentFiles, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ActivateAgentFilesView,
                    CommandSource::Keyboard,
                    CommandTarget::SideView(slterm_workspace::SideViewId::AgentFiles),
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("激活 Agent 文件视图命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &AddProject, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::AddProject,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("添加项目命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &RenameProject, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::RenameProject,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("重命名项目命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &MoveProject, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::MoveProject,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("移动项目命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &ShowProjectInExplorer, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::ShowProjectInExplorer,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("在资源管理器中显示命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &FocusActivityBar, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::FocusActivityBar,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("聚焦活动栏命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &CloseActivePanel, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::CloseActivePanel,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("关闭当前面板命令失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &CloseActiveTerminal, window, cx| {
                match this.execute_command(
                    CommandId::CloseActiveTerminal,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    Ok(CommandOutcome::TerminalClosed(record)) => drop(record),
                    Ok(_) => unreachable!("关闭终端命令结果类型不匹配"),
                    Err(error) => log::warn!("关闭聚焦终端命令失败: {error}"),
                }
            }))
            .on_action(cx.listener(|this, _: &FocusNextPanel, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::FocusNextPanel,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("循环到下一面板失败: {error}");
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPreviousPanel, window, cx| {
                if let Err(error) = this.execute_command(
                    CommandId::FocusPreviousPanel,
                    CommandSource::Keyboard,
                    CommandTarget::Focused,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("循环到上一面板失败: {error}");
                }
            }))
            .bg(cx.theme().background)
            .flex()
            .flex_col()
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .relative()
                    .h(px(super::content_viewport_size(window).height))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .child(self.render_activity_bar(cx))
                    .children(self.render_sidebar(window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_active_project(cx)),
                    )
                    .children(self.render_sidebar_width_overlay(window, cx)),
            )
            .children(self.render_split_drag_overlay(cx))
            .children(self.render_side_button_drag_overlay(window, cx))
            .children(self.render_sidebar_drag_overlay(cx))
            // 模态层序：非模态设置浮层 → 应用内通知 → 对话框/决定面 → 菜单。
            // 焦点管理器同时只允许一个聚焦模态，同层内不存在多模态叠放。
            .children(self.render_settings_overlay(cx))
            .children(self.render_in_app_notices(window, cx))
            .children(self.render_close_failure_entry(cx))
            .children(self.render_settings_import(cx))
            .children(self.render_update_prompt(cx))
            .children(self.render_cleanup_dialog(cx))
            .children(self.render_diagnostics_dialog(cx))
            .children(self.render_backup_dialog(cx))
            .children(self.render_agent_roots_dialog(cx))
            .children(super::agent_files_ops::render_agent_files_paste_dialog(
                self, window, cx,
            ))
            .children(super::explorer::render_explorer_paste_dialog(
                self, window, cx,
            ))
            .children(super::explorer::render_explorer_delete_confirm(
                self, window, cx,
            ))
            .children(
                super::agent_files_render::render_agent_files_delete_confirm(self, window, cx),
            )
            .children(self.render_plan_balance_dialog(cx))
            .children(super::commit::render_commit_confirmation(self, cx))
            .children(self.render_close_decision(cx))
            .children(self.render_close_progress(cx))
            .children(self.render_close_failure(cx))
            .children(self.render_save_conflict(cx))
            .children(self.render_encoding_prompt(cx))
            .children(self.render_nav_restore_confirm(cx))
            .children(self.render_nav_remove_confirm(cx))
            .children(self.render_terminal_close_confirm(cx))
            .children(self.render_terminal_rename(cx))
            .children(self.render_build_directory_notice(cx))
            .children(self.render_nav_history_delete_confirm(cx))
            .children(self.render_terminal_context_menu())
            .children(self.render_nav_project_menu())
            .children(self.render_nav_history_menu())
            .children(self.render_sidebar_menu())
            .children(self.render_language_selector_menu())
    }
}
