//! Agent 文件树键盘导航：可见行顺序、选中移动与展开/收起。
//!
//! 可见行顺序与渲染一致；与 Explorer 的键盘语义对齐。

use std::collections::BTreeSet;

use gpui::{Context, Focusable as _, Window};
use slterm_path::CanonicalPath;

use super::super::side_view::SideView;
use super::{AgentFilesInputKind, AgentFilesRuntime};

impl SideView {
    /// 可见行（渲染过滤后）：根顺序 × 展开条目顺序；键盘导航与画面一致。
    fn agent_files_navigation_paths(runtime: &AgentFilesRuntime) -> Vec<CanonicalPath> {
        runtime.visible_paths()
    }

    /// 选中可见行并滚入视野；失败不改选中。
    fn agent_files_select_row(
        runtime: &mut AgentFilesRuntime,
        paths: &[CanonicalPath],
        index: usize,
    ) -> bool {
        let Some(path) = paths.get(index) else {
            return false;
        };
        runtime.selected = Some(path.clone());
        runtime.multi_selection.clear();
        runtime.retained_current_row = None;
        runtime.dirty = true;
        let row_height = crate::app_shell::ui_scale::px(22.0).as_f32();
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
    pub(super) fn agent_files_move_selection(&mut self, delta: isize, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let paths = Self::agent_files_navigation_paths(runtime);
        if paths.is_empty() {
            return;
        }
        let current = runtime
            .selected
            .as_ref()
            .and_then(|selected| paths.iter().position(|path| path == selected));
        let index = match current {
            Some(current) => (current as isize + delta).clamp(0, paths.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => paths.len() - 1,
        };
        if Self::agent_files_select_row(runtime, &paths, index) {
            cx.notify();
        }
    }

    pub(super) fn agent_files_select_edge(&mut self, end: bool, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let paths = Self::agent_files_navigation_paths(runtime);
        let Some(index) = (if end {
            paths.len().checked_sub(1)
        } else if paths.is_empty() {
            None
        } else {
            Some(0)
        }) else {
            return;
        };
        if Self::agent_files_select_row(runtime, &paths, index) {
            cx.notify();
        }
    }

    /// Enter：目录切换展开，文件走统一打开路由；多选时不打开。
    pub(super) fn agent_files_activate_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.agent_files_action_context(cx) else {
            return;
        };
        if let Some(reason) = Self::agent_files_action_unavailable_reason(
            &context,
            super::super::file_tree_actions::FileTreeAction::Activate,
        ) {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        if context.kind.is_directory() {
            self.agent_files_activate_path(&context.path, cx);
        } else {
            self.agent_files_open_at(&context.path, window, cx);
        }
    }

    fn agent_files_action_unavailable_reason(
        context: &super::AgentFilesActionContext,
        action: super::super::file_tree_actions::FileTreeAction,
    ) -> Option<crate::i18n::Message> {
        use super::super::file_tree_actions::{FileTreeScope, action_availability};
        use super::super::menu::MenuAvailability;
        let scope = FileTreeScope::Agent {
            write_allowed: context.write_allowed,
            terminal_allowed: context.terminal_allowed,
        };
        match action_availability(scope, action, context.facts) {
            MenuAvailability::Available => None,
            MenuAvailability::Unavailable(reason) => Some(reason),
        }
    }

    /// Left：展开目录折叠；否则回到父级行。
    pub(super) fn agent_files_collapse_or_parent(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let paths = Self::agent_files_navigation_paths(runtime);
        let Some(selected) = runtime.selected.clone() else {
            if !paths.is_empty() {
                Self::agent_files_select_row(runtime, &paths, 0);
                cx.notify();
            }
            return;
        };
        let selected_is_root = runtime
            .root_for_path(&selected)
            .is_some_and(|root| root.path == selected);
        if selected_is_root {
            if let Some(root_id) = runtime.root_for_path(&selected).map(|root| root.root_id) {
                runtime.toggle_root(root_id);
                cx.notify();
            }
            return;
        }
        let expanded_directory = runtime.root_for_path(&selected).is_some_and(|root| {
            root.tree
                .kind_of(&selected)
                .is_some_and(|kind| kind.is_directory())
                && root.tree.is_expanded(&selected)
        });
        if expanded_directory {
            if let Some(index) = runtime.root_index_for_path(&selected) {
                let _ = runtime.roots[index].tree.collapse(&selected);
                runtime.dirty = true;
                runtime.reconcile_selection();
                runtime.prune_pending_queues();
                cx.notify();
            }
            return;
        }
        let Some(parent) = selected.as_path().parent() else {
            return;
        };
        if let Some(index) = paths.iter().position(|path| path.as_path() == parent)
            && Self::agent_files_select_row(runtime, &paths, index)
        {
            cx.notify();
        }
    }

    /// Right：可展开目录展开；已展开目录进入首个可见子行。
    pub(super) fn agent_files_expand_or_child(&mut self, cx: &mut Context<'_, Self>) {
        let mut expand_request = None;
        {
            let Some(runtime) = &mut self.agent_files else {
                return;
            };
            let paths = Self::agent_files_navigation_paths(runtime);
            let Some(selected) = runtime.selected.clone() else {
                if !paths.is_empty() {
                    Self::agent_files_select_row(runtime, &paths, 0);
                    cx.notify();
                }
                return;
            };
            if runtime
                .root_for_path(&selected)
                .is_some_and(|root| root.path == selected)
            {
                if let Some(root_id) = runtime.root_for_path(&selected).map(|root| root.root_id)
                    && !runtime.expanded(root_id)
                {
                    runtime.toggle_root(root_id);
                    cx.notify();
                }
                return;
            }
            let expanded_directory = runtime.root_for_path(&selected).is_some_and(|root| {
                root.tree
                    .kind_of(&selected)
                    .is_some_and(|kind| kind.is_directory())
                    && root.tree.is_expanded(&selected)
            });
            if expanded_directory {
                if let Some(position) = paths.iter().position(|path| path == &selected)
                    && let Some(next) = paths.get(position + 1)
                    && next.as_path().parent() == Some(selected.as_path())
                {
                    Self::agent_files_select_row(runtime, &paths, position + 1);
                    cx.notify();
                }
                return;
            }
            let is_directory = runtime.root_for_path(&selected).is_some_and(|root| {
                root.tree
                    .kind_of(&selected)
                    .is_some_and(|kind| kind.is_directory())
            });
            if is_directory {
                // 折叠目录的 Right 与单击同一激活入口（读取、展开、选中一次完成）。
                expand_request = Some(selected);
            }
        }
        if let Some(path) = expand_request {
            self.agent_files_activate_path(&path, cx);
        }
    }

    /// Delete：选中行进入统一删除确认面。
    pub(super) fn agent_files_delete_selected(&mut self, cx: &mut Context<'_, Self>) {
        let Some(context) = self.agent_files_action_context(cx) else {
            return;
        };
        if let Some(reason) = Self::agent_files_action_unavailable_reason(
            &context,
            super::super::file_tree_actions::FileTreeAction::Delete,
        ) {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        self.agent_files_request_delete(context.targets, cx);
    }

    /// F2：选中行进入行内重命名。
    pub(super) fn agent_files_rename_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.agent_files_action_context(cx) else {
            return;
        };
        if let Some(reason) = Self::agent_files_action_unavailable_reason(
            &context,
            super::super::file_tree_actions::FileTreeAction::Rename,
        ) {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        let Some(parent) = context
            .path
            .as_path()
            .parent()
            .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
        else {
            return;
        };
        self.agent_files_begin_inline_input(
            AgentFilesInputKind::Rename,
            context.root_id,
            parent,
            Some(context.path),
            window,
            cx,
        );
    }

    /// Shift+F10/菜单键：在选中行打开同一行菜单（锚点取当前鼠标位置）。
    pub(super) fn agent_files_open_selected_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        let Some(selected) = runtime.selected.clone() else {
            return;
        };
        let Some(root) = runtime.root_for_path(&selected) else {
            return;
        };
        let Some(kind) = root.tree.kind_of(&selected) else {
            return;
        };
        let root_id = root.root_id;
        let position = window.mouse_position();
        self.agent_files_open_menu(root_id, selected, kind, position, window, cx);
    }

    /// 树内键盘入口：与 Explorer 的移动／展开／打开／重命名语义对齐。
    pub(in crate::app_shell::app_root) fn agent_files_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        if runtime.inline_input.is_some() {
            // 行内输入打开时，Escape 取消草稿；其余导航键归输入框。
            if event.keystroke.key == "escape" {
                self.agent_files_cancel_inline_input(cx);
                cx.stop_propagation();
            }
            return;
        }
        // 过滤输入聚焦时所有导航键归输入框；Escape 先清空非空查询。
        if runtime
            .filter_input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
        {
            if event.keystroke.key == "escape" && !runtime.filter.trim().is_empty() {
                self.agent_files_clear_filter(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let modifiers = event.keystroke.modifiers;
        if modifiers.control && !modifiers.alt && !modifiers.shift {
            match event.keystroke.key.as_str() {
                "c" => {
                    self.agent_files_clipboard_selected(false, cx);
                    cx.stop_propagation();
                }
                "x" => {
                    self.agent_files_clipboard_selected(true, cx);
                    cx.stop_propagation();
                }
                "v" => {
                    self.agent_files_paste_selected(window, cx);
                    cx.stop_propagation();
                }
                "a" => {
                    self.agent_files_select_all_visible(cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if modifiers.control || modifiers.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        let handled = match key {
            "up" => {
                self.agent_files_move_selection(-1, cx);
                true
            }
            "down" => {
                self.agent_files_move_selection(1, cx);
                true
            }
            "home" => {
                self.agent_files_select_edge(false, cx);
                true
            }
            "end" => {
                self.agent_files_select_edge(true, cx);
                true
            }
            "enter" => {
                self.agent_files_activate_selected(window, cx);
                true
            }
            "left" => {
                self.agent_files_collapse_or_parent(cx);
                true
            }
            "right" => {
                self.agent_files_expand_or_child(cx);
                true
            }
            "delete" => {
                self.agent_files_delete_selected(cx);
                true
            }
            "f2" => {
                self.agent_files_rename_selected(window, cx);
                true
            }
            "f10" if modifiers.shift => {
                self.agent_files_open_selected_menu(window, cx);
                true
            }
            "contextmenu" | "menu" => {
                self.agent_files_open_selected_menu(window, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }
}

impl SideView {
    pub(super) fn agent_files_clipboard_selected(&mut self, cut: bool, cx: &mut Context<'_, Self>) {
        let Some(context) = self.agent_files_action_context(cx) else {
            return;
        };
        let action = if cut {
            super::super::file_tree_actions::FileTreeAction::Cut
        } else {
            super::super::file_tree_actions::FileTreeAction::Copy
        };
        if let Some(reason) = Self::agent_files_action_unavailable_reason(&context, action) {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        self.agent_files_copy_targets(context.targets, cut, cx);
    }

    /// Ctrl+V：粘贴到选中项目录或选中文件的父目录。
    pub(super) fn agent_files_paste_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.agent_files_action_context(cx) else {
            return;
        };
        if let Some(reason) = Self::agent_files_action_unavailable_reason(
            &context,
            super::super::file_tree_actions::FileTreeAction::Paste,
        ) {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        let Some(directory) = context.directory else {
            return;
        };
        self.agent_files_paste(context.root_id, directory, window, cx);
    }

    /// Ctrl+A：选中全部可见树行；当前行必须属于集合。
    pub(super) fn agent_files_select_all_visible(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let visible = runtime.visible_paths();
        let selection = visible.iter().cloned().collect::<BTreeSet<_>>();
        let current = runtime
            .selected
            .as_ref()
            .filter(|selected| selection.contains(*selected))
            .cloned()
            .or_else(|| {
                visible
                    .iter()
                    .find(|path| selection.contains(*path))
                    .cloned()
            });
        runtime.multi_selection = selection;
        if let Some(current) = current {
            runtime.selected = Some(current);
            runtime.retained_current_row = None;
            runtime.dirty = true;
        }
        cx.notify();
    }
}
