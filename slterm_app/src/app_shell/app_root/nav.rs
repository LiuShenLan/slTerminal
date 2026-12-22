//! 导航视图：项目列表的显示、激活与移除入口。
//!
//! 激活与移除只派发到 AppRoot 的统一命令链（`activate_project`／
//! `remove_project`），不在视图内复制守卫、布局或关闭逻辑。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, AppContext as _, Context, FocusHandle, Focusable as _, Subscription, Window, point,
};
use gpui_component::input::{InputEvent, InputState};
use slterm_path::CanonicalPath;
use slterm_workspace::{ProjectId, ProjectRootStatus, RunIntent, TerminalId, ViewKey};

use super::AppRoot;
use super::events::AgentHistoryRestoreFailure as RestoreFailure;
use super::menu::{MenuAvailability, MenuEntry, MenuSurface};
use super::nav_actions::{notify_history_restore_completed, resolve_history_restore_cwd_checked};
use super::nav_agents::{self, NavAgentRow};
use super::nav_header::NavFilterState;
use super::navigation::{self, deepest_project_for_cwd};
use super::side_view::SideView;
use super::sidebar_menu::render_anchored_popup;
use super::task_service::TaskId;
use crate::i18n::Message;

pub(super) struct NavProjectRow {
    pub(super) id: ProjectId,
    pub(super) display_name: String,
    pub(super) active: bool,
    /// 启动探测得到的根状态：非就绪行显示徽标与直接重定位入口。
    pub(super) root_status: ProjectRootStatus,
    /// 项目根的展示路径；项目行 tooltip 使用，不参与项目身份。
    pub(super) root_display: String,
    /// 该项目下当前运行的 agent 页签；按布局顺序排列。
    pub(super) agents: Vec<NavAgentRow>,
}

/// 导航投影跳过原因类型；运行态不保留计数，不进入持久状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct NavGateSkips {
    _private: (),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NavFocusRow {
    Project(ProjectId),
    Agent {
        project: ProjectId,
        terminal: TerminalId,
    },
}

pub(super) struct NavRuntime {
    pub(super) projects: Vec<NavProjectRow>,
    /// 键盘焦点行；只存稳定身份，过滤或数据刷新后按当前可见行重新定位。
    pub(super) focus: Option<NavFocusRow>,
    /// 添加项目在途：顶部按钮与空态按钮共享同一禁用态。
    pub(super) adding: bool,
    pub(super) rename: Option<NavRenameState>,
    /// 头部过滤框与查询；只影响展示与命中，不改项目注册或顺序。
    pub(super) filter: Option<NavFilterState>,
    pub(super) filter_query: String,
    pub(super) scroll: gpui::ScrollHandle,
    /// 待项目批次就绪后应用的持久滚动偏移。
    pub(super) restoring_scroll: Option<f64>,
    /// 下一次渲染请求把活动行滚入可见；成功后清除，避免锁住用户滚动。
    pub(super) scroll_active: bool,
}

pub(super) struct NavRenameState {
    pub(super) project_id: ProjectId,
    pub(super) input: gpui::Entity<InputState>,
    _subscription: Subscription,
    _blur: Subscription,
}

#[derive(Clone, Copy)]
pub(super) enum NavProjectMenuAction {
    Rename,
    MoveUp,
    MoveDown,
    Show,
    Relocate,
    Remove,
}

/// 未归属会话创建项目前的显式确认；只描述目标根，不预建项目或终端。
pub(super) struct NavRestoreConfirm {
    project_root: CanonicalPath,
    session_cwd: CanonicalPath,
    resume: Option<String>,
    focus_handle: FocusHandle,
    registration: super::focus_manager::FocusRegistration,
}

impl NavRuntime {
    pub(super) fn new() -> Self {
        Self {
            projects: Vec::new(),
            focus: None,
            adding: false,
            rename: None,
            filter: None,
            filter_query: String::new(),
            scroll: gpui::ScrollHandle::new(),
            restoring_scroll: None,
            scroll_active: false,
        }
    }
}

