//! Explorer 行菜单与文件操作入口：只产生意图，写入与授权归共享执行体。

use gpui::{Context, Window};
use slterm_path::CanonicalPath;
use slterm_workspace::ProjectId;

use super::super::side_view::SideView;
use super::super::{command_registry, sidebar_menu};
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
        let Some(kind) = runtime.tree.kind_of(path) else {
            return;
        };
        if !runtime.multi_selection.contains(path) {
            if runtime.tree.select(path).is_err() {
                return;
            }
            runtime.multi_selection.clear();
        }
        let multi = !runtime.multi_selection.is_empty();
        let root = runtime.tree.root_path().clone();
        let project_id = runtime.project;
        let targets = if multi {
            self.explorer_selection_targets()
        } else {
            vec![path.clone()]
        };
        let is_directory = kind.is_directory();
        let is_file = matches!(kind, FileTreeEntryKind::File | FileTreeEntryKind::LinkFile);
        let is_root = path == &root;
        let directory = if is_directory {
            Some(path.clone())
        } else {
            path.as_path()
                .parent()
                .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
        };
        let busy = self.explorer_file_operations_busy(cx);
        let clipboard_ready = self.explorer_clipboard_ready(cx);
        let targets_empty = targets.is_empty();
        let has_directory = directory.is_some();
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuOpen,
                    "explorer-menu-open",
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_menu_open_target(&target, is_file, multi, window, cx)
                        });
                    },
                )
                .enabled(is_file && !multi)
                .disabled_reason(Message::ExplorerMenuDisabled)
                .shortcut(command_registry::CommandId::ExplorerOpen),
            );
        }
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuOpenTerminal,
                    "explorer-menu-open-terminal",
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_menu_open_terminal_target(&target, multi, window, cx)
                        });
                    },
                )
                .enabled(!multi)
                .disabled_reason(Message::ExplorerMenuDisabled),
            );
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
                let weak = weak.clone();
                let directory = directory.clone();
                entries.push(
                    sidebar_menu::SidebarMenuEntry::new(label, debug, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_begin_inline_create(
                                directory.clone(),
                                directory_entry,
                                window,
                                cx,
                            )
                        });
                    })
                    .enabled(!busy)
                    .disabled_reason(Message::SidebarFileOperationBusy),
                );
            }
        }
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuRename,
                    "explorer-menu-rename",
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_begin_inline_edit(&target, window, cx)
                        });
                    },
                )
                .enabled(!multi && !busy && !is_root)
                .disabled_reason(if busy {
                    Message::SidebarFileOperationBusy
                } else {
                    Message::ExplorerMenuDisabled
                })
                .shortcut(command_registry::CommandId::ExplorerRename),
            );
        }
        {
            let weak = weak.clone();
            let targets = targets.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuDelete,
                    "explorer-menu-delete",
                    move |_, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_request_delete(targets.clone(), project_id, cx)
                        });
                    },
                )
                .enabled(!busy && !is_root && !targets_empty)
                .disabled_reason(if busy {
                    Message::SidebarFileOperationBusy
                } else {
                    Message::ExplorerMenuDisabled
                })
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
            let weak = weak.clone();
            let targets = targets.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(label, debug, move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.explorer_copy_targets(mode, targets.clone(), project_id, cx)
                    });
                })
                .enabled(!busy && !targets_empty)
                .disabled_reason(Message::SidebarFileOperationBusy)
                .shortcut(command),
            );
        }
        {
            let weak = weak.clone();
            let directory = directory.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuPaste,
                    "explorer-menu-paste",
                    move |window, cx| {
                        let Some(directory) = directory.clone() else {
                            return;
                        };
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_menu_paste_at(&directory, window, cx)
                        });
                    },
                )
                .enabled(!busy && clipboard_ready && has_directory)
                .disabled_reason(if busy {
                    Message::SidebarFileOperationBusy
                } else {
                    Message::ExplorerClipboardEmpty
                })
                .shortcut(command_registry::CommandId::ExplorerPaste),
            );
        }
        {
            let weak = weak.clone();
            let targets = targets.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuCopyAbsolutePath,
                    "explorer-menu-copy-absolute-path",
                    move |_, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_copy_absolute_path_targets(&targets, cx)
                        });
                    },
                )
                .enabled(!targets_empty),
            );
        }
        {
            let weak = weak.clone();
            let targets = targets.clone();
            let root = root.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuCopyPath,
                    "explorer-menu-copy-path",
                    move |_, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_copy_path_targets(&targets, &root, cx)
                        });
                    },
                )
                .enabled(!targets_empty),
            );
        }
        if let Some(directory) = directory {
            let weak = weak.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuRefresh,
                    "explorer-menu-refresh",
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_menu_refresh_at(&directory, window, cx)
                        });
                    },
                )
                .shortcut(command_registry::CommandId::ExplorerRefresh),
            );
        }
        self.open_explorer_menu(entries, position, window, cx);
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
        let busy = self.explorer_file_operations_busy(cx);
        let clipboard_ready = self.explorer_clipboard_ready(cx);
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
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
            let weak = weak.clone();
            let directory = root.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(label, debug, move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.explorer_begin_inline_create(
                            directory.clone(),
                            directory_entry,
                            window,
                            cx,
                        )
                    });
                })
                .enabled(!busy)
                .disabled_reason(Message::SidebarFileOperationBusy),
            );
        }
        {
            let weak = weak.clone();
            let directory = root.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    Message::ExplorerMenuPaste,
                    "explorer-menu-paste",
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.explorer_menu_paste_at(&directory, window, cx)
                        });
                    },
                )
                .enabled(!busy && clipboard_ready)
                .disabled_reason(if busy {
                    Message::SidebarFileOperationBusy
                } else {
                    Message::ExplorerClipboardEmpty
                }),
            );
        }
        {
            let weak = weak.clone();
            let directory = root.clone();
            entries.push(sidebar_menu::SidebarMenuEntry::new(
                Message::ExplorerMenuRefresh,
                "explorer-menu-refresh",
                move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.explorer_menu_refresh_at(&directory, window, cx)
                    });
                },
            ));
        }
        self.open_explorer_menu(entries, position, window, cx);
        cx.notify();
    }

    /// Shift+F10／菜单键：对当前行打开同一行菜单（锚点取当前鼠标位置）。
    pub(in crate::app_shell::app_root) fn explorer_open_selected_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self.explorer_selected().cloned() else {
            return;
        };
        self.explorer_open_menu_at(&path, None, window, cx);
    }

    /// 把条目模型交给 AppRoot：PopupMenu、焦点模态与收合都归同一入口。
    fn open_explorer_menu(
        &mut self,
        entries: Vec<sidebar_menu::SidebarMenuEntry>,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        let view_focus = self.focus_handle.clone();
        if let Err(error) = root.update(cx, |root, cx| {
            root.open_sidebar_menu(
                slterm_workspace::SideViewId::Explorer,
                position,
                entries,
                view_focus,
                window,
                cx,
            )
        }) {
            log::warn!("Explorer 菜单打开失败: {error}");
        }
    }

    fn explorer_file_operations_busy(&self, cx: &gpui::App) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_operations_busy())
    }

    fn explorer_clipboard_ready(&self, cx: &gpui::App) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_clipboard.is_some())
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

    /// 复制绝对路径：链接复制条目路径，不解析目标。
    pub(super) fn explorer_copy_absolute_path_targets(
        &mut self,
        targets: &[CanonicalPath],
        cx: &mut Context<'_, Self>,
    ) {
        let text = targets
            .iter()
            .map(|path| path.as_path().to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            self.copy_feedback
                .mark_copied(cx, |view| &mut view.copy_feedback);
        }
        cx.notify();
    }

    /// 复制相对路径：只写系统文本剪贴板，不写内部文件剪贴板。
    pub(super) fn explorer_copy_path_targets(
        &mut self,
        targets: &[CanonicalPath],
        root: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let text = targets
            .iter()
            .filter_map(|path| relative_text(root, path))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            self.copy_feedback
                .mark_copied(cx, |view| &mut view.copy_feedback);
        }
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

    pub(super) fn explorer_selection_targets(&self) -> Vec<CanonicalPath> {
        let Some(runtime) = &self.explorer else {
            return Vec::new();
        };
        let mut targets: Vec<CanonicalPath> = if runtime.multi_selection.is_empty() {
            runtime.tree.selected().cloned().into_iter().collect()
        } else {
            runtime.multi_selection.iter().cloned().collect()
        };
        targets.sort();
        targets.dedup();
        targets
    }

    /// Delete 键：对选中集打开唯一确认面；与右键菜单共用同一删除意图。
    pub(in crate::app_shell::app_root) fn explorer_delete_selection(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let targets = self.explorer_selection_targets();
        if targets.is_empty() {
            return;
        }
        let Some(runtime) = &self.explorer else {
            return;
        };
        let project_id = runtime.project;
        self.explorer_request_delete(targets, project_id, cx);
    }
}
