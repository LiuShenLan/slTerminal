//! Explorer 过滤索引：有界递归读取 + 匹配集合 + 祖先保留投影。
//!
//! 索引只复用既有目录读取请求与授权通道；不跟随目录链接递归，
//! 不为索引改变用户展开态（请求后立即收回展开），不持久化查询。

use std::collections::BTreeSet;

use gpui::{
    AppContext as _, Context, InteractiveElement as _, IntoElement as _, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_path::CanonicalPath;
use slterm_sidebar::{DirectoryStatus, FileTreeEntryKind, FileTreeRow};

use super::{ExplorerRuntime, relative_text};
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

/// 单次过滤索引的已加载条目上限；超限保留前缀并明确显示截断事实。
pub(super) const EXPLORER_FILTER_ENTRY_LIMIT: usize = 4_000;

/// 过滤索引状态；构建期间保留现有树，不显示无匹配。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FilterIndexState {
    Building,
    Ready(BTreeSet<CanonicalPath>),
    /// 根读取失败：索引无法建立，显示错误与重试，不伪装成无匹配。
    Failed,
}

pub(super) struct ExplorerFilterIndex {
    pub(super) query: String,
    pub(super) state: FilterIndexState,
    pub(super) truncated: bool,
}

impl ExplorerRuntime {
    pub(super) fn filter_active(&self) -> bool {
        !self.filter.trim().is_empty()
    }

    pub(super) fn filter_index_building(&self) -> bool {
        self.index
            .as_ref()
            .is_some_and(|index| index.state == FilterIndexState::Building)
    }

    pub(super) fn filter_index_failed(&self) -> bool {
        self.index
            .as_ref()
            .is_some_and(|index| index.state == FilterIndexState::Failed)
    }

    pub(super) fn filter_index_matches(&self) -> Option<&BTreeSet<CanonicalPath>> {
        let FilterIndexState::Ready(matches) = &self.index.as_ref()?.state else {
            return None;
        };
        Some(matches)
    }

    pub(super) fn filter_index_truncated(&self) -> bool {
        self.index.as_ref().is_some_and(|index| index.truncated)
    }

    /// 渲染与键盘共用投影：索引就绪时只保留命中与祖先；否则普通可见行。
    pub(super) fn ui_rows(&self) -> Vec<FileTreeRow> {
        let Some(matches) = self.filter_index_matches() else {
            return self.tree.visible_rows();
        };
        self.tree
            .all_rows()
            .into_iter()
            .filter(|row| matches.contains(&row.path))
            .collect()
    }

    /// 匹配文件名与项目相对路径；命中路径的祖先全部保留。
    pub(super) fn compute_filter_matches(&self, query: &str) -> BTreeSet<CanonicalPath> {
        let needle = query.trim().to_lowercase();
        let root = self.tree.root_path();
        let mut keep = BTreeSet::new();
        if needle.is_empty() {
            return keep;
        }
        for row in self.tree.all_rows() {
            let relative = relative_text(root, &row.path)
                .unwrap_or_default()
                .to_lowercase();
            if !row.name.to_lowercase().contains(&needle) && !relative.contains(&needle) {
                continue;
            }
            let mut current = Some(row.path);
            while let Some(path) = current {
                if &path == root {
                    break;
                }
                keep.insert(path.clone());
                current = path
                    .as_path()
                    .parent()
                    .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok());
            }
        }
        keep
    }
}

