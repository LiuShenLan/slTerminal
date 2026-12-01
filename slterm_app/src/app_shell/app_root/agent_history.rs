//! Agent 历史侧栏：扫描行投影、项目分组与恢复入口。
//!
//! 扫描与归属仍由 AppRoot 单点持有；本视图只渲染快照、维护瞬态选中与
//! 持久分组展开／滚动，不读盘、不启动终端。

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputEvent, InputState};
use slterm_path::CanonicalPath;
use slterm_sidebar::{AgentHistoryState, SideViewState};
use slterm_workspace::{ProjectId, SideViewId};

use super::side_view::SideView;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

/// 扫描结论：只保存扫描事实，项目归属在同步投影时按当前注册表派生。
#[derive(Clone, Debug)]
pub(super) struct AgentHistoryRow {
    pub(super) title: String,
    pub(super) kind: crate::ai_agents::AgentKind,
    pub(super) session_id: String,
    pub(super) cwd: Option<CanonicalPath>,
    /// 扫描阶段探测的分组根：cwd 最近的仓库根，缺 cwd 时为 None。
    pub(super) group_root: Option<CanonicalPath>,
    pub(super) resume: Option<String>,
    pub(super) modified: std::time::SystemTime,
    pub(super) source_path: PathBuf,
}

/// 渲染投影：扫描事实 + 当前项目归属；不持久化，项目快照变化即重建。
#[derive(Clone, Debug)]
pub(super) struct AgentHistoryEntry {
    pub(super) row: AgentHistoryRow,
    pub(super) project: Option<ProjectId>,
    pub(super) project_name: String,
}

type HistoryGroup = (ProjectId, String, Vec<(usize, AgentHistoryEntry)>);

/// 视图运行态：扫描行快照 + 瞬态查询与选中。
pub(super) struct AgentHistoryRuntime {
    rows: Vec<AgentHistoryEntry>,
    filter: String,
    filter_input: Option<gpui::Entity<InputState>>,
    _filter_change: Option<Subscription>,
    selected: Option<PathBuf>,
    scroll_handle: ScrollHandle,
    restored_scroll: Option<f64>,
}

impl AgentHistoryRuntime {
    pub(super) fn new(scroll: f64) -> Self {
        Self {
            rows: Vec::new(),
            filter: String::new(),
            filter_input: None,
            _filter_change: None,
            selected: None,
            scroll_handle: ScrollHandle::new(),
            restored_scroll: (scroll > 0.0).then_some(scroll),
        }
    }

    fn query(&self) -> String {
        self.filter.trim().to_lowercase()
    }

    fn row_matches(&self, entry: &AgentHistoryEntry, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let cwd = entry
            .row
            .cwd
            .as_ref()
            .map(|cwd| cwd.as_path().to_string_lossy().to_lowercase())
            .unwrap_or_default();
        entry.row.title.to_lowercase().contains(query)
            || entry.row.kind.display_name().to_lowercase().contains(query)
            || entry.project_name.to_lowercase().contains(query)
            || cwd.contains(query)
    }

    fn visible_rows(&self) -> Vec<(usize, AgentHistoryEntry)> {
        let query = self.query();
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| self.row_matches(row, &query))
            .map(|(index, row)| (index, row.clone()))
            .collect()
    }

    fn scroll(&self) -> f64 {
        (-(self.scroll_handle.offset().y.as_f32() as f64)).max(0.0)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn project_names_for_test(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|entry| entry.project_name.clone())
            .collect()
    }
}

impl SideView {
    pub(super) fn ensure_agent_history(&mut self) {
        if self.agent_history.is_some() {
            return;
        }
        let scroll = match &self.state {
            SideViewState::AgentHistory(state) => state.scroll(),
            _ => 0.0,
        };
        self.agent_history = Some(AgentHistoryRuntime::new(scroll));
    }

    pub(super) fn agent_history_set_rows(
        &mut self,
        rows: Vec<AgentHistoryEntry>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        if let Some(selected) = runtime.selected.clone()
            && !rows.iter().any(|entry| entry.row.source_path == selected)
        {
            runtime.selected = None;
        }
        runtime.rows = rows;
        cx.notify();
    }

