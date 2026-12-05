//! 导航视图：项目列表的显示、激活与移除入口。
//!
//! 激活与移除只派发到 AppRoot 的统一命令链（`activate_project`／
//! `remove_project`），不在视图内复制守卫、布局或关闭逻辑。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, AppContext as _, Context, DismissEvent, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Styled as _,
    Subscription, Window, anchored, deferred, div, point,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use slterm_path::CanonicalPath;
use slterm_workspace::{ProjectId, ProjectRootStatus, RunIntent, TerminalId, ViewKey};

use super::AppRoot;
use super::nav_agents;
use super::nav_agents::{NavAgentRow, NavProjectSync};
use super::nav_header::NavFilterState;
use super::navigation::{self, deepest_project_for_cwd};
use super::side_view::SideView;
use super::task_service::{CancellationToken, TaskId};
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
    pub(super) agents: Vec<nav_agents::NavAgentRow>,
}

/// 导航投影跳过原因；只作诊断计数，不进入持久状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct NavGateSkips {
    pub missing_record: usize,
    pub exited: usize,
    pub missing_panel: usize,
    pub missing_host: usize,
    pub invisible_identity: usize,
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
    /// 真实失焦取消；进入编辑时的还焦链抖动不触发。
    _blur: Subscription,
}

#[derive(Clone, Copy)]
enum NavProjectMenuAction {
    Rename,
    MoveUp,
    MoveDown,
    Show,
    Relocate,
    Remove,
}

