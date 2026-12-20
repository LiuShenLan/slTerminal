//! Agent 历史侧栏：扫描行投影、项目分组与恢复入口。
//!
//! 扫描与归属仍由 AppRoot 单点持有；本视图只渲染快照、维护瞬态选中与
//! 持久分组展开／滚动，不读盘、不启动终端。

use crate::app_shell::ui_scale as ui;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputEvent, InputState};
use slterm_path::CanonicalPath;
use slterm_sidebar::{AgentHistoryState, SideViewState};
use slterm_workspace::{ProjectId, SideViewId};

use super::file_tree_row::{TreeRowPalette, tree_chevron, tree_label};
use super::side_view::SideView;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::{Message, UiLanguage};

gpui::actions!(slterm_agent_history, [AgentHistoryRefresh]);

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

/// 渲染投影的分组归属：项目优先，其次路径分组，最后路径未知。
#[derive(Clone, Debug)]
pub(super) enum HistoryEntryGroup {
    Project {
        id: ProjectId,
        name: String,
        root: CanonicalPath,
    },
    Path {
        /// 归一化词法根路径，用作持久展开身份。
        key: String,
        /// 分组根目录名；根无目录名时回退完整路径。
        label: String,
        root: CanonicalPath,
    },
    Unknown,
}

impl HistoryEntryGroup {
    pub(super) fn label<'a>(&'a self, unknown: &'a str) -> &'a str {
        match self {
            Self::Project { name, .. } => name,
            Self::Path { label, .. } => label,
            Self::Unknown => unknown,
        }
    }

    fn root(&self) -> Option<&CanonicalPath> {
        match self {
            Self::Project { root, .. } | Self::Path { root, .. } => Some(root),
            Self::Unknown => None,
        }
    }
}

/// 路径分组键：归一化词法根路径；未归属且无分组根的会话使用空键。
pub(super) fn path_group_key(root: &CanonicalPath) -> String {
    slterm_path::lexical_key(root.as_path())
}

/// 路径分组显示名：根目录名，无末段（如盘符根）时显示完整路径。
pub(super) fn path_group_label(root: &CanonicalPath) -> String {
    root.as_path()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| root.as_path().to_string_lossy().into_owned())
}

/// 渲染投影：扫描事实 + 当前归属；不持久化，项目快照变化即重建。
#[derive(Clone, Debug)]
pub(super) struct AgentHistoryEntry {
    pub(super) row: AgentHistoryRow,
    pub(super) group: HistoryEntryGroup,
}

impl AgentHistoryEntry {
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn project(&self) -> Option<ProjectId> {
        match &self.group {
            HistoryEntryGroup::Project { id, .. } => Some(*id),
            _ => None,
        }
    }

    pub(super) fn group_label(&self) -> &str {
        self.group.label("")
    }
}

/// 扫描状态：加载中不得伪装成「没有历史会话」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryScanState {
    Loading,
    Ready,
    Failed,
}