impl super::super::side_view::SideView {
    /// 过滤输入框按视图实例创建一次；变化只改查询并重建索引。
    pub(super) fn ensure_explorer_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.explorer else {
            return;
        };
        if runtime.filter_input.is_some() {
            return;
        }
        let placeholder = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(Message::ExplorerFilterPlaceholder)
            .to_owned();
        let input = cx
            .new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(placeholder));
        let change = cx.subscribe_in(
            &input,
            window,
            |view, input, event: &gpui_component::input::InputEvent, _, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    view.explorer_set_filter(&text, cx);
                }
            },
        );
        if let Some(runtime) = &mut self.explorer {
            runtime.filter_input = Some(input);
            runtime.filter_change = Some(change);
        }
    }

    pub(in crate::app_shell::app_root) fn explorer_filter_active(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.filter_active())
    }

    pub(super) fn explorer_filter_input_for_key(
        &self,
    ) -> Option<gpui::Entity<gpui_component::input::InputState>> {
        self.explorer
            .as_ref()
            .and_then(|runtime| runtime.filter_input.clone())
    }

    pub(in crate::app_shell::app_root) fn explorer_set_filter(
        &mut self,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.filter == text {
            return;
        }
        runtime.filter = text.to_owned();
        runtime.index = (!text.trim().is_empty()).then(|| ExplorerFilterIndex {
            query: text.trim().to_lowercase(),
            state: FilterIndexState::Building,
            truncated: false,
        });
        if runtime.filter_active() {
            runtime.multi_selection.clear();
        }
        self.explorer_build_filter_index(cx);
        cx.notify();
    }

    pub(in crate::app_shell::app_root) fn explorer_clear_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let input = self.explorer_filter_input_for_key();
        if let Some(input) = input {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        self.explorer_set_filter("", cx);
    }

    /// 过滤索引构建：只对未请求目录临时展开取得读取请求，随即收回
    /// 展开态，保持用户既有树投影不变。
    pub(super) fn explorer_build_filter_index(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let Some(index) = &runtime.index else {
            return;
        };
        if index.state != FilterIndexState::Building {
            return;
        }
        if runtime.error.is_some() && runtime.tree.all_rows().is_empty() {
            if let Some(index) = &mut runtime.index {
                index.state = FilterIndexState::Failed;
            }
            cx.notify();
            return;
        }
        let query = index.query.clone();
        let rows = runtime.tree.all_rows();
        let mut truncated = rows.len() > EXPLORER_FILTER_ENTRY_LIMIT;
        if !truncated {
            for row in rows {
                if !row.kind.is_directory() || row.kind == FileTreeEntryKind::LinkDirectory {
                    continue;
                }
                if runtime.tree.directory_status(&row.path) != DirectoryStatus::NotRequested {
                    continue;
                }
                if runtime.tree.all_rows().len() >= EXPLORER_FILTER_ENTRY_LIMIT {
                    // 仍有未请求目录可产生条目却因上限未纳入：此时才算截断。
                    truncated = true;
                    break;
                }
                let Ok(Some(request)) = runtime.tree.expand(&row.path) else {
                    continue;
                };
                // 索引读取不得改变用户展开投影。
                let _ = runtime.tree.collapse(&row.path);
                runtime.pending_reads.push_back(request);
            }
        }
        let busy = runtime.reading || !runtime.pending_reads.is_empty();
        if let Some(index) = &mut runtime.index {
            index.truncated = truncated;
        }
        if busy {
            self.start_explorer_reads(cx);
            cx.notify();
            return;
        }
        let matches = runtime.compute_filter_matches(&query);
        if let Some(index) = &mut runtime.index {
            index.state = FilterIndexState::Ready(matches);
        }
        Self::reconcile_explorer_filter_selection(runtime);
        cx.notify();
    }

    /// 过滤就绪后隐藏的当前行立即清除，键盘与菜单不得继续作用于不可见行。
    pub(super) fn reconcile_explorer_filter_selection(runtime: &mut ExplorerRuntime) {
        let Some(selected) = runtime.tree.selected().cloned() else {
            return;
        };
        if !runtime.ui_rows().iter().any(|row| row.path == selected) {
            runtime.tree.clear_selection();
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn explorer_filter_ready_for_test(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.filter_index_matches().is_some())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn explorer_filter_truncated_for_test(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(ExplorerRuntime::filter_index_truncated)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn explorer_inject_filter_index_failure_for_test(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if !runtime.filter_active() {
            return;
        }
        if let Some(index) = &mut runtime.index {
            index.state = FilterIndexState::Failed;
        }
        cx.notify();
    }

    /// 索引构建失败后的显式重试：重读根并重建同一查询。
    pub(in crate::app_shell::app_root) fn explorer_retry_filter_index(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if !runtime.filter_active() {
            return;
        }
        runtime.error = None;
        if let Some(index) = &mut runtime.index {
            index.state = FilterIndexState::Building;
            index.truncated = false;
        }
        self.request_explorer_root(cx);
        self.explorer_build_filter_index(cx);
        cx.notify();
    }

    /// watcher/文件操作后使索引失效；按同一读取节拍重建。
    pub(super) fn explorer_invalidate_filter_index(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if !runtime.filter_active() {
            return;
        }
        if let Some(index) = &mut runtime.index {
            index.state = FilterIndexState::Building;
            index.truncated = false;
        }
        self.explorer_build_filter_index(cx);
    }
}

/// 过滤空态：无匹配与清除动作。
pub(super) fn explorer_filter_empty(
    cx: &mut Context<'_, super::super::side_view::SideView>,
) -> gpui::AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    super::super::sidebar_ui::empty_state_container(cx)
        .id("explorer-filter-empty")
        .debug_selector(|| "explorer-filter-empty".to_owned())
        .child(super::super::sidebar_ui::empty_state_icon_element(
            slterm_workspace::SideViewId::Explorer,
            cx,
        ))
        .child(language.text(Message::ExplorerFilterEmpty))
        .child(
            div()
                .id("explorer-filter-clear")
                .debug_selector(|| "explorer-filter-clear".to_owned())
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().foreground)
                .aria_label(language.text(Message::ExplorerFilterClear))
                .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.explorer_clear_filter(window, cx);
                    }),
                )
                .child(language.text(Message::ExplorerFilterClear)),
        )
        .into_any_element()
}

/// 过滤索引失败：错误说明与重试动作。
pub(super) fn explorer_index_failed(
    cx: &mut Context<'_, super::super::side_view::SideView>,
) -> gpui::AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    super::super::sidebar_ui::empty_state_container(cx)
        .id("explorer-index-error")
        .debug_selector(|| "explorer-index-error".to_owned())
        .child(super::super::sidebar_ui::empty_state_icon_element(
            slterm_workspace::SideViewId::Explorer,
            cx,
        ))
        .child(language.text(Message::ExplorerFilterIndexFailed))
        .child(
            div()
                .id("explorer-index-retry")
                .debug_selector(|| "explorer-index-retry".to_owned())
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().foreground)
                .aria_label(language.text(Message::ExplorerStatusRetry))
                .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.explorer_retry_filter_index(cx);
                    }),
                )
                .child(language.text(Message::ExplorerStatusRetry)),
        )
        .into_any_element()
}
