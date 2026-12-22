//! Explorer 行菜单与文件操作入口：只产生意图，写入与授权归共享执行体。

use gpui::{Context, Window};
use slterm_path::CanonicalPath;
use slterm_workspace::ProjectId;

use super::super::side_view::SideView;
use super::super::{command_registry, file_tree_actions};
use super::*;
use crate::i18n::Message;

impl SideView {
    /// 右键行菜单：多选集合内的行保留多选，集合外改为单选；目标只高亮，不激活。
    pub(super) fn explorer_open_menu_at(
        &mut self,
        path: &CanonicalPath,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.explorer {
            runtime.inline_edit = None;
        }
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.tree.kind_of(path).is_none() {
            return;
        }
        file_tree_actions::retain_multi_selection_on_target(&mut runtime.multi_selection, path);
        if runtime.tree.select(path).is_err() {
            return;
        }
        let Some(target) = self.explorer_action_context(cx) else {
            return;
        };
        let multi = target.multi;
        let root = target.root.clone();
        let project_id = target.project_id;
        let targets = target.targets.clone();
        let is_file = file_tree_actions::is_openable_file(target.kind);
        let directory = target.directory.clone();
        let availability = target
            .facts
            .availability(file_tree_actions::FileTreeScope::Explorer);
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        {
            let target = path.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::Open),
                    Message::ExplorerMenuOpen,
                    "explorer-menu-open",
                    move |view, window, cx| {
                        view.explorer_menu_open_target(&target, is_file, multi, window, cx)
                    },
                )
                .shortcut(command_registry::CommandId::ExplorerOpen),
            );
        }
        {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(file_tree_actions::FileTreeAction::OpenTerminal),
                Message::ExplorerMenuOpenTerminal,
                "explorer-menu-open-terminal",
                move |view, window, cx| {
                    view.explorer_menu_open_terminal_target(&target, multi, window, cx)
                },
            ));
        }
        if let Some(directory) = directory.clone() {
            for (label, debug, directory_entry) in [
                (
                    Message::ExplorerMenuNewFile,
                    "explorer-menu-new-file",
                    false,
                ),
                (
                    Message::ExplorerMenuNewFolder,
                    "explorer-menu-new-folder",
                    true,
                ),
            ] {
                let directory = directory.clone();
                entries.push(weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::NewFile),
                    label,
                    debug,
                    move |view, window, cx| {
                        view.explorer_begin_inline_create(
                            directory.clone(),
                            directory_entry,
                            window,
                            cx,
                        )
                    },
                ));
            }
        }
        {
            let target = path.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::Rename),
                    Message::ExplorerMenuRename,
                    "explorer-menu-rename",
                    move |view, window, cx| view.explorer_begin_inline_edit(&target, window, cx),
                )
                .shortcut(command_registry::CommandId::ExplorerRename),
            );
        }
        {
            let targets = targets.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::Delete),
                    Message::ExplorerMenuDelete,
                    "explorer-menu-delete",
                    move |view, _, cx| {
                        view.explorer_request_delete(targets.clone(), project_id, cx)
                    },
                )
                .danger()
                .shortcut(command_registry::CommandId::ExplorerDelete),
            );
        }
        for (label, debug, mode, command) in [
            (
                Message::ExplorerMenuCopy,
                "explorer-menu-copy",
                slterm_sidebar::FileClipboardMode::Copy,
                command_registry::CommandId::ExplorerCopy,
            ),
            (
                Message::ExplorerMenuCut,
                "explorer-menu-cut",
                slterm_sidebar::FileClipboardMode::Cut,
                command_registry::CommandId::ExplorerCut,
            ),
        ] {
            let targets = targets.clone();
            let action = if mode == slterm_sidebar::FileClipboardMode::Copy {
                file_tree_actions::FileTreeAction::Copy
            } else {
                file_tree_actions::FileTreeAction::Cut
            };
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(action),
                    label,
                    debug,
                    move |view, _, cx| {
                        view.explorer_copy_targets(mode, targets.clone(), project_id, cx)
                    },
                )
                .shortcut(command),
            );
        }
        {
            let directory = directory.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::Paste),
                    Message::ExplorerMenuPaste,
                    "explorer-menu-paste",
                    move |view, window, cx| {
                        let Some(directory) = directory.clone() else {
                            return;
                        };
                        view.explorer_menu_paste_at(&directory, window, cx);
                    },
                )
                .shortcut(command_registry::CommandId::ExplorerPaste),
            );
        }
        {
            let targets = targets.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(file_tree_actions::FileTreeAction::CopyAbsolutePath),
                Message::ExplorerMenuCopyAbsolutePath,
                "explorer-menu-copy-absolute-path",
                move |view, _, cx| {
                    view.copy_absolute_path_targets(&targets, cx);
                },
            ));
        }
        {
            let targets = targets.clone();
            let root = root.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(file_tree_actions::FileTreeAction::CopyRelativePath),
                Message::ExplorerMenuCopyPath,
                "explorer-menu-copy-path",
                move |view, _, cx| {
                    view.copy_relative_path_targets(&root, &targets, cx);
                },
            ));
        }
        if let Some(directory) = directory {
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(file_tree_actions::FileTreeAction::Refresh),
                    Message::ExplorerMenuRefresh,
                    "explorer-menu-refresh",
                    move |view, window, cx| {
                        view.explorer_menu_refresh_at(&directory, window, cx);
                    },
                )
                .shortcut(command_registry::CommandId::ExplorerRefresh),
            );
        }
        self.open_sidebar_menu_entries(
            slterm_workspace::SideViewId::Explorer,
            "Explorer 菜单打开失败",
            entries,
            position,
            window,
            cx,
        );
        cx.notify();
    }

    /// 树空白区菜单：新建、粘贴与刷新只作用于根目录，不伪造行目标。
    pub(super) fn explorer_open_blank_menu(
        &mut self,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.explorer else {
            return;
        };
        let root = runtime.tree.root_path().clone();
        let Some(facts) = self.explorer_blank_facts(cx) else {
            return;
        };
        let availability = facts.availability(file_tree_actions::FileTreeScope::Explorer);
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        for (label, debug, directory_entry, action) in [
            (
                Message::ExplorerMenuNewFile,
                "explorer-menu-new-file",
                false,
                file_tree_actions::FileTreeAction::NewFile,
            ),
            (
                Message::ExplorerMenuNewFolder,
                "explorer-menu-new-folder",
                true,
                file_tree_actions::FileTreeAction::NewFolder,
            ),
        ] {
            let directory = root.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(action),
                label,
                debug,
                move |view, window, cx| {
                    view.explorer_begin_inline_create(
                        directory.clone(),
                        directory_entry,
                        window,
                        cx,
                    )
                },
            ));
        }
        {
            let directory = root.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(file_tree_actions::FileTreeAction::Paste),
                Message::ExplorerMenuPaste,
                "explorer-menu-paste",
                move |view, window, cx| {
                    view.explorer_menu_paste_at(&directory, window, cx);
                },
            ));
        }
        {
            let directory = root.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(file_tree_actions::FileTreeAction::Refresh),
                Message::ExplorerMenuRefresh,
                "explorer-menu-refresh",
                move |view, window, cx| {
                    view.explorer_menu_refresh_at(&directory, window, cx);
                },
            ));
        }
        self.open_sidebar_menu_entries(
            slterm_workspace::SideViewId::Explorer,
            "Explorer 菜单打开失败",
            entries,
            position,
            window,
            cx,
        );
        cx.notify();
    }

    /// Shift+F10／菜单键：对当前行打开同一行菜单（锚点取当前鼠标位置）。
    pub(in crate::app_shell::app_root) fn explorer_open_selected_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self.explorer_action_context(cx).map(|context| context.path) else {
            return;
        };
        self.explorer_open_menu_at(&path, None, window, cx);
    }

    /// 当前选中行的事实快照：菜单与键盘入口共用同一目标判定。
    pub(super) fn explorer_action_context(&self, cx: &gpui::App) -> Option<ExplorerActionContext> {
        let runtime = self.explorer.as_ref()?;
        let path = runtime.tree.selected()?.clone();
        // 过滤投影下隐藏的旧选中行不得承载打开/删除/重命名/复制目标。
        if !runtime.ui_rows().iter().any(|row| row.path == path) {
            return None;
        }
        let kind = runtime.tree.kind_of(&path)?;
        let root = runtime.tree.root_path().clone();
        let is_root = path == root;
        let multi = file_tree_actions::is_multi_selection(&runtime.multi_selection);
        let targets =
            file_tree_actions::selection_targets(&runtime.multi_selection, runtime.tree.selected());
        let directory = file_tree_actions::target_directory(&path, kind);
        let facts = file_tree_actions::FileTreeActionFacts::for_target(
            kind,
            is_root,
            multi,
            &targets,
            directory.as_ref(),
            self.sidebar_clipboard_ready(cx),
            self.sidebar_file_operations_busy(cx),
        );
        Some(ExplorerActionContext {
            project_id: runtime.project,
            root,
            path,
            kind,
            multi,
            targets,
            directory,
            facts,
        })
    }

    pub(super) fn explorer_blank_facts(
        &self,
        cx: &gpui::App,
    ) -> Option<file_tree_actions::FileTreeActionFacts> {
        self.explorer.as_ref()?;
        Some(file_tree_actions::FileTreeActionFacts {
            kind: FileTreeEntryKind::Directory,
            is_root: true,
            multi: false,
            directory_available: true,
            targets_empty: false,
            clipboard_ready: self.sidebar_clipboard_ready(cx),
            busy: self.sidebar_file_operations_busy(cx),
        })
    }

    /// 菜单“打开”：只对单选文件生效，走统一文件路由。
    pub(super) fn explorer_menu_open_target(
        &mut self,
        path: &CanonicalPath,
        is_file: bool,
        multi: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if multi || !is_file {
            return;
        }
        self.explorer_activate_at(path, window, cx);
    }

    /// 菜单“在终端中打开”：与右键路径同一入口，多选不提供。
    pub(super) fn explorer_menu_open_terminal_target(
        &mut self,
        path: &CanonicalPath,
        multi: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if multi {
            return;
        }
        self.explorer_open_terminal_at(path, window, cx);
    }

    /// 删除入口：目标集合交给 AppRoot 的唯一确认面。
    pub(super) fn explorer_request_delete(
        &mut self,
        targets: Vec<CanonicalPath>,
        project_id: ProjectId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_path) = self
            .explorer
            .as_ref()
            .map(|runtime| runtime.tree.root_path().clone())
        else {
            return;
        };
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        root.update(cx, |root, cx| {
            root.request_explorer_delete(project_id, root_path, targets, cx)
        });
    }

    /// 菜单内复制/剪切只写应用会话剪贴板；真实副作用在粘贴执行体。
    pub(super) fn explorer_copy_targets(
        &mut self,
        mode: slterm_sidebar::FileClipboardMode,
        targets: Vec<CanonicalPath>,
        project_id: ProjectId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.explorer else {
            return;
        };
        let root_id = slterm_sidebar::FileTreeRoot::Project(project_id);
        let items = targets
            .into_iter()
            .filter_map(|path| {
                let kind = runtime.tree.kind_of(&path)?;
                Some(slterm_sidebar::FileClipboardItem {
                    root: root_id.clone(),
                    path,
                    kind,
                })
            })
            .collect::<Vec<_>>();
        if let Some(runtime) = &mut self.explorer {
            runtime.notice = if items.is_empty() {
                Some(Message::ExplorerOpFailed)
            } else {
                None
            };
        }
        if (!items.is_empty())
            && let Some(root) = self.root_handle.clone()
        {
            let _ = root.update(cx, |root, _| {
                root.file_clipboard = Some(slterm_sidebar::FileClipboard::new(mode, items));
            });
        }
        cx.notify();
    }

    /// 菜单粘贴：目标为右键目录；真实预检与冲突决定由 AppRoot 执行。
    pub(super) fn explorer_menu_paste_at(
        &mut self,
        directory: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.explorer else {
            return;
        };
        let root = runtime.tree.root_path().clone();
        let project_id = runtime.project;
        if let Some(runtime) = &mut self.explorer {
            runtime.notice = None;
        }
        self.dispatch_explorer_intent(
            ExplorerIntent::PasteEntries {
                project_id,
                root,
                directory: directory.clone(),
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// 菜单刷新：重读目标目录；动作不改变选择。
    pub(super) fn explorer_menu_refresh_at(
        &mut self,
        directory: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        runtime.notice = None;
        match runtime.tree.refresh(directory) {
            Ok(Some(request)) => runtime.pending_reads.push_back(request),
            Ok(None) => {}
            Err(_) => runtime.notice = Some(Message::ExplorerOpFailed),
        }
        self.explorer_invalidate_filter_index(cx);
        self.start_explorer_reads(cx);
        self.explorer_refresh_status(window, cx);
        cx.notify();
    }

    /// Delete 键：对选中集打开唯一确认面；与右键菜单共用同一删除意图。
    pub(in crate::app_shell::app_root) fn explorer_delete_selection(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.explorer_action_context(cx) else {
            return;
        };
        if !self.ensure_tree_action(
            file_tree_actions::FileTreeScope::Explorer,
            file_tree_actions::FileTreeAction::Delete,
            context.facts,
            cx,
        ) {
            return;
        }
        self.explorer_request_delete(context.targets, context.project_id, cx);
    }
}