/// 视图运行态：扫描行快照 + 瞬态查询与选中。
pub(super) struct AgentHistoryRuntime {
    rows: Vec<AgentHistoryEntry>,
    filter: String,
    filter_input: Option<gpui::Entity<InputState>>,
    _filter_change: Option<Subscription>,
    selected: Option<PathBuf>,
    scroll_handle: ScrollHandle,
    /// 当前渲染顺序中的 (来源路径, 列表子元素下标)；键盘只在该序列移动。
    rendered: Vec<(PathBuf, usize)>,
    restored_scroll: Option<f64>,
    /// 当前项目导航顺序；项目分组只按该顺序渲染。
    project_order: Vec<ProjectId>,
    scan_state: HistoryScanState,
    truncated: bool,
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
            rendered: Vec::new(),
            restored_scroll: (scroll > 0.0).then_some(scroll),
            project_order: Vec::new(),
            scan_state: HistoryScanState::Loading,
            truncated: false,
        }
    }

    fn query(&self) -> String {
        // 路径搜索归一斜杠方向；键本身已折叠 Windows ASCII 大小写。
        self.filter.trim().to_lowercase().replace('\\', "/")
    }

    fn row_matches(&self, entry: &AgentHistoryEntry, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let cwd = entry
            .row
            .cwd
            .as_ref()
            .map(|cwd| slterm_path::lexical_key(cwd.as_path()))
            .unwrap_or_default();
        entry.row.title.to_lowercase().contains(query)
            || entry.row.kind.display_name().to_lowercase().contains(query)
            || entry.group_label().to_lowercase().contains(query)
            || entry.row.session_id.to_lowercase().contains(query)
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
        let pixels = (-self.scroll_handle.offset().y.as_f32()).max(0.0);
        crate::app_shell::ui_scale::scroll_to_logical(gpui::px(pixels))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn group_labels_for_test(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|entry| entry.group_label().to_owned())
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
        project_order: Vec<ProjectId>,
        cx: &mut Context<'_, Self>,
    ) {
        {
            let Some(runtime) = &mut self.agent_history else {
                return;
            };
            runtime.rows = rows;
            runtime.project_order = project_order;
        }
        self.agent_history_prune_selection();
        cx.notify();
    }

    /// 选中项必须位于当前渲染可见行（查询命中且分组展开），否则清除。
    fn agent_history_prune_selection(&mut self) {
        let state = self.agent_history_state().cloned().unwrap_or_default();
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        let visible = HistoryGroups::build(runtime, &state).rendered_sources();
        if runtime
            .selected
            .as_ref()
            .is_some_and(|selected| !visible.contains(selected))
        {
            runtime.selected = None;
        }
    }

    pub(in crate::app_shell::app_root) fn agent_history_visible_position(
        &self,
        source: &std::path::Path,
    ) -> Option<usize> {
        let runtime = self.agent_history.as_ref()?;
        let state = self.agent_history_state().cloned().unwrap_or_default();
        HistoryGroups::build(runtime, &state)
            .rendered_sources()
            .iter()
            .position(|candidate| candidate.as_path() == source)
    }

    pub(super) fn agent_history_begin_scan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        runtime.scan_state = HistoryScanState::Loading;
        cx.notify();
    }

    pub(super) fn agent_history_fail_scan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        runtime.scan_state = HistoryScanState::Failed;
        cx.notify();
    }

    pub(super) fn agent_history_mark_ready(&mut self, truncated: bool, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        runtime.scan_state = HistoryScanState::Ready;
        runtime.truncated = truncated;
        cx.notify();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_set_scan_result(
        &mut self,
        rows: Vec<AgentHistoryEntry>,
        project_order: Vec<ProjectId>,
        truncated: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_history_set_rows(rows, project_order, cx);
        self.agent_history_mark_ready(truncated, cx);
    }

    /// 手动刷新：取消并替换在途扫描，只保留最新代次。
    pub(super) fn agent_history_refresh(
        &mut self,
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
                    root.request_nav_history_refresh(cx);
                    let _ = window;
                });
            });
        });
    }

    pub(super) fn agent_history_set_filter(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        if runtime.filter == text {
            return;
        }
        runtime.filter = text.to_owned();
        self.agent_history_prune_selection();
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
        self.agent_history_prune_selection();
        cx.notify();
    }

    fn agent_history_toggle_path(&mut self, key: String, cx: &mut Context<'_, Self>) {
        let _ = self.edit_state(|state| {
            let SideViewState::AgentHistory(state) = state else {
                return;
            };
            let expanded = state
                .path(&key)
                .map(|group| group.expanded())
                .unwrap_or(true);
            if let Ok(group) = state.path_mut(&key) {
                group.set_expanded(!expanded);
            }
        });
        self.agent_history_prune_selection();
        cx.notify();
    }

    fn agent_history_toggle_path_unknown(&mut self, cx: &mut Context<'_, Self>) {
        let _ = self.edit_state(|state| {
            let SideViewState::AgentHistory(state) = state else {
                return;
            };
            state.set_path_unknown_expanded(!state.path_unknown_expanded());
        });
        self.agent_history_prune_selection();
        cx.notify();
    }

    /// 删除后按当前查询的可见行收敛选中；越界取末行，空集清空。
    pub(in crate::app_shell::app_root) fn agent_history_select_after_delete(
        &mut self,
        removed_visible_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let state = self.agent_history_state().cloned().unwrap_or_default();
        let Some(runtime) = &mut self.agent_history else {
            return;
        };
        let visible = HistoryGroups::build(runtime, &state).rendered_sources();
        runtime.selected = if visible.is_empty() {
            None
        } else {
            visible
                .get(removed_visible_index.min(visible.len() - 1))
                .cloned()
        };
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

    /// Enter/F2/Delete/菜单只认可当前渲染可见选中行；过滤或分组折叠隐藏的选中不得复活。
    fn agent_history_selected_index(&self) -> Option<usize> {
        let state = self.agent_history_state().cloned().unwrap_or_default();
        let runtime = self.agent_history.as_ref()?;
        let selected = runtime.selected.as_ref()?;
        let visible = HistoryGroups::build(runtime, &state).rendered_sources();
        if !visible.contains(selected) {
            return None;
        }
        runtime
            .rows
            .iter()
            .position(|entry| &entry.row.source_path == selected)
    }

    /// 键盘选择：只在当前渲染顺序的可见行间移动，并请求滚动 reveal。
    fn agent_history_move_selection(
        &mut self,
        down: bool,
        page: bool,
        end: Option<bool>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = self.agent_history.as_mut() else {
            return;
        };
        if runtime.rendered.is_empty() {
            return;
        }
        let last = runtime.rendered.len() - 1;
        let current = runtime.selected.as_ref().and_then(|selected| {
            runtime
                .rendered
                .iter()
                .position(|(path, _)| path == selected)
        });
        let page_rows = (runtime.scroll_handle.bounds().size.height.as_f32()
            / crate::app_shell::ui_scale::px(40.0).as_f32())
        .floor()
        .max(1.0) as usize;
        let target = match (end, page, down) {
            (Some(true), _, _) => last,
            (Some(false), _, _) => 0,
            (None, true, true) => current.map_or(0, |index| (index + page_rows).min(last)),
            (None, true, false) => current.map_or(0, |index| index.saturating_sub(page_rows)),
            (None, false, true) => current.map_or(0, |index| (index + 1).min(last)),
            (None, false, false) => current.map_or(0, |index| index.saturating_sub(1)),
        };
        if current == Some(target) {
            return;
        }
        let (path, child_index) = runtime.rendered[target].clone();
        runtime.selected = Some(path);
        runtime.scroll_handle.scroll_to_item(child_index);
        cx.notify();
    }

    /// 过滤清除：输入框与查询同步复位；不改变选中与分组展开。
    fn agent_history_clear_filter(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let input = self
            .agent_history
            .as_ref()
            .and_then(|runtime| runtime.filter_input.clone());
        if let Some(input) = input {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        self.agent_history_set_filter("", cx);
    }

    /// Delete 键：与右键删除共用同一确认与回收站删除链。
    fn agent_history_delete_selected(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.agent_history_selected_index() else {
            return;
        };
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    if let Err(error) = root.request_nav_history_delete(index, window, cx) {
                        log::debug!("Agent 历史删除确认未打开: {error:?}");
                    }
                });
            });
        });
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
}

