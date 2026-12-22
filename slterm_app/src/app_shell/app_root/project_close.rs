//! 项目移除：保存决定先结算，再以单一原子事务移除项目并清理视图状态。

use std::collections::BTreeMap;

use gpui::{AnyWindowHandle, App, Context, Entity, Window};
use slterm_document::DocumentId;
use slterm_workspace::{CloseDecision, DocumentCloseEntry, ProjectId, SideViewId, ViewKey};

use super::commands::AppRootError;
use super::project_view::ProjectView;
use super::side_view::workspace_view_state_registry;
use super::task_service::TaskId;
use super::{
    AppRoot,
    close_failure::{CloseFailureStage, CloseOperationPhase},
};
use crate::persistence::project::ProjectStoreError;

pub(super) struct LocalProjectClose {
    pub(super) project: Entity<ProjectView>,
    /// 关闭中的项目根：同根打开需识别未完成关闭事实。
    pub(super) root: slterm_path::CanonicalPath,
    pub(super) window: AnyWindowHandle,
    pub(super) phase: CloseOperationPhase,
    decisions: BTreeMap<DocumentId, CloseDecision>,
    pub(super) document_close: Vec<DocumentCloseEntry>,
}

impl AppRoot {
    /// 交互移除先进入二次确认面；确认后才处置脏正文与 Hooks 草稿。
    pub(crate) fn remove_project(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.nav_remove_confirm.is_some() {
            return Ok(());
        }
        // 已有失败关闭：同一入口是显式重试，不再重复确认。
        if self.project_closes.contains_key(&id) {
            return self.remove_project_confirmed(id, window, cx);
        }
        if self.snapshot.registry().project(id).is_none() {
            return Err(AppRootError::MissingPanel);
        }
        let focus_handle = cx.focus_handle();
        let registration =
            self.focus_manager
                .register_workspace_modal(&focus_handle, window, cx)?;
        self.nav_remove_confirm = Some(super::NavRemoveConfirm {
            project_id: id,
            focus_handle,
            registration,
        });
        cx.notify();
        Ok(())
    }

    /// 已确认移除：统一决定面处置脏正文与 Hooks 草稿后进入关闭链。
    pub(super) fn remove_project_confirmed(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let project_views = self
            .snapshot
            .registry()
            .project(id)
            .map(|project| project.layout().view_keys())
            .unwrap_or_default();
        let dirty_documents = self.dirty_documents_for_views(&project_views)?;
        let hooks_dirty = self.hook_drafts.project_has_drafts(id);
        if !dirty_documents.is_empty() || hooks_dirty {
            return self.open_close_decision(
                super::close_decision::CloseDecisionScope::Project { project_id: id },
                dirty_documents,
                Vec::new(),
                hooks_dirty,
                window,
                cx,
            );
        }
        self.remove_project_with_decisions(id, Default::default(), false, window, cx)
    }

    /// 带显式 Document 处置的项目移除；保存阶段先于删除提交。
    pub(super) fn remove_project_with_decisions(
        &mut self,
        id: ProjectId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        allow_hooks_discard: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.remove_project_gated(
            id,
            document_decisions,
            allow_hooks_discard,
            false,
            window,
            cx,
        )
    }

    /// 用户已确认运行中终端后的项目移除续链入口。
    pub(super) fn remove_project_after_running_confirm(
        &mut self,
        id: ProjectId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        allow_hooks_discard: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.remove_project_gated(
            id,
            document_decisions,
            allow_hooks_discard,
            true,
            window,
            cx,
        )
    }

