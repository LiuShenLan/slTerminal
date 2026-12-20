//! 交互式打开的后台读取占位：先显示页签/面板加载态，读取完成后原位替换。

use gpui::{Context, Window};
use slterm_workspace::{PanelId, ProjectId};

use slterm_workspace::ProjectRegistryError;

use super::super::AppRoot;
use super::super::commands::AppRootError;
use super::{DocumentOpenRequest, ResolvedDocument};

impl AppRoot {
    /// 交互式打开先建页签/面板读取占位；handover 与不可见项目跳过。
    pub(super) fn install_opening_placeholder(
        &mut self,
        request: &mut DocumentOpenRequest,
        resolved: &ResolvedDocument,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if request.completion.is_some() || !self.opening_placeholders.is_empty() {
            return Ok(());
        }
        // 已有恢复占位（无会话的既有 Document）：真实安装路径原位替换，不另建占位。
        if request.preferred_document_id.is_some() {
            return Ok(());
        }
        let project_id = request.project_id;
        if !request.activate_on_open && self.snapshot.registry().active() != Some(project_id) {
            return Ok(());
        }
        let project = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        if project.root() != &request.project_root {
            return Ok(());
        }
        // 同位置已有面板（已打开或恢复占位）由真实安装路径复用，不另建占位。
        let target_group = match request.target_group {
            Some(group) => group,
            None => match self.focused_group(project_id, cx)? {
                Some(group) => group,
                None => return Ok(()),
            },
        };
        let location = resolved.location().clone();
        let document_id = slterm_document::DocumentId::from_uuid(uuid::Uuid::now_v7())
            .expect("系统生成的 DocumentId 必须为 v7");
        let mut candidate = self.snapshot.clone();
        if request.activate_on_open && self.snapshot.registry().active() != Some(project_id) {
            candidate.edit_registry(|registry| registry.activate_project(project_id))?;
        }
        let (candidate, view) =
            candidate.with_opened_document(project_id, target_group, document_id, location)?;
        if self.panel_for_view(project_id, &view, cx).is_ok() {
            return Ok(());
        }
        let panel_id = self.restore_recovery_panel(
            project_id,
            view.clone(),
            document_id,
            super::super::document_recovery::DocumentRecoveryKind::Loading,
            window,
            cx,
        )?;
        self.commit_project_snapshot(candidate, cx);
        if request.activate_on_open {
            self.restore_project_panels(project_id, window, cx);
        }
        self.sync_project_visibility(cx);
        request.preferred_document_id = Some(document_id);
        self.opening_placeholders
            .insert(document_id, (project_id, panel_id, view));
        Ok(())
    }

    /// 清理读取占位：移除面板、焦点、订阅与该视图的布局/记录。
    pub(super) fn discard_opening_placeholder(
        &mut self,
        project_id: ProjectId,
        panel_id: PanelId,
        view: slterm_workspace::ViewKey,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(project) = self.projects.get(&project_id).cloned() {
            project.update(cx, |project, _| {
                project.panels.remove(&panel_id);
            });
        }
        if let Some(registration) = self.panel_focus.remove(&panel_id) {
            let _ = self.focus_manager.unregister(registration.token());
        }
        self.panel_subscriptions.remove(&panel_id);
        match self.snapshot.without_views(std::slice::from_ref(&view)) {
            Ok((candidate, _)) => self.commit_project_snapshot(candidate, cx),
            Err(error) => log::debug!("打开占位快照清理跳过: {error}"),
        }
        self.sync_project_visibility(cx);
        cx.notify();
    }
}