/// 行标题：扫描有标题用原文，否则按当前语言生成 typed 兜底标题。
pub(super) fn row_title(row: &AgentHistoryRow, language: UiLanguage) -> String {
    if !row.title.is_empty() {
        return row.title.clone();
    }
    let short = row.session_id.chars().take(8).collect::<String>();
    language.format(
        Message::AgentHistoryFallbackTitle,
        &[("cli", row.kind.display_name()), ("id", &short)],
    )
}

/// 第二行：cwd 相对分组根的路径；根与分组名相同时回退「根目录」。
pub(super) fn row_detail(entry: &AgentHistoryEntry, language: UiLanguage) -> String {
    let Some(cwd) = entry.row.cwd.as_ref() else {
        return language.text(Message::AgentHistoryPathUnknown).to_owned();
    };
    let Some(root) = entry.group.root() else {
        return language.text(Message::AgentHistoryPathUnknown).to_owned();
    };
    if !slterm_path::lexical_covers(root.as_path(), cwd.as_path()) {
        return language.text(Message::AgentHistoryPathUnknown).to_owned();
    }
    let root_len = root.as_path().components().count();
    let relative = cwd
        .as_path()
        .components()
        .skip(root_len)
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if !relative.is_empty() {
        return relative.join(std::path::MAIN_SEPARATOR_STR);
    }
    let root_name = root
        .as_path()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty());
    match root_name {
        Some(name)
            if name
                != entry
                    .group
                    .label(language.text(Message::AgentHistoryPathUnknown)) =>
        {
            name
        }
        _ => language.text(Message::AgentHistoryRootDirectory).to_owned(),
    }
}

