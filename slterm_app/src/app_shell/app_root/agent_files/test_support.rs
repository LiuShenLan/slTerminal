//! AgentFiles 测试访问器；仅在 gpui-test-support 测试构建启用。

use gpui::ScrollHandle;
use slterm_path::CanonicalPath;
use slterm_settings::AgentRootId;
use slterm_sidebar::DirectoryStatus;

use super::super::explorer::persistent_path;
use super::super::side_view::SideView;
use super::InputState;

impl SideView {
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_root_status_for_test(
        &self,
        root_id: AgentRootId,
    ) -> Option<DirectoryStatus> {
        self.agent_files
            .as_ref()?
            .roots
            .iter()
            .find(|root| root.root_id == root_id)
            .map(|root| root.tree.directory_status(&root.path))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_visible_roots_for_test(&self) -> Vec<String> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.visible_root_names())
            .unwrap_or_default()
    }

    /// 根层可见条目名；与渲染共用同一可见性投影。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_visible_entries_for_test(
        &self,
        root_id: AgentRootId,
    ) -> Vec<String> {
        let Some(runtime) = self.agent_files.as_ref() else {
            return Vec::new();
        };
        let Some(root) = runtime.root_for_id(root_id) else {
            return Vec::new();
        };
        root.tree
            .visible_rows()
            .into_iter()
            .filter(|row| row.path.as_path().parent() == Some(root.path.as_path()))
            .filter(|row| root.visibility.allows_entry(&row.name))
            .map(|row| row.name)
            .collect()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_menu_input_for_test(
        &self,
    ) -> Option<gpui::Entity<InputState>> {
        self.agent_files
            .as_ref()?
            .inline_input
            .as_ref()
            .map(|input| input.input.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_notice_for_test(
        &self,
    ) -> Option<crate::i18n::Message> {
        self.agent_files.as_ref()?.notice
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_missing_names_for_test(&self) -> Vec<String> {
        self.agent_files
            .as_ref()
            .map(|runtime| {
                runtime
                    .missing_roots()
                    .map(|root| root.display_name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_missing_expanded_for_test(&self) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.missing_expanded)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_scan_failed_for_test(&self) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.scan_failed())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_roots_error_for_test(&self) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.roots_error().is_some())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_expanded_for_test(
        &self,
        root_id: AgentRootId,
    ) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.expanded(root_id))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_selected_text_for_test(
        &self,
    ) -> Option<String> {
        let runtime = self.agent_files.as_ref()?;
        let path = runtime.selected()?;
        let root = runtime.root_for_path(path)?;
        Some(
            persistent_path(&root.path, path)
                .map(|relative| relative.as_str().to_owned())
                .unwrap_or_default(),
        )
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_selected_path_for_test(
        &self,
    ) -> Option<CanonicalPath> {
        self.agent_files
            .as_ref()
            .and_then(|runtime| runtime.selected.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_row_visible_for_test(
        &self,
        name: &str,
    ) -> bool {
        self.agent_files.as_ref().is_some_and(|runtime| {
            runtime
                .roots
                .iter()
                .any(|root| root.tree.visible_rows().iter().any(|row| row.name == name))
        })
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_scroll_handle_for_test(
        &self,
    ) -> Option<ScrollHandle> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.scroll_handle.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_multi_selection_is_empty_for_test(
        &self,
    ) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.multi_selection.is_empty())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_multi_selection_for_test(
        &self,
    ) -> Vec<CanonicalPath> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.multi_selection.iter().cloned().collect())
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_root_ids_for_test(&self) -> Vec<AgentRootId> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.roots.iter().map(|root| root.root_id).collect())
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(in crate::app_shell::app_root) fn agent_files_set_multi_selection_for_test(
        &mut self,
        path: CanonicalPath,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.multi_selection.insert(path);
        }
    }

    pub(in crate::app_shell::app_root) fn agent_files_visible_paths_for_test(
        &self,
    ) -> Vec<CanonicalPath> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.visible_paths())
            .unwrap_or_default()
    }

    pub(in crate::app_shell::app_root) fn agent_files_path_status_for_test(
        &self,
        root_id: AgentRootId,
        path: &CanonicalPath,
    ) -> Option<DirectoryStatus> {
        let runtime = self.agent_files.as_ref()?;
        let root = runtime.root_for_id(root_id)?;
        Some(root.tree.directory_status(path))
    }

    pub(in crate::app_shell::app_root) fn agent_files_root_error_for_test(
        &self,
        root_id: AgentRootId,
    ) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.root_has_error(root_id))
    }

    pub(in crate::app_shell::app_root) fn agent_files_truncated_for_test(&self) -> bool {
        self.agent_files
            .as_ref()
            .is_some_and(|runtime| runtime.truncated())
    }

    pub(in crate::app_shell::app_root) fn agent_files_mark_truncated_for_test(
        &mut self,
        root_id: AgentRootId,
        truncated: bool,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            if truncated {
                runtime.truncated_roots.insert(root_id);
            } else {
                runtime.truncated_roots.remove(&root_id);
            }
        }
    }

    pub(in crate::app_shell::app_root) fn agent_files_prime_pending_for_test(
        &mut self,
        root_id: AgentRootId,
        path: &CanonicalPath,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            let Some(index) = runtime
                .roots
                .iter()
                .position(|root| root.root_id == root_id)
            else {
                return;
            };
            if let Ok(Some(request)) = runtime.roots[index].tree.expand(path) {
                runtime.pending_reads.push_back((root_id, request));
            }
        }
    }

    pub(in crate::app_shell::app_root) fn agent_files_restore_pending_with_multi_for_test(
        &mut self,
        root_id: AgentRootId,
        relative: &str,
        multi: &[CanonicalPath],
    ) {
        let ready = {
            let Some(runtime) = &mut self.agent_files else {
                return;
            };
            let Some(identity) = runtime
                .root_for_id(root_id)
                .and_then(|root| root.identity())
            else {
                return;
            };
            let relative = slterm_sidebar::SideViewPath::new(relative.to_owned()).ok();
            runtime.restoring_row = Some((identity, relative));
            runtime.multi_selection = multi.iter().cloned().collect();
            runtime.selected = multi.last().cloned();
            runtime.retained_current_row = None;
            true
        };
        if ready {
            self.agent_files_restore_pending();
        }
    }
}