    pub(super) fn agent_history_set_filter(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        if runtime.filter == text {
            return;
        }
        runtime.filter = text.to_owned();
        cx.notify();
    }

    fn ensure_agent_history_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .agent_history
            .as_ref()
            .is_none_or(|runtime| runtime.filter_input.is_some())
        {
            return;
        }
        let placeholder = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(Message::AgentHistorySearchPlaceholder)
            .to_owned();
        let input = cx
            .new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(placeholder));
        let change = cx.subscribe_in(&input, window, |view, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                view.agent_history_set_filter(&text, cx);
            }
        });
        if let Some(runtime) = &mut self.agent_history {
            runtime.filter_input = Some(input);
            runtime._filter_change = Some(change);
        }
    }

    fn agent_history_state(&self) -> Option<&AgentHistoryState> {
        match &self.state {
            SideViewState::AgentHistory(state) => Some(state),
            _ => None,
        }
    }

    fn agent_history_toggle_project(&mut self, project_id: ProjectId, cx: &mut Context<'_, Self>) {
        let _ = self.edit_state(|state| {
            let SideViewState::AgentHistory(state) = state else {
                return;
            };
            let expanded = state
                .project(project_id)
                .map(|project| project.expanded())
                .unwrap_or(true);
            state.project_mut(project_id).set_expanded(!expanded);
        });
        cx.notify();
    }

    fn agent_history_toggle_unassigned(&mut self, cx: &mut Context<'_, Self>) {
        let _ = self.edit_state(|state| {
            let SideViewState::AgentHistory(state) = state else {
                return;
            };
            state.set_unassigned_expanded(!state.unassigned_expanded());
        });
        cx.notify();
    }

    fn agent_history_select(&mut self, source: PathBuf, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_history
            && runtime.selected.as_ref() != Some(&source)
        {
            runtime.selected = Some(source);
            cx.notify();
        }
    }

    fn agent_history_selected_index(&self) -> Option<usize> {
        let runtime = self.agent_history.as_ref()?;
        let selected = runtime.selected.as_ref()?;
        runtime
            .rows
            .iter()
            .position(|entry| &entry.row.source_path == selected)
    }

    fn agent_history_restore_selected(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.agent_history_selected_index() else {
            return;
        };
        self.agent_history_restore_index(index, window, cx);
    }

    fn agent_history_restore_index(
        &mut self,
        index: usize,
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
                    if let Err(error) = root.handle_nav_restore_history(index, window, cx) {
                        log::debug!("Agent 历史恢复未开始: {error}");
                    }
                });
            });
        });
    }

    fn agent_history_open_menu(
        &mut self,
        index: usize,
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
                    if let Err(error) = root.open_nav_history_menu(index, position, window, cx) {
                        log::debug!("Agent 历史菜单打开失败: {error:?}");
                    }
                });
            });
        });
    }

    fn agent_history_open_quarantine(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    if let Err(error) = root.open_nav_quarantine(window, cx) {
                        log::debug!("隔离区打开失败: {error}");
                    }
                });
            });
        });
    }
}

