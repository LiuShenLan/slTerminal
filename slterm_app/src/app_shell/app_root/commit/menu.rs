//! Commit 行菜单：只复用既有打开、回滚、删除与刷新入口。

use gpui::{Context, Window};
use slterm_path::CanonicalPath;

use super::super::explorer::weak_menu_entry;
use super::super::menu::MenuAvailability;
use super::super::side_view::SideView;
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
        let relative = row.repo_relative.clone();
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                commit_row_action_availability(&row, CommitRowAction::Open),
                crate::i18n::Message::CommitMenuOpen,
                "commit-menu-open",
                move |view, window, cx| view.commit_activate_row(&target, window, cx),
            ));
        }
        if matches!(open_kind, Some(CommitOpenKind::GitShow)) {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                MenuAvailability::Available,
                crate::i18n::Message::CommitMenuOpenDeleted,
                "commit-menu-open-deleted",
                move |view, window, cx| view.commit_activate_row(&target, window, cx),
            ));
        }
        {
            let target = path.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    commit_row_action_availability(&row, CommitRowAction::Rollback),
                    crate::i18n::Message::CommitMenuRollback,
                    "commit-menu-rollback",
                    move |view, window, cx| view.commit_rollback(&target, window, cx),
                )
                .danger(),
            );
        }
        {
            let target = path.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    commit_row_action_availability(&row, CommitRowAction::Delete),
                    crate::i18n::Message::CommitMenuDelete,
                    "commit-menu-delete",
                    move |view, window, cx| view.commit_delete_row(&target, window, cx),
                )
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
            let target = path.clone();
            let relative = relative.clone();
            entries.push(weak_menu_entry(
                &weak,
                MenuAvailability::Available,
                label,
                debug,
                move |view, _, cx| {
                    if absolute {
                        view.copy_absolute_path_targets(std::slice::from_ref(&target), cx);
                    } else {
                        view.copy_relative_path_values(std::slice::from_ref(&relative), cx);
                    }
                },
            ));
        }
        entries.push(weak_menu_entry(
            &weak,
            MenuAvailability::Available,
            crate::i18n::Message::CommitMenuRefresh,
            "commit-menu-refresh",
            move |view, window, cx| {
                let Some(root) = view.root_handle.as_ref().and_then(|root| root.upgrade()) else {
                    return;
                };
                root.update(cx, |root, cx| {
                    root.refresh_commit_view_for_project(project_id, window, cx);
                });
            },
        ));
        self.open_sidebar_menu_entries(
            slterm_workspace::SideViewId::Commit,
            "Commit 菜单打开失败",
            entries,
            Some(position),
            window,
            cx,
        );
        cx.notify();
    }
}