/// tooltip：完整标题、CLI、完整 cwd、会话 ID 与恢复可用性。
pub(super) fn row_tooltip(entry: &AgentHistoryEntry, language: UiLanguage) -> String {
    let unknown = language.text(Message::AgentHistoryPathUnknown);
    let cwd = entry
        .row
        .cwd
        .as_ref()
        .map(|cwd| cwd.as_path().to_string_lossy().into_owned())
        .unwrap_or_else(|| unknown.to_owned());
    let resume = if entry.row.resume.is_some() {
        language.text(Message::AgentHistoryResumeAvailable)
    } else {
        language.text(Message::AgentHistoryResumeUnavailable)
    };
    [
        row_title(&entry.row, language),
        language.format(
            Message::AgentHistoryTooltipCli,
            &[("name", entry.row.kind.display_name())],
        ),
        language.format(Message::AgentHistoryTooltipCwd, &[("path", &cwd)]),
        language.format(
            Message::AgentHistoryTooltipSession,
            &[("id", entry.row.session_id.as_str())],
        ),
        resume.to_owned(),
    ]
    .join("\n")
}

/// 行 logo：统一复用 CLI 品牌资产表；无品牌资产回退通用图标。
pub(super) fn row_logo_path(row: &AgentHistoryRow) -> Option<&'static str> {
    crate::app_shell::assets::agent_logo_path(row.kind)
}