impl SideView {
    /// 把一次 UI 触发延迟投递到 AppRoot 并在窗口上下文中结算。
    pub(super) fn defer_root_action(
        &self,
        window: &Window,
        cx: &mut Context<'_, Self>,
        action: impl FnOnce(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) + 'static,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| action(root, window, cx));
            });
        });
    }

    fn defer_root(
        &self,
        cx: &mut Context<'_, Self>,
        action: impl FnOnce(&mut AppRoot, &mut Context<'_, AppRoot>) + 'static,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = root_handle.update(cx, |root, cx| action(root, cx));
        });
    }

    pub(super) fn ensure_nav(&mut self) {
        if self.nav.is_none() {
            let restored = match &self.state {
                slterm_sidebar::SideViewState::Nav(nav) => Some(nav.scroll()),
                _ => None,
            };
            let mut runtime = NavRuntime::new();
            runtime.restoring_scroll = restored.filter(|scroll| *scroll > 0.0);
            self.nav = Some(runtime);
        }
    }

    pub(super) fn nav_set_projects(
        &mut self,
        projects: Vec<NavProjectRow>,
        cx: &mut Context<'_, Self>,
    ) {
        let hide_rename = {
            let Some(runtime) = &mut self.nav else {
                return;
            };
            let active_id = |rows: &[NavProjectRow]| {
                rows.iter()
                    .find(|project| project.active)
                    .map(|project| project.id)
            };
            let previous_active = active_id(&runtime.projects);
            runtime.projects = projects;
            let hide_rename = runtime.rename.as_ref().is_some_and(|rename| {
                !runtime
                    .projects
                    .iter()
                    .any(|row| row.id == rename.project_id)
            });
            // 仅在活跃项目变化/首次装载时把活动行滚入视野；状态/标题刷新
            // 不得抢回用户滚动位置。过滤变化由 nav_set_filter 单独触发。
            runtime.scroll_active = previous_active != active_id(&runtime.projects);
            hide_rename
        };
        if hide_rename {
            self.nav_cancel_rename(cx);
        } else {
            cx.notify();
        }
        self.nav_prune_focus(cx);
    }

    /// 过滤或项目刷新后隐藏的焦点行立即清空，菜单与键盘只认可当前可见行。
    pub(super) fn nav_prune_focus(&mut self, cx: &mut Context<'_, Self>) {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let Some(runtime) = &mut self.nav else {
            return;
        };
        let rows = Self::nav_focus_rows(runtime, language);
        if runtime.focus.is_some_and(|focus| !rows.contains(&focus)) {
            runtime.focus = None;
            cx.notify();
        }
    }

    /// 添加项目在途状态：两个入口共享同一禁用态。
    pub(super) fn nav_set_adding(&mut self, adding: bool, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.nav else {
            return;
        };
        if runtime.adding == adding {
            return;
        }
        runtime.adding = adding;
        cx.notify();
    }

    /// 行内重命名：Enter 提交、Escape 或失焦取消。
    pub(super) fn nav_begin_rename(
        &mut self,
        project_id: ProjectId,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.nav else {
            return;
        };
        if runtime
            .rename
            .as_ref()
            .is_some_and(|rename| rename.project_id == project_id)
        {
            return;
        }
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(name.to_owned(), window, cx);
            state
        });
        let subscription =
            cx.subscribe_in(&input, window, |view, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.nav_commit_rename(window, cx);
                }
            });
        let focus = input.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, |view, _, cx| {
            view.nav_cancel_rename(cx);
        });
        focus.focus(window, cx);
        runtime.rename = Some(NavRenameState {
            project_id,
            input,
            _subscription: subscription,
            _blur: blur,
        });
        cx.notify();
    }

    pub(super) fn nav_rename_input(&self) -> Option<gpui::Entity<InputState>> {
        self.nav
            .as_ref()
            .and_then(|runtime| runtime.rename.as_ref())
            .map(|rename| rename.input.clone())
    }

    fn nav_commit_rename(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(rename) = self
            .nav
            .as_ref()
            .and_then(|runtime| runtime.rename.as_ref())
        else {
            return;
        };
        let name = rename.input.read(cx).value().to_string();
        let project_id = rename.project_id;
        self.defer_root(cx, move |root, cx| {
            match root.rename_project_from_request(project_id, name, cx) {
                Ok(()) => root.finish_nav_rename(cx),
                Err(error) => {
                    log::warn!("项目重命名被拒绝: {error}");
                    root.notify_nav_rename_rejected(cx);
                }
            }
        });
    }

    pub(super) fn nav_cancel_rename(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.nav else {
            return;
        };
        if runtime.rename.take().is_some() {
            cx.notify();
        }
        self.defer_root(cx, |root, cx| {
            // 若已开始新的重命名草稿，推迟清理不得误删新焦点注册。
            let draft_active = root
                .side_views
                .instance(slterm_workspace::SideViewId::Nav)
                .is_some_and(|view| view.read(cx).nav_rename_input().is_some());
            if !draft_active {
                root.cleanup_nav_rename_focus(cx);
            }
        });
    }

    pub(super) fn nav_start_add(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.defer_root_action(window, cx, |root, window, cx| {
            root.start_add_project(window, cx);
        });
    }

    pub(super) fn nav_open_project_menu(
        &mut self,
        id: ProjectId,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.defer_root_action(window, cx, move |root, window, cx| {
            if let Err(error) = root.open_nav_project_menu(id, position, window, cx) {
                log::warn!("导航项目菜单打开失败: {error:?}");
            }
        });
    }

    /// 过滤后扁平可见行：项目行后紧跟其可见 agent 子行。
    fn nav_focus_rows(runtime: &NavRuntime, language: crate::i18n::UiLanguage) -> Vec<NavFocusRow> {
        let query = runtime.filter_query.trim().to_lowercase();
        let mut rows = Vec::new();
        for (project_index, agents) in
            nav_agents::visible_projects(&runtime.projects, &query, language)
        {
            let project = &runtime.projects[project_index];
            rows.push(NavFocusRow::Project(project.id));
            for agent_index in agents {
                rows.push(NavFocusRow::Agent {
                    project: project.id,
                    terminal: project.agents[agent_index].terminal_id,
                });
            }
        }
        rows
    }

    fn nav_reveal_row(runtime: &NavRuntime, rows: &[NavFocusRow], index: usize) {
        let row_height = |row: &NavFocusRow| match row {
            NavFocusRow::Project(_) => 24.0,
            NavFocusRow::Agent { .. } => 22.0,
        };
        let top: f32 = rows.iter().take(index).map(row_height).sum();
        let bottom = top + row_height(&rows[index]);
        let viewport = f32::from(runtime.scroll.bounds().size.height);
        if viewport <= 0.0 {
            return;
        }
        let offset = -f32::from(runtime.scroll.offset().y);
        let target = if top < offset {
            top
        } else if bottom > offset + viewport {
            bottom - viewport
        } else {
            offset
        };
        if (target - offset).abs() > f32::EPSILON {
            runtime
                .scroll
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-target)));
        }
    }

    /// 导航方向键、Home/End 与 Enter；过滤或重命名输入聚焦时不抢占按键。
    /// Escape：先清过滤，再取消重命名；不会关闭导航视图。
    pub(super) fn nav_escape(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let has_query = self
            .nav
            .as_ref()
            .is_some_and(|runtime| !runtime.filter_query.trim().is_empty());
        if has_query {
            self.nav_clear_filter(window, cx);
        } else {
            self.nav_cancel_rename(cx);
        }
    }

    pub(super) fn nav_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let input_focused = self.nav.as_ref().is_some_and(|runtime| {
            [
                runtime.filter.as_ref().map(|filter| &filter.input),
                runtime.rename.as_ref().map(|rename| &rename.input),
            ]
            .into_iter()
            .flatten()
            .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
        });
        if input_focused {
            return;
        }
        if event.keystroke.key == "f5" {
            self.nav_refresh(window, cx);
            return;
        }
        if (event.keystroke.key == "f10" && event.keystroke.modifiers.shift)
            || event.keystroke.key == "contextmenu"
            || event.keystroke.key == "menu"
        {
            let language = cx.global::<crate::app_shell::config::Settings>().language;
            let focused = self.nav.as_ref().and_then(|runtime| {
                let rows = Self::nav_focus_rows(runtime, language);
                runtime.focus.filter(|focus| rows.contains(focus))
            });
            if let Some(NavFocusRow::Project(project)) = focused {
                self.nav_open_project_menu(project, None, window, cx);
            }
            return;
        }
        let Some(runtime) = &mut self.nav else {
            return;
        };
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let rows = Self::nav_focus_rows(runtime, language);
        if rows.is_empty() {
            return;
        }
        let current = runtime
            .focus
            .and_then(|focus| rows.iter().position(|row| *row == focus));
        let key = event.keystroke.key.as_str();
        let target = match key {
            "down" => match current {
                Some(index) => (index + 1).min(rows.len() - 1),
                None => 0,
            },
            "up" => match current {
                Some(index) => index.saturating_sub(1),
                None => rows.len() - 1,
            },
            "home" => 0,
            "end" => rows.len() - 1,
            "left" => match current.map(|index| rows[index]) {
                Some(NavFocusRow::Agent { project, .. }) => rows
                    .iter()
                    .position(|row| *row == NavFocusRow::Project(project))
                    .unwrap_or(0),
                Some(NavFocusRow::Project(_)) | None => return,
            },
            "right" => match current.map(|index| rows[index]) {
                Some(NavFocusRow::Project(project)) => {
                    let index = current.unwrap_or(0);
                    match rows.get(index + 1) {
                        Some(NavFocusRow::Agent { project: next, .. }) if *next == project => {
                            index + 1
                        }
                        _ => return,
                    }
                }
                Some(NavFocusRow::Agent { .. }) | None => return,
            },
            "enter" => {
                let Some(index) = current else {
                    return;
                };
                match rows[index] {
                    NavFocusRow::Project(id) => self.nav_activate(id, window, cx),
                    NavFocusRow::Agent { terminal, .. } => {
                        self.nav_activate_agent(terminal, window, cx);
                    }
                }
                return;
            }
            _ => return,
        };
        runtime.focus = Some(rows[target]);
        Self::nav_reveal_row(runtime, &rows, target);
        cx.notify();
    }

    /// 导航行直接重定位：复用既有目录选择与提交链。
    pub(super) fn nav_relocate(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.defer_root_action(window, cx, move |root, window, cx| {
            root.start_project_relocation(id, window, cx);
        });
    }

    pub(super) fn nav_remove(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.defer_root_action(window, cx, move |root, window, cx| {
            let _ = root.remove_project(id, window, cx);
        });
    }
}