/// 历史行视图：搜索、按项目分组与未归属节点。
pub(super) fn render_agent_history(
    view: &mut SideView,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    view.ensure_agent_history();
    view.ensure_agent_history_filter_input(window, cx);
    let Some(runtime) = &mut view.agent_history else {
        return div().size_full().into_any_element();
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let filter_input = runtime.filter_input.clone();
    let query = runtime.query();
    let scroll_handle = runtime.scroll_handle.clone();
    if let Some(scroll) = runtime.restored_scroll.take() {
        scroll_handle.set_offset(gpui::point(px(0.0), px(-(scroll as f32))));
    }
    let selected = runtime.selected.clone();
    let rows = runtime.visible_rows();
    let state = view.agent_history_state().cloned().unwrap_or_default();

    let mut panel = div()
        .id("agent-history-panel")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .debug_selector(|| "agent-history-panel".to_owned());
    if let Some(input) = filter_input {
        panel = panel.child(
            div()
                .h(px(super::sidebar_ui::SIDEBAR_HEADER_HEIGHT))
                .px(px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                .flex()
                .items_center()
                .debug_selector(|| "agent-history-filter".to_owned())
                .child(Input::new(&input)),
        );
    }

    let mut list = div()
        .id("agent-history-list")
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .text_sm();

    let quarantine_count = view.agent_history_quarantine_count;
    if quarantine_count > 0 {
        list = list.child(
            div()
                .id("agent-history-quarantine-open")
                .h(px(22.0))
                .px_2()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-history-quarantine-open".to_owned())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.agent_history_open_quarantine(window, cx);
                    }),
                )
                .child(format!(
                    "{} ({quarantine_count})",
                    language.text(Message::NavQuarantineOpen)
                )),
        );
    }

    // 项目分组按首行出现顺序；未归属固定末尾。
    let mut groups: Vec<HistoryGroup> = Vec::new();
    let mut unassigned: Vec<(usize, AgentHistoryEntry)> = Vec::new();
    for (index, entry) in rows {
        match entry.project {
            Some(project_id) => {
                if let Some(group) = groups.iter_mut().find(|group| group.0 == project_id) {
                    group.2.push((index, entry));
                } else {
                    groups.push((project_id, entry.project_name.clone(), vec![(index, entry)]));
                }
            }
            None => unassigned.push((index, entry)),
        }
    }
    let has_visible_rows = !groups.is_empty() || !unassigned.is_empty();
    for (project_id, project_name, group_rows) in groups {
        let manually_expanded = state
            .project(project_id)
            .map(|project| project.expanded())
            .unwrap_or(true);
        let expanded = manually_expanded || !query.is_empty();
        list = list
            .child(render_group_header(
                format!("agent-history-group-{project_id}"),
                GroupTarget::Project(project_id),
                project_name,
                group_rows.len(),
                expanded,
                cx,
            ))
            .when(expanded, |element| {
                element.children(
                    group_rows.into_iter().map(|(index, row)| {
                        render_history_row(index, row, selected.as_deref(), cx)
                    }),
                )
            });
    }

    let unassigned_expanded =
        (state.unassigned_expanded() || !query.is_empty()) && !unassigned.is_empty();
    if !unassigned.is_empty() {
        list = list.child(render_group_header(
            "agent-history-unassigned".to_owned(),
            GroupTarget::Unassigned,
            language.text(Message::AgentHistoryUnassigned).to_owned(),
            unassigned.len(),
            unassigned_expanded,
            cx,
        ));
        if unassigned_expanded {
            for (index, row) in unassigned {
                list = list.child(render_history_row(index, row, selected.as_deref(), cx));
            }
        }
    }

    if !has_visible_rows {
        list = list.child(
            div()
                .debug_selector(|| "agent-history-empty".to_owned())
                .child(super::sidebar_ui::empty_state(
                    SideViewId::AgentHistory,
                    Message::AgentHistoryEmpty,
                    None,
                    cx,
                )),
        );
    }
    panel.child(list).into_any_element()
}

#[derive(Clone, Copy)]
enum GroupTarget {
    Project(ProjectId),
    Unassigned,
}

fn render_group_header(
    selector: String,
    target: GroupTarget,
    label: String,
    count: usize,
    expanded: bool,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let id_selector = selector.clone();
    let label_selector = format!("{selector}-label");
    div()
        .id(selector)
        .h(px(22.0))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .cursor_pointer()
        .text_color(cx.theme().foreground)
        .debug_selector(move || id_selector.clone())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _, cx| match target {
                GroupTarget::Project(project_id) => {
                    view.agent_history_toggle_project(project_id, cx)
                }
                GroupTarget::Unassigned => view.agent_history_toggle_unassigned(cx),
            }),
        )
        .child(super::sidebar_ui::truncated_label(
            label_selector,
            format!("{} {label} ({count})", if expanded { "▾" } else { "▸" }),
            Some(label),
        ))
        .into_any_element()
}

