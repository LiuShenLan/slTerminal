//! Agent 文件树菜单：只提交共享菜单条目模型与可用态策略结果。

use gpui::{Context, Window};
use slterm_path::CanonicalPath;
use slterm_settings::AgentRootId;
use slterm_sidebar::FileTreeEntryKind;

use super::super::explorer::weak_menu_entry;
use super::super::file_tree_actions::{
    FileTreeAction, is_openable_file, retain_multi_selection_on_target,
};
use super::super::side_view::SideView;
use super::AgentFilesInputKind;

impl SideView {
    /// 树空白区菜单：按首个可写根打开根菜单，不伪造行目标。
    pub(in crate::app_shell::app_root) fn agent_files_open_blank_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        let Some(root) = runtime.roots.iter().find(|root| {
            runtime.matches_root(root)
                && root.capabilities.allows_write()
                && root.path_visible(&root.path)
        }) else {
            return;
        };
        let root_id = root.root_id;
        let path = root.path.clone();
        self.agent_files_open_menu(
            root_id,
            path,
            FileTreeEntryKind::Directory,
            position,
            window,
            cx,
        );
    }

    /// 行菜单：右键先选中目标；多选命中时整个选择集参与批量动作。
    pub(in crate::app_shell::app_root) fn agent_files_open_menu(
        &mut self,
        root_id: AgentRootId,
        path: CanonicalPath,
        kind: FileTreeEntryKind,
        position: gpui::Point<gpui::Pixels>,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let Some(root) = runtime.root_for_id(root_id) else {
            return;
        };
        if !root.path_visible(&path) {
            return;
        }
        if runtime.selected.as_ref() != Some(&path) {
            runtime.dirty = true;
        }
        runtime.selected = Some(path.clone());
        runtime.retained_current_row = None;
        retain_multi_selection_on_target(&mut runtime.multi_selection, &path);
        let Some(target) = self.agent_files_action_context_for(root_id, path.clone(), cx) else {
            return;
        };
        debug_assert_eq!(target.kind, kind, "菜单目标种类必须与树模型一致");
        let multi = target.multi;
        let targets = target.targets.clone();
        let is_file = is_openable_file(target.kind);
        let directory = target.directory.clone();
        let availability = target.facts.availability(target.scope());
        let weak = cx.entity().downgrade();
        let mut entries = Vec::new();
        if is_file && !multi {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::Open),
                crate::i18n::Message::SidebarAgentMenuOpen,
                "agent-files-menu-open",
                move |view, window, cx| view.agent_files_open_at(&target, window, cx),
            ));
        }
        if let Some(cwd) = directory.clone().filter(|_| !multi) {
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::OpenTerminal),
                crate::i18n::Message::SidebarAgentMenuOpenTerminal,
                "agent-files-menu-open-terminal",
                move |view, window, cx| {
                    view.agent_files_open_terminal(root_id, cwd.clone(), window, cx)
                },
            ));
        }
        if let Some(directory) = directory.clone() {
            for (kind, debug, label, action) in [
                (
                    AgentFilesInputKind::NewFile,
                    "agent-files-menu-new-file",
                    crate::i18n::Message::SidebarAgentMenuNewFile,
                    FileTreeAction::NewFile,
                ),
                (
                    AgentFilesInputKind::NewFolder,
                    "agent-files-menu-new-folder",
                    crate::i18n::Message::SidebarAgentMenuNewFolder,
                    FileTreeAction::NewFolder,
                ),
            ] {
                let directory = directory.clone();
                entries.push(weak_menu_entry(
                    &weak,
                    availability(action),
                    label,
                    debug,
                    move |view, window, cx| {
                        view.agent_files_begin_inline_input(
                            kind,
                            root_id,
                            directory.clone(),
                            None,
                            window,
                            cx,
                        )
                    },
                ));
            }
        }
        {
            let target = path.clone();
            let directory = target
                .as_path()
                .parent()
                .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
                .unwrap_or_else(|| target.clone());
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::Rename),
                crate::i18n::Message::SidebarAgentMenuRename,
                "agent-files-menu-rename",
                move |view, window, cx| {
                    view.agent_files_begin_inline_input(
                        AgentFilesInputKind::Rename,
                        root_id,
                        directory.clone(),
                        Some(target.clone()),
                        window,
                        cx,
                    )
                },
            ));
        }
        {
            let targets = targets.clone();
            entries.push(
                weak_menu_entry(
                    &weak,
                    availability(FileTreeAction::Delete),
                    crate::i18n::Message::SidebarAgentMenuDelete,
                    "agent-files-menu-delete",
                    move |view, _, cx| view.agent_files_request_delete(targets.clone(), cx),
                )
                .danger(),
            );
        }
        for (debug, label, cut, action) in [
            (
                "agent-files-menu-copy",
                crate::i18n::Message::SidebarAgentMenuCopy,
                false,
                FileTreeAction::Copy,
            ),
            (
                "agent-files-menu-cut",
                crate::i18n::Message::SidebarAgentMenuCut,
                true,
                FileTreeAction::Cut,
            ),
        ] {
            let targets = targets.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(action),
                label,
                debug,
                move |view, _, cx| view.agent_files_copy_targets(targets.clone(), cut, cx),
            ));
        }
        if let Some(directory) = directory.clone() {
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::Paste),
                crate::i18n::Message::SidebarAgentMenuPaste,
                "agent-files-menu-paste",
                move |view, window, cx| {
                    view.agent_files_paste(root_id, directory.clone(), window, cx)
                },
            ));
        }
        {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::CopyAbsolutePath),
                crate::i18n::Message::SidebarAgentMenuCopyPath,
                "agent-files-menu-copy-path",
                move |view, _, cx| view.agent_files_copy_path(&target, cx),
            ));
        }
        {
            let target = path.clone();
            entries.push(weak_menu_entry(
                &weak,
                availability(FileTreeAction::CopyRelativePath),
                crate::i18n::Message::SidebarAgentMenuCopyRelativePath,
                "agent-files-menu-copy-relative-path",
                move |view, _, cx| view.agent_files_copy_relative_path(&target, cx),
            ));
        }
        entries.push(weak_menu_entry(
            &weak,
            availability(FileTreeAction::Refresh),
            crate::i18n::Message::SidebarAgentMenuRefresh,
            "agent-files-menu-refresh",
            move |view, _, cx| view.agent_files_rescan(cx),
        ));
        self.open_sidebar_menu_entries(
            slterm_workspace::SideViewId::AgentFiles,
            "Agent 文件菜单打开失败",
            entries,
            Some(position),
            window,
            cx,
        );
        cx.notify();
    }
}