/// 历史归属派生缓存：按项目快照代次与词法 cwd 键记忆化，代次变化立即失效。
impl AppRoot {
    /// 项目列表同步：名称与活跃项来自唯一快照。
    pub(super) fn sync_nav_projects(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_nav_rows(cx);
        self.sync_agent_history(cx);
    }

    /// 导航行同步：项目快照、agent 生命周期与终端标题变化共用这一入口。
    pub(super) fn sync_nav_rows(&mut self, cx: &mut Context<'_, Self>) {
        let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::Nav)
            .cloned()
        else {
            return;
        };
        let active = self.snapshot.registry().active();
        let projects = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| {
                let project_id = project.id();
                let terminal_views = project
                    .layout()
                    .view_keys()
                    .into_iter()
                    .filter(|view| matches!(view, ViewKey::Terminal { .. }))
                    .collect::<Vec<_>>();
                let agents = terminal_views
                    .iter()
                    .filter_map(|view_key| {
                        let ViewKey::Terminal { terminal_id, .. } = view_key else {
                            return None;
                        };
                        let record = self.snapshot.terminal(*terminal_id)?;
                        if record.run_intent() == RunIntent::Exited {
                            return None;
                        }
                        let panel_id = self.panel_for_view(project_id, view_key, cx).ok()?;
                        let host = self
                            .agents
                            .host(crate::gpui_terminal::PaneId(panel_id.sequence()))?;
                        // Seed 只是恢复提示，不单独成行；Process/命令边界/hook/屏幕任一可见。
                        if !host.has_visible_identity() {
                            return None;
                        }
                        let kind = host
                            .program()
                            .and_then(crate::ai_agents::resolve_agent_kind);
                        let title = match kind {
                            Some(kind)
                                if !self.terminal_has_display_title(
                                    project_id,
                                    *terminal_id,
                                    cx,
                                ) =>
                            {
                                kind.display_name().to_owned()
                            }
                            _ => self.tab_display_title(view_key, &terminal_views, cx),
                        };
                        Some(NavAgentRow {
                            terminal_id: *terminal_id,
                            title,
                            status: self.terminal_agent_status(*terminal_id, cx),
                            kind,
                        })
                    })
                    .collect();
                NavProjectRow {
                    id: project_id,
                    display_name: project.display_name().to_owned(),
                    active: Some(project_id) == active,
                    root_status: self.effective_root_status(project_id),
                    root_display: project
                        .root()
                        .as_path()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    agents,
                }
            })
            .collect::<Vec<_>>();
        self.nav_gate_skips = NavGateSkips::default();
        view.update(cx, |view, cx| {
            view.ensure_nav();
            view.nav_set_projects(projects, cx);
        });
    }

    /// 导航激活入口：与命令目录共用同一激活链。
    pub(super) fn handle_nav_activate(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        self.activate_project(id, window, cx)?;
        self.request_project_root_recheck(window, cx);
        Ok(())
    }

    /// 导航 agent 子行入口：先激活项目，再复用统一终端激活链。
    pub(super) fn handle_nav_activate_terminal(
        &mut self,
        terminal_id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let project_id = self
            .snapshot
            .terminal(terminal_id)
            .map(|record| record.project_id())
            .ok_or(super::commands::AppRootError::MissingPanel)?;
        self.activate_project(project_id, window, cx)?;
        self.activate_terminal(terminal_id, window, cx)
    }

    /// 项目行菜单：右键与后续键盘入口共用同一菜单实体与收合订阅。
    pub(super) fn open_nav_project_menu(
        &mut self,
        project_id: ProjectId,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.nav_project_menu.is_some() {
            self.close_nav_project_menu(window, cx)?;
        }
        let projects = self.snapshot.registry().projects();
        let Some(index) = projects
            .iter()
            .position(|project| project.id() == project_id)
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let project_count = projects.len();
        let trigger = self.focus_manager.workspace_token();
        let root = cx.weak_entity();
        let availability = |disabled: bool, reason: Message| {
            if disabled {
                MenuAvailability::Unavailable(reason)
            } else {
                MenuAvailability::Available
            }
        };
        let entries = [
            (
                Message::NavProjectMenuRename,
                "nav-project-menu-rename",
                NavProjectMenuAction::Rename,
                MenuAvailability::Available,
            ),
            (
                Message::NavProjectMenuMoveUp,
                "nav-project-menu-move-up",
                NavProjectMenuAction::MoveUp,
                availability(index == 0, Message::NavProjectMenuMoveUpDisabled),
            ),
            (
                Message::NavProjectMenuMoveDown,
                "nav-project-menu-move-down",
                NavProjectMenuAction::MoveDown,
                availability(
                    index + 1 >= project_count,
                    Message::NavProjectMenuMoveDownDisabled,
                ),
            ),
            (
                Message::NavProjectMenuShow,
                "nav-project-menu-show",
                NavProjectMenuAction::Show,
                MenuAvailability::Available,
            ),
            (
                Message::NavProjectMenuRelocate,
                "nav-project-menu-relocate",
                NavProjectMenuAction::Relocate,
                MenuAvailability::Available,
            ),
            (
                Message::NavProjectMenuRemove,
                "nav-project-menu-remove",
                NavProjectMenuAction::Remove,
                MenuAvailability::Available,
            ),
        ]
        .into_iter()
        .map(|(message, debug, action, availability)| {
            let root = root.clone();
            MenuEntry::with_availability(availability, message, debug, move |window, cx| {
                let _ = root.update(cx, |this, cx| {
                    if let Err(error) = this.close_nav_project_menu(window, cx) {
                        log::warn!("导航项目菜单关闭失败: {error:?}");
                    }
                    this.run_nav_project_menu_action(
                        project_id,
                        action,
                        index,
                        project_count,
                        window,
                        cx,
                    );
                });
            })
        })
        .collect::<Vec<_>>();
        let modal = self.install_modal_popup(
            window,
            cx,
            MenuSurface::default(),
            entries,
            trigger,
            None,
            |root, window, cx| root.close_nav_project_menu(window, cx),
            "导航项目菜单关闭失败",
        )?;
        self.nav_project_menu = Some(super::NavProjectMenu {
            position,
            menu: modal.menu,
            registration: modal.registration,
            _dismiss: modal.dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_nav_project_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let state = self.nav_project_menu.take();
        self.close_modal_state(state, |state| &state.registration, window, cx)
    }

    /// 历史行菜单：右键与键盘入口共用同一菜单实体；删除在收合后走统一命令。
    pub(super) fn open_nav_history_menu(
        &mut self,
        index: usize,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.nav_history_menu.is_some() {
            self.close_nav_history_menu(window, cx)?;
        }
        let Some(source) = self
            .agent_history
            .get(index)
            .map(|row| row.source_path.clone())
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let trigger = self.focus_manager.workspace_token();
        let root = cx.weak_entity();
        let entries = vec![MenuEntry::new(
            Message::NavHistoryMenuDelete,
            "nav-history-menu-delete",
            move |window, cx| {
                let source = source.clone();
                let _ = root.update(cx, |this, cx| {
                    if let Err(error) = this.close_nav_history_menu(window, cx) {
                        log::warn!("导航历史菜单关闭失败: {error:?}");
                    }
                    let Some(index) = this
                        .agent_history
                        .iter()
                        .position(|row| row.source_path == source)
                    else {
                        return;
                    };
                    if let Err(error) = this.request_nav_history_delete(index, window, cx) {
                        log::debug!("导航历史删除确认未打开: {error:?}");
                    }
                });
            },
        )];
        let modal = self.install_modal_popup(
            window,
            cx,
            MenuSurface::default(),
            entries,
            trigger,
            None,
            |root, window, cx| root.close_nav_history_menu(window, cx),
            "导航历史菜单关闭失败",
        )?;
        self.nav_history_menu = Some(super::NavHistoryMenu {
            position,
            menu: modal.menu,
            registration: modal.registration,
            _dismiss: modal.dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_nav_history_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let state = self.nav_history_menu.take();
        self.close_modal_state(state, |state| &state.registration, window, cx)
    }

    /// 测试注入 home：导航扫描改读该目录，不触碰进程环境或真实用户目录。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_session_home_for_test(&mut self, home: std::path::PathBuf) {
        self.session_home_for_test = Some(home);
    }

    /// 历史视图是否真实可见：实例存在、侧栏可见且入口槽位打开。
    pub(super) fn nav_history_visible(&self) -> bool {
        let state = self.side_views.state();
        let view = slterm_workspace::SideViewId::AgentHistory;
        self.side_views.instance(view).is_some()
            && state.is_visible()
            && state.button_is_visible(view)
            && state.open_slot(view).is_some()
    }

    /// 可见性转换：首次可见发起扫描，隐藏取消在途扫描；重复状态零副作用。
    pub(super) fn note_agent_history_visibility(&mut self, cx: &mut Context<'_, Self>) {
        let visible = self.nav_history_visible();
        if visible == self.agent_history_visible {
            return;
        }
        self.agent_history_visible = visible;
        if visible {
            self.refresh_nav_history(cx);
        } else {
            self.tasks.cancel(TaskId::NavHistoryScan);
        }
    }

    /// 扫描入口：仅历史视图可见且无在途任务时扫描。
    pub(super) fn refresh_nav_history(&mut self, cx: &mut Context<'_, Self>) {
        if !self.nav_history_visible() || self.tasks.is_registered(TaskId::NavHistoryScan) {
            return;
        }
        self.start_nav_history_scan(cx);
    }

    /// 手动刷新与目录事件入口：取消在途扫描，只保留最新代次。
    pub(super) fn request_nav_history_refresh(&mut self, cx: &mut Context<'_, Self>) {
        if !self.nav_history_visible() {
            return;
        }
        self.tasks.cancel(TaskId::NavHistoryScan);
        self.start_nav_history_scan(cx);
    }

    fn start_nav_history_scan(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::AgentHistory)
        {
            view.update(cx, |view, cx| view.agent_history_begin_scan(cx));
        }
        self.nav_history_generation = self.nav_history_generation.wrapping_add(1);
        let generation = self.nav_history_generation;
        let executor = cx.background_executor().clone();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let session_home = self.session_home_for_test.clone();
        let registration = self
            .tasks
            .register_with_new(TaskId::NavHistoryScan, move || {
                let scanned = executor.spawn(async move {
                    #[cfg(all(test, feature = "gpui-test-support"))]
                    if let Some(home) = session_home {
                        return crate::ai_sessions::scan_at(
                            &home,
                            crate::ai_sessions::HISTORY_SCAN_LIMIT,
                        );
                    }
                    crate::ai_sessions::scan(crate::ai_sessions::HISTORY_SCAN_LIMIT)
                });
                cx.spawn(async move |this, cx| {
                    let scanned = scanned.await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_nav_history_scan(generation, scanned, cx);
                        });
                    });
                })
            });
        if registration.is_err() {
            log::debug!("导航历史扫描任务未登记");
        }
    }

    fn finish_nav_history_scan(
        &mut self,
        generation: u64,
        scan: crate::ai_sessions::HistoryScan,
        cx: &mut Context<'_, Self>,
    ) {
        if generation != self.nav_history_generation {
            return;
        }
        self.tasks.complete(TaskId::NavHistoryScan);
        let failed = scan.failed;
        let truncated = scan.truncated;
        self.agent_history = scan
            .sessions
            .into_iter()
            .map(|session| {
                let resume = session.resume_command();
                let source_path = session.source_path().to_path_buf();
                super::agent_history::AgentHistoryRow {
                    title: session.title.clone(),
                    kind: session.source,
                    session_id: session.id.clone(),
                    cwd: session.cwd,
                    group_root: session.group_root,
                    resume,
                    modified: session.modified,
                    source_path,
                }
            })
            .collect();
        self.sync_agent_history_rows(cx);
        if let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::AgentHistory)
        {
            view.update(cx, |view, cx| {
                if failed {
                    view.agent_history_fail_scan(cx);
                } else {
                    view.agent_history_mark_ready(truncated, cx);
                }
            });
        }
    }

    pub(super) fn sync_agent_history_rows(&mut self, cx: &mut Context<'_, Self>) {
        let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::AgentHistory)
            .cloned()
        else {
            return;
        };
        let projects = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| {
                (
                    project.id(),
                    project.root().clone(),
                    project.display_name().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let project_order = projects.iter().map(|(id, _, _)| *id).collect();
        let generation = self.snapshot_generation;
        let entries =
            self.agent_history_attribution
                .derive(generation, &self.agent_history, &projects);
        view.update(cx, |view, cx| {
            view.ensure_agent_history();
            view.agent_history_set_rows(entries, project_order, cx);
        });
    }

    /// 历史视图同步入口：项目快照变化只重建归属投影，不触发重扫。
    pub(super) fn sync_agent_history(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_agent_history_rows(cx);
    }

    /// 历史监听目录：仅登记真实存在的 CLI 会话目录。
    pub(super) fn history_watch_roots(
        &self,
    ) -> Vec<(crate::ai_agents::HistoryAdapter, CanonicalPath)> {
        let Some(home) = self.session_home() else {
            return Vec::new();
        };
        crate::ai_sessions::history_adapters()
            .into_iter()
            .filter_map(|adapter| {
                let directory = crate::ai_sessions::watch_dir(&home, adapter);
                directory
                    .is_dir()
                    .then(|| CanonicalPath::new(directory).ok())
                    .flatten()
                    .map(|path| (adapter, path))
            })
            .collect()
    }

    /// 测试注入优先，生产读取启动缓存的主目录。
    pub(super) fn session_home(&self) -> Option<std::path::PathBuf> {
        #[cfg(all(test, feature = "gpui-test-support"))]
        if let Some(home) = &self.session_home_for_test {
            return Some(home.clone());
        }
        crate::platform::dirs::home_dir()
    }

    /// 恢复失败的封闭阶段映射；不把非重定位错误伪装成项目根重定位失败。
    fn agent_history_restore_failure(
        error: &super::commands::AppRootError,
    ) -> super::events::AgentHistoryRestoreFailure {
        use super::commands::AppRootError;
        use super::events::AgentHistoryRestoreFailure;

        match error {
            AppRootError::ProjectClosePending => AgentHistoryRestoreFailure::ProjectBusy,
            AppRootError::ProjectSnapshotCommitInFlight
            | AppRootError::ProjectRelocationInFlight
            | AppRootError::ProjectSnapshotRecoveryFailed
            | AppRootError::Closing => AgentHistoryRestoreFailure::SnapshotBusy,
            AppRootError::Focus(_) => AgentHistoryRestoreFailure::FocusFailed,
            AppRootError::Launch(_) | AppRootError::TerminalReconnect(_) => {
                AgentHistoryRestoreFailure::TerminalFailed
            }
            AppRootError::ProjectPath(_) => AgentHistoryRestoreFailure::PathUnavailable,
            _ => AgentHistoryRestoreFailure::ProjectFailed,
        }
    }

    fn notify_agent_history_restore_failure(
        error: &super::commands::AppRootError,
        cx: &mut Context<'_, Self>,
    ) {
        Self::notify_history_restore_failure(Self::agent_history_restore_failure(error), cx);
    }

    fn notify_history_restore_failure(failure: RestoreFailure, cx: &mut Context<'_, Self>) {
        super::events::notify_agent_history_restore_failed(failure, cx);
    }

    /// 后台复核 cwd 归属与授权，回前台只按发起身份结算。
    fn start_history_restore_task(
        &mut self,
        saved: CanonicalPath,
        project_root: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        finish: impl FnOnce(
            &mut Self,
            Result<navigation::RestoreCwd, navigation::RestoreCwdError>,
            &mut Window,
            &mut Context<'_, Self>,
        ) + 'static,
    ) {
        let resolver = self.path_resolver.clone();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let authorization_generation = crate::app_shell::authorization::current_generation();
        let registration = self
            .tasks
            .register_with_new(TaskId::NavHistoryRestore, move || {
                let checked = executor.spawn(async move {
                    resolve_history_restore_cwd_checked(
                        &resolver,
                        &saved,
                        &project_root,
                        authorization_generation,
                    )
                });
                cx.spawn(async move |this, cx| {
                    let restore = checked.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| finish(root, restore, window, cx));
                    });
                })
            });
        if registration.is_err() {
            log::debug!("导航历史恢复任务未登记");
        }
    }

    /// 已归属与未归属历史恢复共用的终端创建与命令注入收尾。
    #[allow(clippy::too_many_arguments)]
    fn attach_restored_terminal(
        &mut self,
        project_id: ProjectId,
        project_root: CanonicalPath,
        cwd: CanonicalPath,
        fallback: bool,
        resume: Option<String>,
        failure_log: &'static str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let panel = match self.new_terminal_from_request(
            self.shell.clone(),
            Some(project_root),
            Some(cwd),
            window,
            cx,
        ) {
            Ok(panel) => panel,
            Err(error) => {
                log::warn!("{failure_log}: {error}");
                Self::notify_history_restore_failure(RestoreFailure::TerminalFailed, cx);
                return;
            }
        };
        let Some(command) = resume else {
            notify_history_restore_completed(fallback, cx);
            return;
        };
        let Some(terminal_id) = self.terminal_identity(panel, cx) else {
            Self::notify_history_restore_failure(RestoreFailure::TerminalFailed, cx);
            return;
        };
        let Some((_, view)) = self.terminal_panel(project_id, terminal_id, cx) else {
            Self::notify_history_restore_failure(RestoreFailure::TerminalFailed, cx);
            return;
        };
        let queued = view.update(cx, |view, cx| view.schedule_agent_command(command, cx));
        match queued {
            crate::gpui_terminal::AgentCommandQueueOutcome::Queued => {
                notify_history_restore_completed(fallback, cx);
            }
            crate::gpui_terminal::AgentCommandQueueOutcome::Unavailable => {
                Self::notify_history_restore_failure(RestoreFailure::TerminalFailed, cx);
            }
        }
    }

    /// 导航历史恢复：已归属会话直接复用项目；未归属会话需要显式确认。
    pub(super) fn handle_nav_restore_history(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.tasks.is_registered(TaskId::NavHistoryRestore) {
            Self::notify_history_restore_failure(RestoreFailure::Busy, cx);
            return Ok(());
        }
        let Some(row) = self.agent_history.get(index).cloned() else {
            Self::notify_history_restore_failure(RestoreFailure::Stale, cx);
            self.refresh_nav_history(cx);
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let current_project = row.cwd.as_ref().and_then(|cwd| {
            deepest_project_for_cwd(
                self.snapshot
                    .registry()
                    .projects()
                    .iter()
                    .map(|project| (project.id(), project.root())),
                cwd,
            )
        });
        let Some(project_id) = current_project else {
            let Some(cwd) = row.cwd.clone() else {
                Self::notify_history_restore_failure(RestoreFailure::PathUnavailable, cx);
                return Err(super::commands::AppRootError::MissingPanel);
            };
            match navigation::resolve_restore_project(None, &cwd) {
                navigation::RestoreProject::RequiresConfirmation(root) => {
                    let project_root = row.group_root.clone().unwrap_or(root);
                    self.open_nav_restore_confirm(
                        project_root,
                        cwd,
                        row.resume.clone(),
                        window,
                        cx,
                    )?;
                }
                navigation::RestoreProject::Reuse(_) => {
                    unreachable!("未归属会话不能复用既有项目")
                }
            }
            return Ok(());
        };
        let Some(saved) = row.cwd.clone() else {
            Self::notify_history_restore_failure(RestoreFailure::PathUnavailable, cx);
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let Some(project_root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().clone())
        else {
            Self::notify_history_restore_failure(RestoreFailure::Stale, cx);
            self.refresh_nav_history(cx);
            return Err(super::commands::AppRootError::MissingPanel);
        };
        if let Err(error) = self.activate_project(project_id, window, cx) {
            Self::notify_agent_history_restore_failure(&error, cx);
            return Err(error);
        }
        let resume = row.resume.clone();
        let check_root = project_root.clone();
        self.start_history_restore_task(
            saved,
            check_root,
            window,
            cx,
            move |root, restore, window, cx| {
                root.finish_nav_history_restore(
                    project_id,
                    project_root,
                    restore,
                    resume,
                    window,
                    cx,
                );
            },
        );
        Ok(())
    }

    fn open_nav_restore_confirm(
        &mut self,
        project_root: CanonicalPath,
        session_cwd: CanonicalPath,
        resume: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.nav_restore_confirm.is_some() {
            return Ok(());
        }
        let focus_handle = cx.focus_handle();
        let registration =
            self.focus_manager
                .register_workspace_modal(&focus_handle, window, cx)?;
        self.nav_restore_confirm = Some(NavRestoreConfirm {
            project_root,
            session_cwd,
            resume,
            focus_handle,
            registration,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn cancel_nav_restore_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let confirm = self.nav_restore_confirm.take();
        self.close_modal_state(confirm, |confirm| &confirm.registration, window, cx)?;
        Ok(())
    }

    /// 确认后经统一项目打开 FIFO 创建项目，完成回执里再建终端并注入恢复命令。
    pub(super) fn accept_nav_restore_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(confirm) = self.nav_restore_confirm.take() else {
            return Ok(());
        };
        self.close_modal_focus(&confirm.registration, window, cx)?;
        let project_root = confirm.project_root;
        let target = confirm.session_cwd;
        let resume = confirm.resume;
        if self.tasks.is_registered(TaskId::NavHistoryRestore) {
            Self::notify_history_restore_failure(RestoreFailure::Busy, cx);
            return Ok(());
        }
        let check_root = project_root.clone();
        let open_root = project_root;
        self.start_history_restore_task(
            target,
            check_root,
            window,
            cx,
            move |root, restore, window, cx| match restore {
                Ok(resolved) => {
                    let fallback =
                        matches!(resolved, navigation::RestoreCwd::ProjectRootFallback(_));
                    let cwd = match resolved {
                        navigation::RestoreCwd::Saved(cwd)
                        | navigation::RestoreCwd::ProjectRootFallback(cwd) => cwd,
                    };
                    root.open_project_with_completion(
                        open_root,
                        window,
                        cx,
                        move |result, root, window, cx| {
                            root.tasks.complete(TaskId::NavHistoryRestore);
                            let project_id = match result {
                                Ok(project_id) => project_id,
                                Err(error) => {
                                    log::warn!("未归属会话创建项目失败");
                                    Self::notify_agent_history_restore_failure(&error, cx);
                                    return;
                                }
                            };
                            let Some(window) = window else {
                                Self::notify_history_restore_failure(
                                    RestoreFailure::TerminalFailed,
                                    cx,
                                );
                                return;
                            };
                            let Some(root_path) = root
                                .snapshot
                                .registry()
                                .project(project_id)
                                .map(|project| project.root().clone())
                            else {
                                Self::notify_history_restore_failure(RestoreFailure::Stale, cx);
                                return;
                            };
                            root.attach_restored_terminal(
                                project_id,
                                root_path,
                                cwd,
                                fallback,
                                resume,
                                "未归属会话恢复建终端失败",
                                window,
                                cx,
                            );
                        },
                    );
                }
                Err(_) => {
                    root.tasks.complete(TaskId::NavHistoryRestore);
                    Self::notify_history_restore_failure(RestoreFailure::PathUnavailable, cx);
                }
            },
        );
        Ok(())
    }

    pub(super) fn render_nav_restore_confirm(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let confirm = self.nav_restore_confirm.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let detail = language.format(
            Message::NavRestoreConfirmDetail,
            &[(
                "root",
                &confirm.project_root.as_path().display().to_string(),
            )],
        );
        Some(super::nav_actions::render_modal_dialog(
            cx,
            super::nav_actions::ModalDialog {
                selector: "nav-restore-confirm",
                width: 420.0,
                focus_handle: &confirm.focus_handle,
                label: "导航恢复确认",
                cancel_id: "nav-restore-cancel",
                accept_id: "nav-restore-accept",
                title: Message::NavRestoreConfirmTitle,
                detail: Some(detail),
                accept: Message::NavRestoreConfirmAccept,
                extra: Vec::new(),
            },
            AppRoot::cancel_nav_restore_confirm,
            AppRoot::accept_nav_restore_confirm,
        ))
    }

    fn finish_nav_history_restore(
        &mut self,
        project_id: ProjectId,
        project_root: CanonicalPath,
        restore: Result<navigation::RestoreCwd, navigation::RestoreCwdError>,
        resume: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::NavHistoryRestore);
        if self.ensure_not_closing().is_err() {
            return;
        }
        // 回执只按发起时的项目与根结算；项目移除或根改绑后不得写入新目标。
        if self
            .snapshot
            .registry()
            .project(project_id)
            .is_none_or(|project| project.root() != &project_root)
        {
            Self::notify_history_restore_failure(RestoreFailure::Stale, cx);
            self.refresh_nav_history(cx);
            return;
        }
        let (cwd, fallback) = match restore {
            Ok(navigation::RestoreCwd::Saved(cwd)) => (cwd, false),
            Ok(navigation::RestoreCwd::ProjectRootFallback(cwd)) => (cwd, true),
            Err(_) => {
                log::warn!("导航历史恢复失败：cwd 与项目根均不可用");
                Self::notify_history_restore_failure(RestoreFailure::PathUnavailable, cx);
                return;
            }
        };
        self.attach_restored_terminal(
            project_id,
            project_root,
            cwd,
            fallback,
            resume,
            "导航历史恢复建终端失败",
            window,
            cx,
        );
    }

    pub(super) fn render_nav_history_menu(&self) -> Option<AnyElement> {
        let state = self.nav_history_menu.as_ref()?;
        Some(render_anchored_popup(
            state.position,
            point(ui::px(8.0), ui::px(22.0)),
            "nav-history-menu".to_owned(),
            state.menu.clone(),
        ))
    }

    pub(super) fn render_nav_project_menu(&self) -> Option<AnyElement> {
        let state = self.nav_project_menu.as_ref()?;
        Some(render_anchored_popup(
            state.position,
            point(ui::px(8.0), ui::px(22.0)),
            "nav-project-menu".to_owned(),
            state.menu.clone(),
        ))
    }
}
