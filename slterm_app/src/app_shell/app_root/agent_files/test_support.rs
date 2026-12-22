//! AgentFiles 测试访问器；仅在 gpui-test-support 测试构建启用。

use slterm_path::CanonicalPath;
use slterm_settings::AgentRootId;

use super::super::explorer::persistent_path;
use super::super::side_view::SideView;
use super::InputState;

impl SideView {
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
    pub(in crate::app_shell::app_root) fn agent_files_root_ids_for_test(&self) -> Vec<AgentRootId> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.roots.iter().map(|root| root.root_id).collect())
            .unwrap_or_default()
    }

    pub(in crate::app_shell::app_root) fn agent_files_visible_paths_for_test(
        &self,
    ) -> Vec<CanonicalPath> {
        self.agent_files
            .as_ref()
            .map(|runtime| runtime.visible_paths())
            .unwrap_or_default()
    }
}
