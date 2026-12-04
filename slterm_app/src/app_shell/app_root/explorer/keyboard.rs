//! Explorer 键盘导航：可见行顺序、选中移动与展开/折叠。

use gpui::Context;
use slterm_path::CanonicalPath;

use super::super::side_view::SideView;
use super::{EXPLORER_ROW_HEIGHT_PX, ExplorerRuntime};

impl SideView {
    /// 可见行按渲染过滤后的稳定顺序；键盘导航与画面一致。
    fn explorer_navigation_paths(runtime: &ExplorerRuntime) -> Vec<CanonicalPath> {
        runtime
            .tree
            .visible_rows()
            .into_iter()
            .filter(|row| {
                runtime.show_ignored
                    || !runtime
                        .status
                        .get(&row.path)
                        .is_some_and(|(_, ignored)| *ignored)
            })
            .map(|row| row.path)
            .collect()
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
        if runtime.tree.select(path).is_err() {
            return false;
        }
        runtime.dirty = true;
        let row_height = crate::app_shell::ui_scale::px(EXPLORER_ROW_HEIGHT_PX).as_f32();
        let viewport = f32::from(runtime.scroll_handle.bounds().size.height);
        if viewport > 0.0 {
            let offset = -f32::from(runtime.scroll_handle.offset().y);
            let top = index as f32 * row_height;
            let bottom = top + row_height;
            let target = if top < offset {
                top
            } else if bottom > offset + viewport {
                bottom - viewport
            } else {
                offset
            };
            if (target - offset).abs() > f32::EPSILON {
                runtime
                    .scroll_handle
                    .set_offset(gpui::point(gpui::px(0.0), gpui::px(-target)));
            }
        }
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
        let index = match current {
            Some(current) => (current as isize + delta).clamp(0, paths.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => paths.len() - 1,
        };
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
        let Some(index) = (if end {
            paths.len().checked_sub(1)
        } else if paths.is_empty() {
            None
        } else {
            Some(0)
        }) else {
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