/// 未归属会话创建项目前的显式确认；只描述目标根，不预建项目或终端。
pub(super) struct NavRestoreConfirm {
    row: usize,
    /// 项目根：路径分组的仓库根；未归属且无仓库根时等于会话 cwd。
    project_root: CanonicalPath,
    /// 会话真实 cwd；项目创建后作为终端 cwd。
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
        projects: Vec<NavProjectSync>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.nav else {
            return;
        };
        let previous_active = runtime
            .projects
            .iter()
            .find(|project| project.active)
            .map(|project| project.id);
        runtime.projects = projects
            .into_iter()
            .map(|project| NavProjectRow {
                id: project.id,
                display_name: project.display_name,
                active: project.active,
                root_status: project.root_status,
                root_display: project.root_display,
                agents: project.agents,
            })
            .collect();
        if runtime.rename.as_ref().is_some_and(|rename| {
            !runtime
                .projects
                .iter()
                .any(|row| row.id == rename.project_id)
        }) {
            runtime.rename = None;
        }
        let next_active = runtime
            .projects
            .iter()
            .find(|project| project.active)
            .map(|project| project.id);
        // 仅在活跃项目变化/首次装载时把活动行滚入视野；状态/标题刷新
        // 不得抢回用户滚动位置。过滤变化由 nav_set_filter 单独触发。
        runtime.scroll_active = previous_active != next_active;
        cx.notify();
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
        let Some(runtime) = &self.nav else {
            return;
        };
        let Some(rename) = &runtime.rename else {
            return;
        };
        let name = rename.input.read(cx).value().to_string();
        let project_id = rename.project_id;
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = root_handle.update(cx, |root, cx| {
                match root.rename_project_from_request(project_id, name, cx) {
                    Ok(()) => root.finish_nav_rename(cx),
                    Err(error) => {
                        log::warn!("项目重命名被拒绝: {error}");
                        root.notify_nav_rename_rejected(cx);
                    }
                }
            });
        });
    }

    pub(super) fn nav_cancel_rename(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.nav else {
            return;
        };
        if runtime.rename.take().is_some() {
            cx.notify();
        }
        if let Some(root_handle) = self.root_handle.clone() {
            cx.defer(move |cx| {
                let _ = root_handle.update(cx, |root, cx| root.cleanup_nav_rename_focus(cx));
            });
        }
    }

    pub(super) fn nav_start_add(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    root.start_add_project(window, cx);
                });
            });
        });
    }

    pub(super) fn nav_open_project_menu(
        &mut self,
        id: ProjectId,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    if let Err(error) = root.open_nav_project_menu(id, position, window, cx) {
                        log::warn!("导航项目菜单打开失败: {error:?}");
                    }
                });
            });
        });
    }

    pub(super) fn nav_activate(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    let _ = root.handle_nav_activate(id, window, cx);
                });
            });
        });
    }

    pub(super) fn nav_activate_agent(
        &mut self,
        terminal_id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    let _ = root.handle_nav_activate_terminal(terminal_id, window, cx);
                });
            });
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
            let input = self
                .nav
                .as_ref()
                .and_then(|runtime| runtime.filter.as_ref())
                .map(|filter| filter.input.clone());
            if let Some(input) = input {
                input.update(cx, |state, cx| {
                    state.set_value(String::new(), window, cx);
                });
            }
            self.nav_set_filter(String::new(), cx);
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
        if event.keystroke.key == "f5" {
            self.nav_refresh(window, cx);
            return;
        }
        let Some(runtime) = &mut self.nav else {
            return;
        };
        let input_focused = runtime
            .filter
            .as_ref()
            .map(|filter| filter.input.read(cx).focus_handle(cx))
            .into_iter()
            .chain(
                runtime
                    .rename
                    .as_ref()
                    .map(|rename| rename.input.read(cx).focus_handle(cx)),
            )
            .any(|handle| handle.is_focused(window));
        if input_focused {
            return;
        }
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
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    root.start_project_relocation(id, window, cx);
                });
            });
        });
    }

    pub(super) fn nav_remove(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    let _ = root.handle_nav_remove(id, window, cx);
                });
            });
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
        let mut skips = NavGateSkips::default();
        let projects = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| {
                let project_id = project.id();
                let layout = project.layout();
                let mut terminal_views = Vec::new();
                for group_id in layout.group_ids() {
                    if let Some(group) = layout.group(group_id) {
                        for view in group.views() {
                            if matches!(view, ViewKey::Terminal { .. }) {
                                terminal_views.push(view.clone());
                            }
                        }
                    }
                }
                let agents = terminal_views
                    .iter()
                    .filter_map(|view_key| {
                        let ViewKey::Terminal { terminal_id, .. } = view_key else {
                            return None;
                        };
                        let Some(record) = self.snapshot.terminal(*terminal_id) else {
                            skips.missing_record += 1;
                            return None;
                        };
                        if record.run_intent() == RunIntent::Exited {
                            skips.exited += 1;
                            return None;
                        }
                        let Ok(panel_id) = self.panel_for_view(project_id, view_key, cx) else {
                            skips.missing_panel += 1;
                            return None;
                        };
                        let (visible, program) = {
                            let Some(host) = self
                                .agents
                                .host(crate::gpui_terminal::PaneId(panel_id.sequence()))
                            else {
                                skips.missing_host += 1;
                                return None;
                            };
                            // Seed 只是恢复提示，不单独成行；Process/命令边界/hook/屏幕任一可见。
                            (
                                host.has_visible_identity(),
                                host.program().map(str::to_owned),
                            )
                        };
                        if !visible {
                            skips.invisible_identity += 1;
                            return None;
                        }
                        let kind = program
                            .as_deref()
                            .and_then(crate::ai_agents::resolve_agent_kind);
                        let title = if self.terminal_has_display_title(project_id, *terminal_id, cx)
                        {
                            self.tab_display_title(view_key, &terminal_views, cx)
                        } else {
                            kind.map(|kind| kind.display_name().to_owned())
                                .unwrap_or_else(|| {
                                    self.tab_display_title(view_key, &terminal_views, cx)
                                })
                        };
                        Some(NavAgentRow {
                            terminal_id: *terminal_id,
                            title,
                            status: self.terminal_agent_status(*terminal_id, cx),
                            kind,
                        })
                    })
                    .collect();
                NavProjectSync {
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
        self.nav_gate_skips = skips;
        view.update(cx, |view, cx| {
            view.ensure_nav();
            view.nav_set_projects(projects, cx);
        });
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_gate_skips_for_test(&self) -> super::nav::NavGateSkips {
        self.nav_gate_skips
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

    /// 导航移除入口：与项目关闭共用同一守卫、删除意图与持久阶段。
    pub(super) fn handle_nav_remove(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        self.remove_project(id, window, cx)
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
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let root = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            let mut menu = menu;
            for (message, action, disabled) in [
                (
                    Message::NavProjectMenuRename,
                    NavProjectMenuAction::Rename,
                    false,
                ),
                (
                    Message::NavProjectMenuMoveUp,
                    NavProjectMenuAction::MoveUp,
                    index == 0,
                ),
                (
                    Message::NavProjectMenuMoveDown,
                    NavProjectMenuAction::MoveDown,
                    index + 1 >= project_count,
                ),
                (
                    Message::NavProjectMenuShow,
                    NavProjectMenuAction::Show,
                    false,
                ),
                (
                    Message::NavProjectMenuRelocate,
                    NavProjectMenuAction::Relocate,
                    false,
                ),
                (
                    Message::NavProjectMenuRemove,
                    NavProjectMenuAction::Remove,
                    false,
                ),
            ] {
                let root = root.clone();
                menu = menu.item(
                    PopupMenuItem::new(language.text(message))
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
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
                        }),
                );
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
            let _ = root.update(cx, |this, cx| {
                if let Err(error) = this.close_nav_project_menu(window, cx) {
                    log::warn!("导航项目菜单关闭失败: {error:?}");
                }
            });
        });
        self.nav_project_menu = Some(super::NavProjectMenu {
            position,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_nav_project_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.nav_project_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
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
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let root = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            menu.item(
                PopupMenuItem::new(language.text(Message::NavHistoryMenuDelete)).on_click(
                    move |_, window, cx| {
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
                            if let Err(error) = this.handle_nav_delete_history(index, window, cx) {
                                log::debug!("导航历史删除未开始: {error}");
                            }
                        });
                    },
                ),
            )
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
            let _ = root.update(cx, |this, cx| {
                if let Err(error) = this.close_nav_history_menu(window, cx) {
                    log::warn!("导航历史菜单关闭失败: {error:?}");
                }
            });
        });
        self.nav_history_menu = Some(super::NavHistoryMenu {
            position,
            menu,
            registration,
            _dismiss: dismiss,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_nav_history_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::focus_manager::FocusError> {
        let Some(state) = self.nav_history_menu.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(state.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    /// 测试注入 home：导航扫描改读该目录，不触碰进程环境或真实用户目录。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_session_home_for_test(&mut self, home: std::path::PathBuf) {
        self.session_home_for_test = Some(home);
    }

    /// 历史视图是否真实可见：实例存在、侧栏可见且入口槽位打开。
    pub(super) fn nav_history_visible(&self) -> bool {
        self.side_views
            .instance(slterm_workspace::SideViewId::AgentHistory)
            .is_some()
            && self.side_views.state().is_visible()
            && self
                .side_views
                .state()
                .button_is_visible(slterm_workspace::SideViewId::AgentHistory)
            && self
                .side_views
                .state()
                .open_slot(slterm_workspace::SideViewId::AgentHistory)
                .is_some()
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
        let registration = self.tasks.register_with(
            TaskId::NavHistoryScan,
            CancellationToken::new(),
            move || {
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
            },
        );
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
            .filter(|row| !self.quarantine.hidden_sources.contains(&row.source_path))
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
        self.sync_nav_quarantine(cx);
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
        super::events::notify_agent_history_restore_failed(
            Self::agent_history_restore_failure(error),
            cx,
        );
    }

    /// 导航历史恢复：已归属会话直接复用项目；未归属会话需要显式确认。
    pub(super) fn handle_nav_restore_history(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(row) = self.agent_history.get(index).cloned() else {
            super::events::notify_agent_history_restore_failed(
                super::events::AgentHistoryRestoreFailure::Stale,
                cx,
            );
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
                super::events::notify_agent_history_restore_failed(
                    super::events::AgentHistoryRestoreFailure::PathUnavailable,
                    cx,
                );
                return Err(super::commands::AppRootError::MissingPanel);
            };
            match navigation::resolve_restore_project(None, &cwd) {
                navigation::RestoreProject::RequiresConfirmation(root) => {
                    let project_root = row.group_root.clone().unwrap_or(root);
                    self.open_nav_restore_confirm(
                        index,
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
            super::events::notify_agent_history_restore_failed(
                super::events::AgentHistoryRestoreFailure::PathUnavailable,
                cx,
            );
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let Some(project_root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().clone())
        else {
            super::events::notify_agent_history_restore_failed(
                super::events::AgentHistoryRestoreFailure::Stale,
                cx,
            );
            self.refresh_nav_history(cx);
            return Err(super::commands::AppRootError::MissingPanel);
        };
        if let Err(error) = self.activate_project(project_id, window, cx) {
            Self::notify_agent_history_restore_failure(&error, cx);
            return Err(error);
        }
        let task = TaskId::NavHistoryRestore;
        if self.tasks.is_registered(task) {
            return Ok(());
        }
        let resolver = self.project_paths.clone();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let resume = row.resume.clone();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let saved_check = saved.clone();
                let root_check = project_root.clone();
                let checked = executor.spawn(async move {
                    let saved_ok = resolver.resolve(&saved_check).is_ok();
                    let root_ok = resolver.resolve(&root_check).is_ok();
                    (saved_ok, root_ok)
                });
                cx.spawn(async move |this, cx| {
                    let (saved_ok, root_ok) = checked.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_nav_history_restore(
                                project_id,
                                saved,
                                project_root,
                                saved_ok,
                                root_ok,
                                resume,
                                window,
                                cx,
                            );
                        });
                    });
                })
            });
        if registration.is_err() {
            log::debug!("导航历史恢复任务未登记");
        }
        Ok(())
    }

    fn open_nav_restore_confirm(
        &mut self,
        row: usize,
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
        self.nav_restore_confirm = Some(NavRestoreConfirm {
            row,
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
        let Some(confirm) = self.nav_restore_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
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
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        let project_root = confirm.project_root;
        let target = confirm.session_cwd;
        let resume = confirm.resume;
        self.open_project_with_completion(
            project_root,
            window,
            cx,
            move |result, root, window, cx| {
                let project_id = match result {
                    Ok(project_id) => project_id,
                    Err(error) => {
                        log::warn!("未归属会话创建项目失败");
                        Self::notify_agent_history_restore_failure(&error, cx);
                        return;
                    }
                };
                let Some(window) = window else {
                    super::events::notify_agent_history_restore_failed(
                        super::events::AgentHistoryRestoreFailure::TerminalFailed,
                        cx,
                    );
                    return;
                };
                let panel = match root.new_terminal_from_request(
                    root.shell.clone(),
                    Some(
                        root.snapshot
                            .registry()
                            .project(project_id)
                            .expect("项目必须存在")
                            .root()
                            .clone(),
                    ),
                    Some(target.clone()),
                    window,
                    cx,
                ) {
                    Ok(panel) => panel,
                    Err(error) => {
                        log::warn!("未归属会话恢复建终端失败: {error}");
                        super::events::notify_agent_history_restore_failed(
                            super::events::AgentHistoryRestoreFailure::TerminalFailed,
                            cx,
                        );
                        return;
                    }
                };
                let Some(command) = resume else {
                    super::events::notify_agent_history_restore_succeeded(cx);
                    return;
                };
                let Some(terminal_id) = root.terminal_identity(panel, cx) else {
                    super::events::notify_agent_history_restore_failed(
                        super::events::AgentHistoryRestoreFailure::TerminalFailed,
                        cx,
                    );
                    return;
                };
                let Some((_, view)) = root.terminal_panel(project_id, terminal_id, cx) else {
                    super::events::notify_agent_history_restore_failed(
                        super::events::AgentHistoryRestoreFailure::TerminalFailed,
                        cx,
                    );
                    return;
                };
                let queued = view.update(cx, |view, cx| {
                    view.schedule_agent_command(command, None, cx)
                });
                match queued {
                    crate::gpui_terminal::AgentCommandQueueOutcome::Queued => {
                        super::events::notify_agent_history_restore_succeeded(cx);
                    }
                    crate::gpui_terminal::AgentCommandQueueOutcome::Unavailable => {
                        super::events::notify_agent_history_restore_failed(
                            super::events::AgentHistoryRestoreFailure::TerminalFailed,
                            cx,
                        );
                    }
                }
            },
        );
        Ok(())
    }

    /// 未归属确认面：遮罩拦截背景命中，Escape 等同取消。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_restore_confirm_roots_for_test(
        &self,
    ) -> Option<(CanonicalPath, CanonicalPath)> {
        self.nav_restore_confirm
            .as_ref()
            .map(|confirm| (confirm.project_root.clone(), confirm.session_cwd.clone()))
    }

    pub(super) fn render_nav_restore_confirm(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let confirm = self.nav_restore_confirm.as_ref()?;
        let _ = confirm.row;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let detail = language.format(
            Message::NavRestoreConfirmDetail,
            &[(
                "root",
                &confirm.project_root.as_path().display().to_string(),
            )],
        );
        let dialog = div()
            .debug_selector(|| "nav-restore-confirm".to_owned())
            .track_focus(&confirm.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.cancel_nav_restore_confirm(window, cx)
                {
                    log::warn!("导航恢复确认取消失败: {error:?}");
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
                    .child(language.text(Message::NavRestoreConfirmTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("nav-restore-cancel")
                            .debug_selector(|| "nav-restore-cancel".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::EditorCancel))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.cancel_nav_restore_confirm(window, cx)
                                    {
                                        log::warn!("导航恢复确认取消失败: {error:?}");
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("nav-restore-accept")
                            .debug_selector(|| "nav-restore-accept".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::NavRestoreConfirmAccept))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.accept_nav_restore_confirm(window, cx)
                                    {
                                        log::warn!("导航恢复确认失败: {error:?}");
                                    }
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
                        .child(dialog),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_nav_history_restore(
        &mut self,
        project_id: ProjectId,
        saved: CanonicalPath,
        project_root: CanonicalPath,
        saved_ok: bool,
        root_ok: bool,
        resume: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::NavHistoryRestore);
        if self.ensure_not_closing().is_err() {
            return;
        }
        let cwd = match navigation::resolve_restore_cwd(&saved, saved_ok, &project_root, root_ok) {
            Ok(navigation::RestoreCwd::Saved(cwd))
            | Ok(navigation::RestoreCwd::ProjectRootFallback(cwd)) => cwd,
            Err(_) => {
                log::warn!("导航历史恢复失败：cwd 与项目根均不可用");
                super::events::notify_agent_history_restore_failed(
                    super::events::AgentHistoryRestoreFailure::PathUnavailable,
                    cx,
                );
                return;
            }
        };
        let panel = match self.new_terminal_from_request(
            self.shell.clone(),
            Some(project_root),
            Some(cwd),
            window,
            cx,
        ) {
            Ok(panel) => panel,
            Err(error) => {
                log::warn!("导航历史恢复建终端失败: {error}");
                super::events::notify_agent_history_restore_failed(
                    super::events::AgentHistoryRestoreFailure::TerminalFailed,
                    cx,
                );
                return;
            }
        };
        let Some(command) = resume else {
            super::events::notify_agent_history_restore_succeeded(cx);
            return;
        };
        let Some(terminal_id) = self.terminal_identity(panel, cx) else {
            super::events::notify_agent_history_restore_failed(
                super::events::AgentHistoryRestoreFailure::TerminalFailed,
                cx,
            );
            return;
        };
        let Some((_, view)) = self.terminal_panel(project_id, terminal_id, cx) else {
            super::events::notify_agent_history_restore_failed(
                super::events::AgentHistoryRestoreFailure::TerminalFailed,
                cx,
            );
            return;
        };
        let queued = view.update(cx, |view, cx| {
            view.schedule_agent_command(command, None, cx)
        });
        match queued {
            crate::gpui_terminal::AgentCommandQueueOutcome::Queued => {
                super::events::notify_agent_history_restore_succeeded(cx);
            }
            crate::gpui_terminal::AgentCommandQueueOutcome::Unavailable => {
                super::events::notify_agent_history_restore_failed(
                    super::events::AgentHistoryRestoreFailure::TerminalFailed,
                    cx,
                );
            }
        }
    }

    pub(super) fn render_nav_history_menu(&self) -> Option<AnyElement> {
        let state = self.nav_history_menu.as_ref()?;
        let mut anchor = anchored().snap_to_window_with_margin(ui::px(8.0));
        anchor = match state.position {
            Some(position) => anchor.position(position),
            None => anchor.offset(point(ui::px(8.0), ui::px(22.0))),
        };
        Some(
            deferred(
                anchor.child(
                    div()
                        .debug_selector(|| "nav-history-menu".to_owned())
                        .child(state.menu.clone()),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    pub(super) fn render_nav_project_menu(&self) -> Option<AnyElement> {
        let state = self.nav_project_menu.as_ref()?;
        let mut anchor = anchored().snap_to_window_with_margin(ui::px(8.0));
        anchor = match state.position {
            Some(position) => anchor.position(position),
            None => anchor.offset(point(ui::px(8.0), ui::px(22.0))),
        };
        Some(
            deferred(
                anchor.child(
                    div()
                        .debug_selector(|| "nav-project-menu".to_owned())
                        .child(state.menu.clone()),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

impl AppRoot {
    fn run_nav_project_menu_action(
        &mut self,
        project_id: ProjectId,
        action: NavProjectMenuAction,
        index: usize,
        project_count: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            NavProjectMenuAction::Rename => {
                // 等模态收合与还焦结算后再接管输入框焦点，避免立即被还焦链抢走。
                let window_handle = window.window_handle();
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = weak.update(cx, |root, cx| {
                            if let Err(error) = root.begin_nav_rename(project_id, window, cx) {
                                log::warn!("项目重命名入口失败: {error}");
                                root.notify_nav_rename_rejected(cx);
                            }
                        });
                    });
                });
            }
            NavProjectMenuAction::MoveUp => {
                self.move_nav_project(project_id, index.saturating_sub(1), cx)
            }
            NavProjectMenuAction::MoveDown => self.move_nav_project(
                project_id,
                (index + 1).min(project_count.saturating_sub(1)),
                cx,
            ),
            NavProjectMenuAction::Show => {
                if let Err(error) = self.reveal_project_in_explorer(project_id, cx) {
                    log::warn!("在资源管理器中显示项目根失败: {error}");
                    self.notify_nav_show_failed(cx);
                }
            }
            NavProjectMenuAction::Relocate => self.start_project_relocation(project_id, window, cx),
            NavProjectMenuAction::Remove => {
                if let Err(error) = self.remove_project(project_id, window, cx) {
                    log::warn!("项目移除确认面打开失败: {error}");
                }
            }
        }
    }

    /// 上移/下移复用唯一排序转换；持久写失败经全局写失败提示。
    fn move_nav_project(
        &mut self,
        project_id: ProjectId,
        new_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(error) = self.move_project_from_request(project_id, new_index, cx) {
            use super::commands::AppRootError;
            let message = match error {
                AppRootError::ProjectSnapshotCommitInFlight
                | AppRootError::ProjectRelocationInFlight
                | AppRootError::ProjectCloseRunning
                | AppRootError::TerminalCloseRunning => Message::NavMoveBlocked,
                _ => Message::NavMoveFailed,
            };
            log::warn!("项目排序失败: {error}");
            self.notify_nav_notice(message, cx);
        }
    }

    pub(super) fn begin_nav_rename(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        #[allow(unreachable_code)]
        let Some(project) = self.snapshot.registry().project(project_id) else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let name = project.display_name().to_owned();
        let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::Nav)
            .cloned()
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        view.update(cx, |view, cx| {
            view.nav_begin_rename(project_id, &name, window, cx)
        });
        let Some(handle) = view
            .read(cx)
            .nav_rename_input()
            .map(|input| input.read(cx).focus_handle(cx))
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        // 注册输入框焦点节点，避免焦点治理把未注册子控件快速还原。
        let registration = self.focus_manager.register(
            &handle,
            self.focus_manager.workspace_token(),
            None,
            true,
        )?;
        let token = registration.token();
        self.nav_rename_focus = Some(registration);
        if let Err(error) = self.focus_manager.request_focus(token, window, cx) {
            self.cleanup_nav_rename_focus(cx);
            if let Some(view) = self
                .side_views
                .instance(slterm_workspace::SideViewId::Nav)
                .cloned()
            {
                view.update(cx, |view, cx| view.nav_cancel_rename(cx));
            }
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn finish_nav_rename(&mut self, cx: &mut Context<'_, Self>) {
        self.cleanup_nav_rename_focus(cx);
        if let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::Nav)
            .cloned()
        {
            view.update(cx, |view, cx| view.nav_cancel_rename(cx));
        }
    }

    pub(super) fn cleanup_nav_rename_focus(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(registration) = self.nav_rename_focus.take() {
            let _ = self.focus_manager.unregister(registration.token());
            cx.notify();
        }
    }

    pub(super) fn notify_nav_rename_rejected(&self, cx: &mut Context<'_, Self>) {
        self.notify_nav_notice(Message::NavRenameRejected, cx);
    }

    fn notify_nav_show_failed(&self, cx: &mut Context<'_, Self>) {
        self.notify_nav_notice(Message::NavShowFailed, cx);
    }

    fn notify_nav_notice(&self, message: Message, cx: &mut Context<'_, Self>) {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let text = language.text(message).to_owned();
        crate::notify::deliver_process_alert(
            &crate::notify::Notification::ProcessAlert {
                text,
                severity: crate::notify::AlertSeverity::Warning,
            },
            cx,
        );
    }

    /// 平台目录定位：阻塞调用只在后台执行体，失败只给封闭提示。
    pub(super) fn reveal_project_in_explorer(
        &mut self,
        project_id: ProjectId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().as_path().to_path_buf())
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let task = TaskId::ProjectReveal(project_id);
        if self.tasks.is_registered(task) {
            return Ok(());
        }
        let windows = self.windows.clone();
        let executor = cx.background_executor().clone();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let revealed = executor.spawn(async move { windows.reveal_in_explorer(&root) });
                cx.spawn(async move |this, cx| {
                    let revealed = revealed.await;
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task);
                        if let Err(error) = revealed {
                            log::warn!("在资源管理器中定位项目根失败: {error}");
                            root.notify_nav_show_failed(cx);
                        }
                    });
                })
            });
        if registration.is_err() {
            log::debug!("在资源管理器中显示任务未登记");
        }
        Ok(())
    }

    pub(super) fn cancel_nav_remove_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(confirm) = self.nav_remove_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn accept_nav_remove_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(confirm) = self.nav_remove_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        self.remove_project_confirmed(confirm.project_id, window, cx)
    }

    /// 项目移除二次确认：项目名与将关闭终端数来自唯一项目快照。
    pub(super) fn render_nav_remove_confirm(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let confirm = self.nav_remove_confirm.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let project = self.snapshot.registry().project(confirm.project_id)?;
        let count = self
            .snapshot
            .terminals()
            .filter(|terminal| terminal.project_id() == confirm.project_id)
            .count();
        let detail = language.format(
            Message::NavRemoveConfirmDetail,
            &[
                ("name", project.display_name()),
                ("count", &count.to_string()),
            ],
        );
        let dialog = div()
            .debug_selector(|| "nav-remove-confirm".to_owned())
            .track_focus(&confirm.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.cancel_nav_remove_confirm(window, cx)
                {
                    log::warn!("项目移除确认取消失败: {error:?}");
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
                    .child(language.text(Message::NavRemoveConfirmTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("nav-remove-cancel")
                            .debug_selector(|| "nav-remove-cancel".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::EditorCancel))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.cancel_nav_remove_confirm(window, cx) {
                                        log::warn!("项目移除确认取消失败: {error:?}");
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("nav-remove-accept")
                            .debug_selector(|| "nav-remove-accept".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::NavRemoveConfirmAccept))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.accept_nav_remove_confirm(window, cx) {
                                        log::warn!("项目移除确认失败: {error:?}");
                                    }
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
                        .child(dialog),
                )
                .into_any_element(),
        )
    }
}
