//! 恢复占位替换内容构造与提交：不修改其他面板。

use super::*;

impl AppRoot {
    /// 构造恢复占位对应的真实内容；Diff 必须已有有效持久固定绑定。
    pub(super) fn build_recovery_content(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: DocumentId,
        paged: Option<&std::sync::Arc<crate::app_shell::paged_document::PagedDocument>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        if matches!(&view, ViewKey::Diff { .. }) {
            let valid_binding = self
                .side_view_persistence
                .editor_view_states()
                .diff_state(&view)
                .and_then(|state| state.binding().ok())
                .is_some();
            if !valid_binding {
                return Err(AppRootError::MissingPanel);
            }
            let target = DocumentPanelTarget {
                project_id,
                view,
                focus: false,
                activate_project: false,
            };
            self.build_diff_content(&target, document_id, None, window, cx)
        } else {
            self.build_external_content(project_id, view, document_id, paged, window, cx)
        }
    }

    /// 提交已构造并已登记焦点的占位替换内容；不修改其他项。
    pub(super) fn commit_recovery_content(
        &mut self,
        project_id: ProjectId,
        panel_id: PanelId,
        content: PanelContent,
        registration: super::super::focus_manager::FocusRegistration,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let project = self
            .projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let is_diff = project.read(cx).panels.get(&panel_id).is_some_and(|panel| {
            matches!(&panel.content, PanelContent::Recovery(_))
                && matches!(&panel.view_key, ViewKey::Diff { .. })
        });
        project.update(cx, |project, _| {
            let panel = project
                .panels
                .get_mut(&panel_id)
                .expect("恢复占位面板必须存活到替换");
            panel.replace_content(content);
        });
        if let Some(previous) = self.panel_focus.insert(panel_id, registration) {
            let _ = self.focus_manager.unregister(previous.token());
        }
        if is_diff && let Ok(view) = self.diff_view(panel_id, cx) {
            let owner = super::super::task_service::ViewTaskOwner::Panel(panel_id);
            if let Some(ticket) = self.tasks.request_view_refresh(owner) {
                self.schedule_diff_head(panel_id, view, ticket, false, cx);
            }
        }
        self.panel_subscriptions.remove(&panel_id);
        Ok(())
    }

    /// 非文档布局视图恢复失败时的占位面板：保持布局与 PanelHost 闭合。
    pub(in crate::app_shell::app_root) fn restore_failed_panel(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let project = self
            .projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let panel_id = self.panel_ids.allocate()?;
        let parent = self.project_focus_token(project_id, cx)?;
        let recovery = cx.new(|cx| {
            super::super::document_recovery::DocumentRecoveryView::new(
                super::super::document_recovery::DocumentRecoveryKind::PanelUnavailable,
                cx,
            )
        });
        let focus_handle = recovery.read(cx).focus_handle.clone();
        let visible = self.snapshot.registry().active() == Some(project_id);
        let focus =
            self.focus_manager
                .register(&focus_handle, parent, Some(project_id), visible)?;
        project.update(cx, |project, _| {
            project.panels.insert(
                panel_id,
                PanelHost::new(panel_id, view, PanelContent::Recovery(recovery)),
            );
        });
        self.panel_focus.insert(panel_id, focus);
        Ok(panel_id)
    }

    pub(in crate::app_shell::app_root) fn restore_recovery_panel(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: DocumentId,
        kind: super::super::document_recovery::DocumentRecoveryKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let project = self
            .projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let panel_id = self.panel_ids.allocate()?;
        let parent = self.project_focus_token(project_id, cx)?;
        let recovery =
            cx.new(|cx| super::super::document_recovery::DocumentRecoveryView::new(kind, cx));
        let event_view = view.clone();
        let subscription = cx.subscribe_in(&recovery, window, move |root, _, event, window, cx| {
            if matches!(
                event,
                super::super::document_recovery::DocumentRecoveryEvent::Reauthorize
            ) && super::super::panel_render_guard::guard_panel_callback("recovery_event", || {
                root.start_document_reauthorization(
                    project_id,
                    event_view.clone(),
                    document_id,
                    window,
                    cx,
                );
            })
            .is_none()
            {
                super::super::events::notify_panel_callback_failed(cx);
            }
        });
        let visible = self.snapshot.registry().active() == Some(project_id);
        let focus = self.focus_manager.register(
            &recovery.read(cx).focus_handle,
            parent,
            Some(project_id),
            visible,
        )?;
        project.update(cx, |project, _| {
            project.panels.insert(
                panel_id,
                PanelHost::new(panel_id, view, PanelContent::Recovery(recovery)),
            );
        });
        self.panel_focus.insert(panel_id, focus);
        self.panel_subscriptions.insert(panel_id, subscription);
        Ok(panel_id)
    }
}