#[cfg(all(test, feature = "gpui-test-support"))]
thread_local! {
    /// 最近一帧提交的历史行 logo 资产路径（None = 通用图标回退）。
    static RENDERED_HISTORY_LOGOS: std::cell::RefCell<Vec<Option<&'static str>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 渲染期的项目分组：名称与行索引（行索引指向运行时行快照）。
struct RenderedGroup {
    label: String,
    rows: Vec<(usize, AgentHistoryEntry)>,
    expanded: bool,
}

/// 渲染期的路径分组：归一化键、显示名与组内最近会话时间。
struct RenderedPathGroup {
    key: String,
    label: String,
    newest: std::time::SystemTime,
    rows: Vec<(usize, AgentHistoryEntry)>,
    expanded: bool,
}

/// 历史投影分组：渲染与选中可见性共用同一顺序与展开语义。
struct HistoryGroups {
    projects: Vec<(ProjectId, RenderedGroup)>,
    paths: Vec<RenderedPathGroup>,
    unknown: Vec<(usize, AgentHistoryEntry)>,
    unknown_expanded: bool,
}

impl HistoryGroups {
    fn build(runtime: &AgentHistoryRuntime, state: &AgentHistoryState) -> Self {
        let query = runtime.query();
        let rows = runtime.visible_rows();
        let mut project_groups: std::collections::BTreeMap<ProjectId, RenderedGroup> =
            std::collections::BTreeMap::new();
        let mut path_groups: std::collections::BTreeMap<String, RenderedPathGroup> =
            std::collections::BTreeMap::new();
        let mut unknown: Vec<(usize, AgentHistoryEntry)> = Vec::new();
        for (index, entry) in rows {
            match &entry.group {
                HistoryEntryGroup::Project { id, name, .. } => {
                    let expanded = state
                        .project(*id)
                        .map(|project| project.expanded())
                        .unwrap_or(true)
                        || !query.is_empty();
                    let group = project_groups.entry(*id).or_insert_with(|| RenderedGroup {
                        label: name.clone(),
                        rows: Vec::new(),
                        expanded,
                    });
                    group.rows.push((index, entry));
                }
                HistoryEntryGroup::Path { key, label, .. } => {
                    let entry_modified = entry.row.modified;
                    let expanded = state
                        .path(key)
                        .map(|group| group.expanded())
                        .unwrap_or(true)
                        || !query.is_empty();
                    let group =
                        path_groups
                            .entry(key.clone())
                            .or_insert_with(|| RenderedPathGroup {
                                key: key.clone(),
                                label: label.clone(),
                                newest: std::time::SystemTime::UNIX_EPOCH,
                                rows: Vec::new(),
                                expanded,
                            });
                    group.rows.push((index, entry));
                    group.newest = group.newest.max(entry_modified);
                }
                HistoryEntryGroup::Unknown => unknown.push((index, entry)),
            }
        }
        let mut projects = runtime
            .project_order
            .iter()
            .filter_map(|id| project_groups.remove(id).map(|group| (*id, group)))
            .collect::<Vec<_>>();
        projects.extend(project_groups);
        let mut paths = path_groups.into_values().collect::<Vec<_>>();
        paths.sort_by(|left, right| {
            right
                .newest
                .cmp(&left.newest)
                .then_with(|| left.key.cmp(&right.key))
        });
        let unknown_expanded =
            (state.path_unknown_expanded() || !query.is_empty()) && !unknown.is_empty();
        Self {
            projects,
            paths,
            unknown,
            unknown_expanded,
        }
    }

    fn rendered_sources(&self) -> Vec<PathBuf> {
        let mut sources = Vec::new();
        for (_, group) in &self.projects {
            if group.expanded {
                sources.extend(
                    group
                        .rows
                        .iter()
                        .map(|(_, entry)| entry.row.source_path.clone()),
                );
            }
        }
        for group in &self.paths {
            if group.expanded {
                sources.extend(
                    group
                        .rows
                        .iter()
                        .map(|(_, entry)| entry.row.source_path.clone()),
                );
            }
        }
        if self.unknown_expanded {
            sources.extend(
                self.unknown
                    .iter()
                    .map(|(_, entry)| entry.row.source_path.clone()),
            );
        }
        sources
    }
}

/// 历史行视图：搜索、项目分组、路径分组与路径未知节点。
pub(super) fn render_agent_history(
    view: &mut SideView,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    view.ensure_agent_history();
    view.ensure_agent_history_filter_input(window, cx);
    #[cfg(all(test, feature = "gpui-test-support"))]
    RENDERED_HISTORY_LOGOS.with(|logos| logos.borrow_mut().clear());
    let state = view.agent_history_state().cloned().unwrap_or_default();
    let Some(runtime) = &mut view.agent_history else {
        return div().size_full().into_any_element();
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let filter_input = runtime.filter_input.clone();
    let query = runtime.query();
    let scroll_handle = runtime.scroll_handle.clone();
    if let Some(scroll) = runtime.restored_scroll.take() {
        let pixels = crate::app_shell::ui_scale::scroll_from_logical(scroll);
        scroll_handle.set_offset(gpui::point(ui::px(0.0), -pixels));
    }
    let selected = runtime.selected.clone();
    let scan_state = runtime.scan_state;
    let truncated = runtime.truncated;
    let has_rows = !runtime.rows.is_empty();
    let groups = HistoryGroups::build(runtime, &state);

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
                .h(ui::px(super::sidebar_ui::SIDEBAR_HEADER_HEIGHT))
                .px(ui::px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                .flex()
                .items_center()
                .gap_1()
                .debug_selector(|| "agent-history-filter".to_owned())
                .child(div().flex_grow(1.0).min_w_0().child(Input::new(&input)))
                .child(
                    div()
                        .id("agent-history-refresh")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .debug_selector(|| "agent-history-refresh".to_owned())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.agent_history_refresh(window, cx);
                            }),
                        )
                        .child(language.text(Message::AgentHistoryRefresh)),
                ),
        );
    }

    let mut list = div()
        .id("agent-history-list")
        .debug_selector(|| "agent-history-list".to_owned())
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .text_sm();
    let mut rendered_positions: Vec<(std::path::PathBuf, usize)> = Vec::new();
    let mut child_index = 0;

    if truncated {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-history-truncated".to_owned())
                .child(language.format(
                    Message::AgentHistoryTruncated,
                    &[("count", &crate::ai_sessions::HISTORY_SCAN_LIMIT.to_string())],
                )),
        );
        child_index += 1;
    }
    if scan_state == HistoryScanState::Failed {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .debug_selector(|| "agent-history-load-failed".to_owned())
                .child(
                    div()
                        .flex_grow(1.0)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.text(Message::AgentHistoryLoadFailed)),
                )
                .child(
                    div()
                        .id("agent-history-retry")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .debug_selector(|| "agent-history-retry".to_owned())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.agent_history_refresh(window, cx);
                            }),
                        )
                        .child(language.text(Message::AgentHistoryRetry)),
                ),
        );
        child_index += 1;
    }
    if scan_state == HistoryScanState::Loading && !has_rows {
        list = list.child(
            div()
                .px_2()
                .py_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-history-loading".to_owned())
                .child(language.text(Message::AgentHistoryLoading)),
        );
        child_index += 1;
    }

    // 项目分组按导航顺序；其余会话按归一化仓库根形成路径分组；路径未知固定末尾。
    let has_visible_rows =
        !groups.projects.is_empty() || !groups.paths.is_empty() || !groups.unknown.is_empty();
    for (
        project_id,
        RenderedGroup {
            label: project_name,
            rows: group_rows,
            expanded,
        },
    ) in groups.projects
    {
        list = list.child(render_group_header(
            format!("agent-history-group-{project_id}"),
            GroupTarget::Project(project_id),
            project_name,
            group_rows.len(),
            expanded,
            cx,
        ));
        child_index += 1;
        if expanded {
            let mut rendered_rows = Vec::new();
            for (index, row) in group_rows {
                rendered_positions.push((row.row.source_path.clone(), child_index));
                child_index += 1;
                rendered_rows.push(render_history_row(index, row, selected.as_deref(), cx));
            }
            list = list.children(rendered_rows);
        }
    }

    for RenderedPathGroup {
        key,
        label,
        rows: group_rows,
        expanded,
        ..
    } in groups.paths
    {
        list = list.child(render_group_header(
            format!("agent-history-path-{key}"),
            GroupTarget::Path(key),
            label,
            group_rows.len(),
            expanded,
            cx,
        ));
        child_index += 1;
        if expanded {
            let mut rendered_rows = Vec::new();
            for (index, row) in group_rows {
                rendered_positions.push((row.row.source_path.clone(), child_index));
                child_index += 1;
                rendered_rows.push(render_history_row(index, row, selected.as_deref(), cx));
            }
            list = list.children(rendered_rows);
        }
    }

    let path_unknown_expanded = groups.unknown_expanded;
    if !groups.unknown.is_empty() {
        list = list.child(render_group_header(
            "agent-history-path-unknown".to_owned(),
            GroupTarget::PathUnknown,
            language.text(Message::AgentHistoryPathUnknown).to_owned(),
            groups.unknown.len(),
            path_unknown_expanded,
            cx,
        ));
        child_index += 1;
        if path_unknown_expanded {
            for (index, row) in groups.unknown {
                rendered_positions.push((row.row.source_path.clone(), child_index));
                child_index += 1;
                list = list.child(render_history_row(index, row, selected.as_deref(), cx));
            }
        }
    }

    if let Some(runtime) = view.agent_history.as_mut() {
        runtime.rendered = rendered_positions;
        let selection_visible = runtime
            .selected
            .as_ref()
            .is_some_and(|selected| runtime.rendered.iter().any(|(path, _)| path == selected));
        if !selection_visible {
            runtime.selected = None;
        }
    }
    if scan_state == HistoryScanState::Ready && !has_visible_rows {
        if query.is_empty() {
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
        } else {
            list = list.child(
                super::sidebar_ui::empty_state_container(cx)
                    .id("agent-history-filter-empty")
                    .debug_selector(|| "agent-history-filter-empty".to_owned())
                    .child(super::sidebar_ui::empty_state_icon_element(
                        SideViewId::AgentHistory,
                        cx,
                    ))
                    .child(language.text(Message::AgentHistoryFilterEmpty))
                    .child(
                        div()
                            .id("agent-history-filter-clear")
                            .debug_selector(|| "agent-history-filter-clear".to_owned())
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_color(cx.theme().foreground)
                            .aria_label(language.text(Message::AgentHistoryFilterClear))
                            .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, window, cx| {
                                    view.agent_history_clear_filter(window, cx);
                                }),
                            )
                            .child(language.text(Message::AgentHistoryFilterClear)),
                    ),
            );
        }
    }
    panel.child(list).into_any_element()
}