fn render_history_row(
    index: usize,
    entry: AgentHistoryEntry,
    selected: Option<&std::path::Path>,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let is_selected = selected == Some(entry.row.source_path.as_path());
    let relative = crate::ai_sessions::relative_label(entry.row.modified);
    let row_selector = format!("agent-history-row-{index}");
    let logo_selector = format!("agent-history-logo-{index}");
    let detail_selector = format!("agent-history-detail-{index}");
    let time_selector = format!("agent-history-time-{index}");
    let title = entry.row.title.clone();
    let cli = entry.row.kind.display_name().to_owned();
    let project_label = if entry.project.is_some() {
        entry.project_name.clone()
    } else {
        language.text(Message::AgentHistoryUnassigned).to_owned()
    };
    let detail = format!("{project_label} · {cli}");
    let tooltip = format!(
        "{title}
{detail}"
    );
    let left_source = entry.row.source_path.clone();
    let right_source = entry.row.source_path.clone();
    div()
        .id(("agent-history-row", index))
        .h(px(40.0))
        .px_2()
        .py_1()
        .flex()
        .flex_col()
        .justify_center()
        .gap_0p5()
        .when(is_selected, |element| {
            element
                .bg(cx.theme().sidebar_selected_bg())
                .text_color(cx.theme().foreground)
        })
        .when(!is_selected, |element| {
            element.text_color(cx.theme().muted_foreground)
        })
        .debug_selector(move || row_selector.clone())
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                view.agent_history_select(left_source.clone(), cx);
                if event.click_count >= 2 {
                    view.agent_history_restore_index(index, window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                view.agent_history_select(right_source.clone(), cx);
                view.agent_history_open_menu(index, Some(event.position), window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .debug_selector(move || logo_selector.clone())
                        .size(px(16.0))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_grow(1.0)
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(title),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .debug_selector(move || detail_selector.clone())
                        .flex_grow(1.0)
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                )
                .child(
                    div()
                        .debug_selector(move || time_selector.clone())
                        .w(px(72.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_right()
                        .text_color(cx.theme().muted_foreground)
                        .child(relative),
                ),
        )
        .into_any_element()
}

impl SideView {
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_project_names_for_test(&self) -> Vec<String> {
        self.agent_history
            .as_ref()
            .map(|runtime| runtime.project_names_for_test())
            .unwrap_or_default()
    }

    /// 关闭检查点前把滚动位置写回持久状态。
    pub(super) fn checkpoint_agent_history_scroll(&mut self) {
        let Some(runtime) = &self.agent_history else {
            return;
        };
        let scroll = runtime.scroll();
        if let SideViewState::AgentHistory(state) = &mut self.state {
            state.set_scroll(scroll);
        }
    }
}

/// 历史视图的键盘入口：Enter 恢复选中行。
pub(super) fn agent_history_key_down(
    view: &mut SideView,
    event: &gpui::KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) {
    if event.keystroke.key == "enter" {
        view.agent_history_restore_selected(window, cx);
    }
}

impl super::AppRoot {
    /// 终端当前 Agent 状态：状态徽标与恢复测试共用同一仲裁事实。
    #[allow(dead_code)] // 状态徽标归 Agent 展示接线；当前恢复测试直接核验仲裁事实。
    pub(crate) fn terminal_agent_status(
        &self,
        terminal_id: slterm_workspace::TerminalId,
        cx: &gpui::App,
    ) -> crate::ai_agents::AgentStatus {
        let Some(record) = self.snapshot.terminal(terminal_id) else {
            return crate::ai_agents::AgentStatus::Unknown;
        };
        self.terminal_panel(record.project_id(), terminal_id, cx)
            .and_then(|(panel_id, _)| {
                self.agents
                    .host(crate::gpui_terminal::PaneId(panel_id.sequence()))
                    .map(|host| host.status())
            })
            .unwrap_or(crate::ai_agents::AgentStatus::Unknown)
    }
}
