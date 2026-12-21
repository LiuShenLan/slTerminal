//! Explorer 键盘导航：可见行顺序、选中移动与展开/折叠。

use gpui::Context;
use slterm_path::CanonicalPath;

use super::super::file_tree_row::{scroll_tree_row_into_view, tree_edge_index, tree_move_index};
use super::super::side_view::SideView;
use super::{EXPLORER_ROW_HEIGHT_PX, ExplorerRuntime};

impl SideView {
    /// 可见行按渲染过滤后的稳定顺序；键盘导航与画面一致。
    fn explorer_navigation_paths(runtime: &ExplorerRuntime) -> Vec<CanonicalPath> {
        runtime.ui_rows().into_iter().map(|row| row.path).collect()
    }

    /// 选中指定可见行并滚入视野；失败不改选中。
    fn explorer_select_row(
        runtime: &mut ExplorerRuntime,
        paths: &[CanonicalPath],
        index: usize,
    ) -> bool {
        let Some(path) = paths.get(index) else {
            return false;
        };
        if runtime.tree.select_known(path).is_err() {
            return false;
        }
        runtime.multi_selection.clear();
        runtime.dirty = true;
        let row_height = crate::app_shell::ui_scale::px(EXPLORER_ROW_HEIGHT_PX).as_f32();
        scroll_tree_row_into_view(&runtime.scroll_handle, row_height, index);
        true
    }

    /// 在当前可见行内上下移动；Home/End 到首末行。
    pub(in crate::app_shell::app_root) fn explorer_move_selection(
        &mut self,
        delta: isize,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let paths = Self::explorer_navigation_paths(runtime);
        if paths.is_empty() {
            return;
        }
        let current = runtime
            .tree
            .selected()
            .and_then(|selected| paths.iter().position(|path| path == selected));
        let index = tree_move_index(paths.len(), current, delta);
        if Self::explorer_select_row(runtime, &paths, index) {
            cx.notify();
        }
    }

    pub(in crate::app_shell::app_root) fn explorer_select_edge(
        &mut self,
        end: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let paths = Self::explorer_navigation_paths(runtime);
        let Some(index) = tree_edge_index(paths.len(), end) else {
            return;
        };
        if Self::explorer_select_row(runtime, &paths, index) {
            cx.notify();
        }
    }

    /// Left：展开目录折叠；否则回到父级行。
    pub(in crate::app_shell::app_root) fn explorer_collapse_or_parent(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let paths = Self::explorer_navigation_paths(runtime);
        let Some(selected) = runtime.tree.selected().cloned() else {
            if !paths.is_empty() {
                Self::explorer_select_row(runtime, &paths, 0);
                cx.notify();
            }
            return;
        };
        if runtime.tree.is_expanded(&selected) {
            let _ = runtime.tree.collapse(&selected);
            runtime.dirty = true;
            cx.notify();
            return;
        }
        let Some(parent) = selected.as_path().parent() else {
            return;
        };
        if let Some(index) = paths.iter().position(|path| path.as_path() == parent)
            && Self::explorer_select_row(runtime, &paths, index)
        {
            cx.notify();
        }
    }

    /// Right：可展开目录展开；已展开目录进入首个可见子行。
    pub(in crate::app_shell::app_root) fn explorer_expand_or_child(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let requests = {
            let Some(runtime) = &mut self.explorer else {
                return;
            };
            let paths = Self::explorer_navigation_paths(runtime);
            let Some(selected) = runtime.tree.selected().cloned() else {
                if !paths.is_empty() {
                    Self::explorer_select_row(runtime, &paths, 0);
                    cx.notify();
                }
                return;
            };
            if !runtime
                .tree
                .kind_of(&selected)
                .is_some_and(|kind| kind.is_directory())
            {
                return;
            }
            if runtime.tree.is_expanded(&selected) {
                let position = paths.iter().position(|path| path == &selected);
                if let Some(index) = position
                    && let Some(next) = paths.get(index + 1)
                    && next.as_path().parent() == Some(selected.as_path())
                    && Self::explorer_select_row(runtime, &paths, index + 1)
                {
                    cx.notify();
                }
                None
            } else {
                let request = runtime.tree.expand(&selected).ok().flatten();
                if request.is_some() {
                    runtime.dirty = true;
                }
                request
            }
        };
        if let Some(request) = requests {
            if let Some(runtime) = &mut self.explorer {
                runtime.pending_reads.push_back(request);
            }
            self.start_explorer_reads(cx);
            cx.notify();
        }
    }
}