#[derive(Clone)]
enum GroupTarget {
    Project(ProjectId),
    Path(String),
    PathUnknown,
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
    let chevron_selector = format!("{selector}-chevron");
    let palette = TreeRowPalette::from_theme(cx.theme());
    let hover_bg = palette.hover_bg;
    div()
        .id(selector)
        .h(ui::px(22.0))
        .pl(ui::px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
        .pr(ui::px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
        .flex()
        .items_center()
        .min_w_0()
        .cursor_pointer()
        .text_color(palette.text)
        .hover(move |element| element.bg(hover_bg))
        .debug_selector(move || id_selector.clone())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _, cx| match &target {
                GroupTarget::Project(project_id) => {
                    view.agent_history_toggle_project(*project_id, cx)
                }
                GroupTarget::Path(key) => view.agent_history_toggle_path(key.clone(), cx),
                GroupTarget::PathUnknown => view.agent_history_toggle_path_unknown(cx),
            }),
        )
        .child(tree_chevron(
            true,
            expanded,
            palette.muted,
            chevron_selector,
        ))
        .child(tree_label(
            label_selector,
            format!("{label} ({count})"),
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
    let relative = crate::ai_sessions::relative_time_text(
        crate::ai_sessions::relative_time_at(entry.row.modified, std::time::SystemTime::now()),
        language,
    );
    let row_selector = format!("agent-history-row-{index}");
    let logo_selector = format!("agent-history-logo-{index}");
    let detail_selector = format!("agent-history-detail-{index}");
    let time_selector = format!("agent-history-time-{index}");
    let title = row_title(&entry.row, language);
    let detail = row_detail(&entry, language);
    let tooltip = row_tooltip(&entry, language);
    let logo = row_logo_path(&entry.row);
    #[cfg(all(test, feature = "gpui-test-support"))]
    RENDERED_HISTORY_LOGOS.with(|logos| logos.borrow_mut().push(logo));
    let left_source = entry.row.source_path.clone();
    let right_source = entry.row.source_path.clone();
    div()
        .id(("agent-history-row", index))
        .h(ui::px(40.0))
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
        .cursor_pointer()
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
                        .size(ui::px(16.0))
                        .flex_shrink_0()
                        .child(match logo {
                            Some(path) => gpui::svg()
                                .path(path)
                                .size(ui::px(16.0))
                                .text_color(cx.theme().foreground)
                                .into_any_element(),
                            None => gpui_component::Icon::new(gpui_component::IconName::Bot)
                                .size(ui::px(16.0))
                                .text_color(cx.theme().muted_foreground)
                                .into_any_element(),
                        }),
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
                        .w(ui::px(72.0))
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
    pub(super) fn agent_history_filter_input_for_test(
        &self,
    ) -> Option<gpui::Entity<gpui_component::input::InputState>> {
        self.agent_history
            .as_ref()
            .and_then(|runtime| runtime.filter_input.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_selected_for_test(&self) -> Option<PathBuf> {
        self.agent_history
            .as_ref()
            .and_then(|runtime| runtime.selected.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_group_labels_for_test(&self) -> Vec<String> {
        self.agent_history
            .as_ref()
            .map(|runtime| runtime.group_labels_for_test())
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_scan_state_for_test(&self) -> HistoryScanState {
        self.agent_history
            .as_ref()
            .map(|runtime| runtime.scan_state)
            .unwrap_or(HistoryScanState::Failed)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_rendered_logos_for_test(&self) -> Vec<Option<&'static str>> {
        RENDERED_HISTORY_LOGOS.with(|logos| logos.borrow().clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn agent_history_detail_labels_for_test(&self, language: UiLanguage) -> Vec<String> {
        self.agent_history
            .as_ref()
            .map(|runtime| {
                runtime
                    .rows
                    .iter()
                    .map(|entry| row_detail(entry, language))
                    .collect()
            })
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
    if event.keystroke.key == "escape" {
        let has_filter = !view
            .agent_history
            .as_ref()
            .is_some_and(|runtime| runtime.filter.trim().is_empty());
        if has_filter {
            view.agent_history_clear_filter(window, cx);
            return;
        }
    }
    if event.keystroke.key == "enter" {
        view.agent_history_restore_selected(window, cx);
        return;
    }
    if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
        if let Some(index) = view.agent_history_selected_index() {
            view.agent_history_open_menu(index, None, window, cx);
        }
        return;
    }
    if event.keystroke.modifiers.control
        || event.keystroke.modifiers.alt
        || event.keystroke.modifiers.shift
    {
        return;
    }
    if event.keystroke.key == "delete" {
        view.agent_history_delete_selected(window, cx);
        cx.stop_propagation();
        return;
    }
    let handled = match event.keystroke.key.as_str() {
        "down" => {
            view.agent_history_move_selection(true, false, None, cx);
            true
        }
        "up" => {
            view.agent_history_move_selection(false, false, None, cx);
            true
        }
        "pagedown" => {
            view.agent_history_move_selection(true, true, None, cx);
            true
        }
        "pageup" => {
            view.agent_history_move_selection(false, true, None, cx);
            true
        }
        "home" => {
            view.agent_history_move_selection(false, false, Some(false), cx);
            true
        }
        "end" => {
            view.agent_history_move_selection(true, false, Some(true), cx);
            true
        }
        _ => false,
    };
    if handled {
        cx.stop_propagation();
    }
}

impl super::AppRoot {
    /// 历史相对时间节拍：只在视图真实可见时重绘；隐藏期间不产生绘制。
    pub(super) fn tick_agent_history(&mut self, cx: &mut gpui::Context<'_, Self>) {
        if !self.agent_history_tick_visible() {
            return;
        }
        if let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::AgentHistory)
            .cloned()
        {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    /// 可见性判定：侧栏展开且历史视图位于任一槽位。
    pub(super) fn agent_history_tick_visible(&self) -> bool {
        let state = self.side_views.state();
        state.is_visible()
            && state
                .open_slot(slterm_workspace::SideViewId::AgentHistory)
                .is_some()
    }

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

#[derive(Default)]
pub(super) struct AgentHistoryAttributionCache {
    generation: Option<u64>,
    by_cwd: std::collections::BTreeMap<String, Option<(ProjectId, String, CanonicalPath)>>,
    /// 代次内按路径深度降序的根索引，避免每个新 cwd 重复扫描全部项目。
    roots: Vec<(ProjectId, CanonicalPath)>,
    names: std::collections::BTreeMap<ProjectId, String>,
}

impl AgentHistoryAttributionCache {
    /// 按当前项目事实生成渲染投影；代次变化清空 cwd 记忆化。
    pub(super) fn derive(
        &mut self,
        generation: u64,
        rows: &[super::agent_history::AgentHistoryRow],
        projects: &[(ProjectId, CanonicalPath, String)],
    ) -> Vec<super::agent_history::AgentHistoryEntry> {
        if self.generation != Some(generation) {
            self.by_cwd.clear();
            self.roots = projects
                .iter()
                .map(|(id, root, _)| (*id, root.clone()))
                .collect();
            self.roots
                .sort_by_key(|(_, root)| std::cmp::Reverse(root.as_path().components().count()));
            self.names = projects
                .iter()
                .map(|(id, _, name)| (*id, name.clone()))
                .collect();
            self.generation = Some(generation);
        }
        let roots = &self.roots;
        let names = &self.names;
        rows.iter()
            .map(|row| {
                let attribution = row.cwd.as_ref().and_then(|cwd| {
                    self.by_cwd
                        .entry(slterm_path::lexical_key(cwd.as_path()))
                        .or_insert_with(|| {
                            let (id, root) = roots
                                .iter()
                                .find(|(_, root)| {
                                    slterm_path::lexical_covers(root.as_path(), cwd.as_path())
                                })
                                .map(|(id, root)| (*id, root.clone()))?;
                            let name = names.get(&id).cloned().unwrap_or_default();
                            Some((id, name, root))
                        })
                        .clone()
                });
                let group = match attribution {
                    Some((id, name, root)) => {
                        super::agent_history::HistoryEntryGroup::Project { id, name, root }
                    }
                    None => match row.group_root.as_ref() {
                        Some(root) => super::agent_history::HistoryEntryGroup::Path {
                            key: super::agent_history::path_group_key(root),
                            label: super::agent_history::path_group_label(root),
                            root: root.clone(),
                        },
                        None => super::agent_history::HistoryEntryGroup::Unknown,
                    },
                };
                super::agent_history::AgentHistoryEntry {
                    row: row.clone(),
                    group,
                }
            })
            .collect()
    }
}
