//! Commit 行菜单：只复用既有打开、回滚、删除与刷新入口。

use gpui::{Context, Window};
use slterm_path::CanonicalPath;

use super::super::side_view::SideView;
use super::super::sidebar_menu;
use super::*;

impl SideView {
    /// Shift+F10／菜单键：对当前行打开行菜单（锚点取当前鼠标位置）。
    pub(in crate::app_shell::app_root) fn commit_open_selected_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self
            .commit
            .as_ref()
            .and_then(|runtime| runtime.selected.clone())
        else {
            return;
        };
        let position = window.mouse_position();
        self.commit_open_menu(&path, position, window, cx);
    }

    /// 行菜单：右键只设选中指示；动作复用既有打开、回滚、删除与刷新链。
    pub(in crate::app_shell::app_root) fn commit_open_menu(
        &mut self,
        path: &CanonicalPath,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.commit else {
            return;
        };
        let Some(row) = runtime.row_for_path(path).cloned() else {
            return;
        };
        runtime.selected = Some(path.clone());
        let project_id = runtime.project;
        let open_kind = open_kind(&row);
        let rollback = rollback_availability(&row);
        let can_delete = row.untracked || row.index == 'A';
        let relative = row.repo_relative.clone();
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    crate::i18n::Message::CommitMenuOpen,
                    "commit-menu-open",
                    move |window, cx| {
                        let _ = weak
                            .update(cx, |view, cx| view.commit_activate_row(&target, window, cx));
                    },
                )
                .enabled(open_kind.is_some())
                .disabled_reason(crate::i18n::Message::CommitMenuDisabled),
            );
        }
        if matches!(open_kind, Some(CommitOpenKind::GitShow)) {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(sidebar_menu::SidebarMenuEntry::new(
                crate::i18n::Message::CommitMenuOpenDeleted,
                "commit-menu-open-deleted",
                move |window, cx| {
                    let _ =
                        weak.update(cx, |view, cx| view.commit_activate_row(&target, window, cx));
                },
            ));
        }
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    crate::i18n::Message::CommitMenuRollback,
                    "commit-menu-rollback",
                    move |window, cx| {
                        let _ =
                            weak.update(cx, |view, cx| view.commit_rollback(&target, window, cx));
                    },
                )
                .enabled(rollback.is_ok())
                .disabled_reason(crate::i18n::Message::CommitRollbackDisabled)
                .danger(),
            );
        }
        {
            let weak = weak.clone();
            let target = path.clone();
            entries.push(
                sidebar_menu::SidebarMenuEntry::new(
                    crate::i18n::Message::CommitMenuDelete,
                    "commit-menu-delete",
                    move |window, cx| {
                        let _ =
                            weak.update(cx, |view, cx| view.commit_delete_row(&target, window, cx));
                    },
                )
                .enabled(can_delete)
                .disabled_reason(crate::i18n::Message::CommitMenuDisabled)
                .danger(),
            );
        }
        for (label, debug, absolute) in [
            (
                crate::i18n::Message::CommitMenuCopyPath,
                "commit-menu-copy-path",
                true,
            ),
            (
                crate::i18n::Message::CommitMenuCopyRelativePath,
                "commit-menu-copy-relative-path",
                false,
            ),
        ] {
            let weak = weak.clone();
            let target = path.clone();
            let relative = relative.clone();
            entries.push(sidebar_menu::SidebarMenuEntry::new(
                label,
                debug,
                move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if absolute {
                            view.copy_absolute_path_targets(std::slice::from_ref(&target), cx);
                        } else {
                            view.copy_relative_path_values(std::slice::from_ref(&relative), cx);
                        }
                    });
                },
            ));
        }
        {
            let weak = weak.clone();
            entries.push(sidebar_menu::SidebarMenuEntry::new(
                crate::i18n::Message::CommitMenuRefresh,
                "commit-menu-refresh",
                move |window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        let Some(root) = view.root_handle.as_ref().and_then(|root| root.upgrade())
                        else {
                            return;
                        };
                        root.update(cx, |root, cx| {
                            root.refresh_commit_view_for_project(project_id, window, cx);
                        });
                    });
                },
            ));
        }
        let view_focus = self.focus_handle.clone();
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        if let Err(error) = root.update(cx, |root, cx| {
            root.open_sidebar_menu(
                slterm_workspace::SideViewId::Commit,
                Some(position),
                entries,
                view_focus,
                window,
                cx,
            )
        }) {
            log::warn!("Commit 菜单打开失败: {error}");
        }
        cx.notify();
    }
}