    fn remove_project_gated(
        &mut self,
        id: ProjectId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        allow_hooks_discard: bool,
        running_confirmed: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        if let Some(close) = self.project_closes.get(&id) {
            return match close.phase {
                CloseOperationPhase::Saving | CloseOperationPhase::Committing => {
                    Err(AppRootError::ProjectCloseRunning)
                }
                CloseOperationPhase::Failed(_) => {
                    self.retry_project_close(id, &document_decisions, window, cx)
                }
            };
        }
        if self.hook_drafts.project_has_drafts(id) && !allow_hooks_discard {
            return Err(AppRootError::HooksDraftPending);
        }
        let other_project_close_in_flight = self
            .project_closes
            .iter()
            .any(|(other, close)| *other != id && close.phase.is_in_flight());
        if other_project_close_in_flight
            || self
                .terminal_closes
                .values()
                .any(|close| close.record.project_id() == id)
            || self
                .terminal_close_batches
                .values()
                .any(|close| close.project_id == id)
        {
            return Err(AppRootError::ProjectCloseRunning);
        }
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        if self.project_writer.is_none() {
            return Err(AppRootError::WorkspaceEpochUnavailable);
        }
        let project = self
            .projects
            .get(&id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        if self.snapshot.registry().active() == Some(id) {
            self.focus_manager.ensure_activation_allowed()?;
        }
        self.sync_focus(window, cx);
        if !running_confirmed {
            let busy = self.busy_terminals_in_project(id, cx);
            if !busy.is_empty() {
                return self.open_terminal_close_confirm(
                    busy,
                    super::TerminalCloseResume::Project {
                        project_id: id,
                        document_decisions,
                        allow_hooks_discard,
                    },
                    window,
                    cx,
                );
            }
        }
        let project_root = self
            .snapshot
            .registry()
            .project(id)
            .map(|project| project.root().clone())
            .ok_or(AppRootError::MissingPanel)?;
        let project_views = self
            .snapshot
            .registry()
            .project(id)
            .map(|project| project.layout().view_keys())
            .unwrap_or_default();
        let entries =
            self.collect_document_close_with_autosave(&project_views, &document_decisions, cx)?;
        let _ = self.snapshot.without_project(id)?;
        let has_save = entries
            .iter()
            .any(|entry| entry.decision == CloseDecision::Save);
        self.project_closes.insert(
            id,
            LocalProjectClose {
                project,
                root: project_root,
                window: window.window_handle(),
                phase: if has_save {
                    CloseOperationPhase::Saving
                } else {
                    CloseOperationPhase::Committing
                },
                decisions: document_decisions,
                document_close: entries,
            },
        );
        if has_save {
            self.start_project_save(id, cx);
            return Ok(());
        }
        let window_handle = self
            .project_closes
            .get(&id)
            .map(|close| close.window)
            .ok_or(AppRootError::MissingPanel)?;
        self.start_project_commit(id, window_handle, cx)
    }

    fn retry_project_close(
        &mut self,
        id: ProjectId,
        document_decisions: &BTreeMap<DocumentId, CloseDecision>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.project_closes.get(&id) else {
            return Err(AppRootError::MissingPanel);
        };
        if close.phase.is_in_flight() {
            return Err(AppRootError::ProjectCloseRunning);
        }
        if close.phase.failure_stage().is_none() {
            return Err(AppRootError::ProjectCloseState);
        }
        let closing = self
            .snapshot
            .registry()
            .project(id)
            .map(|project| project.layout().view_keys())
            .unwrap_or_default();
        let mut decisions = close.decisions.clone();
        decisions.extend(document_decisions.iter().map(|(key, value)| (*key, *value)));
        let entries = match self.collect_document_close_with_autosave(&closing, &decisions, cx) {
            Ok(entries) => entries,
            Err(slterm_workspace::DocumentCloseError::MissingDecision(_)) => {
                let dirty_documents = self.dirty_documents_for_views(&closing)?;
                let hooks_dirty = self.hook_drafts.project_has_drafts(id);
                self.open_close_decision(
                    super::close_decision::CloseDecisionScope::Project { project_id: id },
                    dirty_documents,
                    Vec::new(),
                    hooks_dirty,
                    window,
                    cx,
                )?;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let has_save = entries
            .iter()
            .any(|entry| entry.decision == CloseDecision::Save);
        let Some(close) = self.project_closes.get_mut(&id) else {
            return Err(AppRootError::MissingPanel);
        };
        let window_handle = close.window;
        close.decisions = decisions;
        close.document_close = entries;
        close.phase = if has_save {
            CloseOperationPhase::Saving
        } else {
            CloseOperationPhase::Committing
        };
        if has_save {
            self.start_project_save(id, cx);
            Ok(())
        } else {
            self.start_project_commit(id, window_handle, cx)
        }
    }

    fn start_project_save(&mut self, id: ProjectId, cx: &mut Context<'_, Self>) {
        let task_id = TaskId::ProjectClose(id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let Some(close) = self.project_closes.get(&id) else {
            return;
        };
        if close.phase != CloseOperationPhase::Saving {
            return;
        }
        let grants = self.document_close_grants(&close.document_close);
        let prepared = crate::app_shell::document_close::prepare_document_save_stage(
            &mut self.documents,
            &close.document_close,
            &grants,
            crate::app_shell::authorization::current_generation(),
        );
        let pending = prepared
            .requests
            .iter()
            .map(|request| (request.document_id(), request.save_generation()))
            .collect::<Vec<_>>();
        let executor = cx.background_executor().clone();
        let task_cx = &mut *cx;
        let registration = self.tasks.register_with_new(task_id, move || {
            let save = executor.spawn(async move {
                let writes = crate::app_shell::document_close::execute_document_save_writes(
                    prepared.requests,
                    &grants,
                    crate::app_shell::authorization::current_generation(),
                );
                (prepared.failures, writes)
            });
            task_cx.spawn(async move |this, cx| {
                let (failures, writes) = save.await;
                let _ = this.update(cx, |root, cx| {
                    root.finish_project_save(id, failures, writes, cx);
                });
            })
        });
        if registration.is_err() {
            for (document_id, generation) in pending {
                let _ = self.documents.fail_save(document_id, generation);
            }
            if let Some(close) = self.project_closes.get_mut(&id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::Save);
            }
            log::warn!("project close save task registration failed");
            cx.notify();
        }
    }

    fn finish_project_save(
        &mut self,
        id: ProjectId,
        failures: Vec<crate::app_shell::document_close::DocumentSaveFailure>,
        writes: Vec<crate::app_shell::document_close::DocumentSaveWriteOutcome>,
        cx: &mut Context<'_, Self>,
    ) {
        let entries = self
            .project_closes
            .get(&id)
            .map(|close| close.document_close.clone());
        let result = crate::app_shell::document_close::complete_document_save_stage(
            &mut self.documents,
            failures,
            writes,
        )
        .and_then(|()| {
            entries.as_ref().map_or(Ok(()), |entries| {
                crate::app_shell::document_close::validate_document_close_generations(
                    &self.documents,
                    entries,
                )
            })
        });
        if let Some(entries) = &entries {
            self.sync_snapshots_for_documents(entries);
        }
        let Some(close) = self.project_closes.get(&id) else {
            self.reconcile_document_registry(cx);
            return;
        };
        if close.phase != CloseOperationPhase::Saving {
            return;
        }
        self.tasks.complete(TaskId::ProjectClose(id));
        if let Err(failures) = result {
            if let Some(close) = self.project_closes.get_mut(&id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::Save);
            }
            log::warn!("项目移除前的 Document 保存失败: {} 项", failures.len());
            super::events::notify_document_save_error(
                &crate::text_document::SaveError::Io(std::io::Error::other(
                    "项目移除前的文档保存失败",
                )),
                cx,
            );
            cx.notify();
            return;
        }
        let window_handle = close.window;
        if let Some(close) = self.project_closes.get_mut(&id) {
            close.phase = CloseOperationPhase::Committing;
        }
        if let Err(error) = self.start_project_commit(id, window_handle, cx) {
            log::warn!("项目移除提交无法开始: {error}");
        }
        cx.notify();
    }

    fn start_project_commit(
        &mut self,
        id: ProjectId,
        window: AnyWindowHandle,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.project_closes.get(&id) else {
            return Err(AppRootError::MissingPanel);
        };
        if close.phase != CloseOperationPhase::Committing {
            return Ok(());
        }
        let writer = self
            .project_writer
            .clone()
            .ok_or(AppRootError::WorkspaceEpochUnavailable)?;
        let candidate = match self.snapshot.without_project(id) {
            Ok((candidate, _)) => candidate,
            Err(error) => {
                log::warn!("project close candidate build failed: {error}");
                if let Some(close) = self.project_closes.get_mut(&id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                return Err(error.into());
            }
        };
        let response =
            match writer.commit_project_removal(&candidate, id, workspace_view_state_registry()) {
                Ok(response) => response,
                Err(error) => {
                    log::warn!("project close commit request failed: {error}");
                    if let Some(close) = self.project_closes.get_mut(&id) {
                        close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                    }
                    self.resume_deferred_project_snapshot();
                    super::events::notify_workspace_write_failed(cx);
                    return Ok(());
                }
            };
        let executor = cx.background_executor().clone();
        let registration = self
            .tasks
            .register_with_new(TaskId::ProjectClose(id), move || {
                let commit = executor.spawn(async move { response.recv() });
                cx.spawn(async move |this, cx| {
                    let result = commit.await;
                    let completion = this.clone();
                    let updated = window.downcast::<gpui_component::Root>().map(|window| {
                        window.update(cx, |_, window, cx| {
                            completion.update(cx, |root, cx| {
                                root.finish_project_commit(id, result, window, cx);
                            })
                        })
                    });
                    if !matches!(updated, Some(Ok(Ok(())))) {
                        let _ = this.update(cx, |root, _cx| {
                            root.fail_project_commit(id);
                        });
                    }
                })
            });
        if registration.is_err() {
            if let Some(close) = self.project_closes.get_mut(&id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
            }
            self.resume_deferred_project_snapshot();
            return Err(AppRootError::ProjectCloseState);
        }
        Ok(())
    }

    fn finish_project_commit(
        &mut self,
        id: ProjectId,
        result: Result<Result<(), ProjectStoreError>, std::sync::mpsc::RecvError>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.project_closes.get(&id) else {
            return;
        };
        if close.phase != CloseOperationPhase::Committing {
            return;
        }
        self.tasks.complete(TaskId::ProjectClose(id));
        match result {
            Ok(Ok(())) => {
                self.complete_project_removal_success(id, window, cx);
                cx.notify();
            }
            Ok(Err(error)) => {
                if let Some(close) = self.project_closes.get_mut(&id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("project close atomic commit failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                if let Some(close) = self.project_closes.get_mut(&id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("project close atomic commit receipt disconnected");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
        }
    }

    fn fail_project_commit(&mut self, id: ProjectId) {
        if let Some(close) = self.project_closes.get_mut(&id)
            && close.phase == CloseOperationPhase::Committing
        {
            close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
        }
        self.resume_deferred_project_snapshot();
    }

    fn complete_project_removal_success(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.project_closes.remove(&id) else {
            return;
        };
        let candidate = match self.snapshot.without_project(id) {
            Ok((candidate, _)) => candidate,
            Err(error) => {
                log::warn!("project close memory snapshot reconcile failed: {error}");
                self.snapshot.clone()
            }
        };
        let was_active = self.snapshot.registry().active() == Some(id);
        let next_active = candidate.registry().active();
        let panel_ids = close
            .project
            .read(cx)
            .panels
            .keys()
            .copied()
            .collect::<Vec<_>>();
        let terminal_ids = close
            .project
            .read(cx)
            .panels
            .values()
            .filter_map(|panel| match &panel.view_key {
                ViewKey::Terminal { terminal_id, .. } => Some(*terminal_id),
                _ => None,
            })
            .collect::<Vec<_>>();
        self.delete_document_snapshots(
            close.document_close.iter().map(|entry| entry.document_id),
            &candidate,
        );
        self.side_view_persistence
            .editor_view_states()
            .remove_project(id);
        for side_view_id in [
            SideViewId::Nav,
            SideViewId::Explorer,
            SideViewId::AgentHistory,
        ] {
            if let Some(view) = self.side_views.instance(side_view_id).cloned() {
                view.update(cx, |view, cx| {
                    view.remove_project(id);
                    cx.notify();
                });
            }
        }
        // 项目已从快照移除：授权代次推进，旧计划与在途保存不得继续生效。
        self.advance_authorization_generation();
        for panel in panel_ids {
            self.discard_panel_hooks_for_close(panel, cx);
        }
        self.discard_project_hooks_drafts_for_close(id, cx);
        self.commit_project_snapshot(candidate, cx);
        if was_active && let Some(next_active) = next_active {
            self.restore_project_panels(next_active, window, cx);
        }
        self.detach_closing_project(id, close.project, was_active, next_active, window, cx);
        self.retire_terminal_workers(terminal_ids, TaskId::ProjectClose(id), cx);
        cx.notify();
    }

    fn detach_closing_project(
        &mut self,
        id: ProjectId,
        project: Entity<ProjectView>,
        was_active: bool,
        next_active: Option<ProjectId>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let panel_ids = project.read(cx).panels.keys().copied().collect::<Vec<_>>();
        self.projects.remove(&id);
        if was_active {
            self.focus_manager.restore_active_project(next_active);
            self.sync_focus_visibility(next_active, cx);
            let mut candidates = next_active
                .and_then(|active| self.project_default_focus(active, cx).ok())
                .into_iter()
                .collect::<Vec<_>>();
            candidates.push(self.focus_manager.workspace_token());
            if let Err(error) = self.focus_manager.restore_focus(&candidates, window, cx) {
                log::warn!("project close focus restoration failed: {error:?}");
                window.blur();
                self.focus_manager.sync_window_focus(window, cx);
            }
        }
        for panel_id in panel_ids {
            self.tasks.cancel(TaskId::DiffHead(panel_id));
            self.remove_editor_git(panel_id);
            self.tasks
                .remove_view_refresh(super::task_service::ViewTaskOwner::Panel(panel_id));
            self.forget_panel_runtime(panel_id, cx);
            if let Some(registration) = self.panel_focus.remove(&panel_id)
                && let Err(error) = self.focus_manager.unregister(registration.token())
            {
                log::warn!("project panel focus unregister failed: {error:?}");
                let _ = self.focus_manager.set_visible(registration.token(), false);
            }
            self.panel_subscriptions.remove(&panel_id);
        }
        let focus_registration = project.update(cx, |project, _| project.focus_registration.take());
        if let Some(registration) = focus_registration
            && let Err(error) = self.focus_manager.unregister(registration.token())
        {
            log::warn!("project focus unregister failed: {error:?}");
            let _ = self.focus_manager.set_visible(registration.token(), false);
        }
        self.sync_project_visibility(cx);
    }
}
