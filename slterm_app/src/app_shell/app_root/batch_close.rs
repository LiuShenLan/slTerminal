//! 组内批量关闭：保存决定先结算，再一次快照提交成功后统一回收面板与 PTY。

use std::collections::BTreeMap;

use gpui::{AnyWindowHandle, App, Context, Window};
use slterm_document::DocumentId;
use slterm_workspace::{
    CloseDecision, DocumentCloseEntry, PanelGroupId, PanelId, ProjectId, ProjectRegistryError,
    ProjectSnapshotError, TerminalId, TerminalRecord, ViewKey,
};
use uuid::Uuid;

use super::AppRoot;
use super::close_failure::{CloseFailureStage, CloseOperationPhase};
use super::commands::AppRootError;
use super::task_service::TaskId;

/// 组内关闭目标：模式与组身份共同决定关闭集合。
#[derive(Clone, Copy)]
pub(super) struct GroupCloseTarget {
    pub(super) group_id: PanelGroupId,
    pub(super) mode: GroupCloseMode,
}

pub(super) struct BatchTerminalMember {
    pub(super) record: TerminalRecord,
}

/// 一个组内关闭操作固定持有视图集合；失败后保留现场供显式重试。
pub(super) struct LocalTerminalBatchClose {
    pub(super) project_id: ProjectId,
    pub(super) group_id: PanelGroupId,
    decision_scope: super::close_decision::CloseDecisionScope,
    pub(super) members: BTreeMap<TerminalId, BatchTerminalMember>,
    pub(super) panels: Vec<(ViewKey, PanelId)>,
    pub(super) window: AnyWindowHandle,
    pub(super) phase: CloseOperationPhase,
    pub(super) initiation_sequence: u64,
    decisions: BTreeMap<DocumentId, CloseDecision>,
    pub(super) document_close: Vec<DocumentCloseEntry>,
}

#[derive(Clone, Copy)]
pub(super) enum GroupCloseMode {
    Others,
    All,
}

struct ViewsClosePlan {
    project_id: ProjectId,
    group_id: PanelGroupId,
    closing: Vec<ViewKey>,
    decision_scope: super::close_decision::CloseDecisionScope,
}

struct ClosedBatchCleanup {
    panel_ids: Vec<PanelId>,
    terminal_ids: Vec<TerminalId>,
}

impl AppRoot {
    pub(super) fn close_other_views_from_request(
        &mut self,
        group_id: PanelGroupId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_group_from_request(
            GroupCloseTarget {
                group_id,
                mode: GroupCloseMode::Others,
            },
            document_decisions,
            false,
            window,
            cx,
        )
    }

    pub(super) fn close_all_views_from_request(
        &mut self,
        group_id: PanelGroupId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_group_from_request(
            GroupCloseTarget {
                group_id,
                mode: GroupCloseMode::All,
            },
            document_decisions,
            false,
            window,
            cx,
        )
    }

    pub(super) fn close_group_from_request(
        &mut self,
        target: GroupCloseTarget,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_group_gated(target, document_decisions, hooks_decided, false, window, cx)
    }

    /// 用户已确认运行中终端后的续链入口；决定与 Hooks 状态原样带回。
    pub(super) fn close_group_after_running_confirm(
        &mut self,
        target: GroupCloseTarget,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_group_gated(target, document_decisions, hooks_decided, true, window, cx)
    }

    fn close_group_gated(
        &mut self,
        target: GroupCloseTarget,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        running_confirmed: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let GroupCloseTarget { group_id, mode } = target;
        self.ensure_not_closing()?;
        if let Some(terminal_id) = self.oldest_unresolved_terminal_close_failure() {
            if let Some(batch_id) = self.terminal_close_batch_members.get(&terminal_id).copied() {
                return self
                    .retry_batch_close(batch_id, &document_decisions, window, cx)
                    .map(|_| ());
            }
            return self.close_terminal(terminal_id, window, cx).map(|_| ());
        }
        if let Some(batch_id) = self.batch_for_group(group_id) {
            return self
                .retry_batch_close(batch_id, &document_decisions, window, cx)
                .map(|_| ());
        }
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.sync_focus(window, cx);
        let project_id = self.active_project()?;
        let project = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let group = project
            .layout()
            .group(group_id)
            .ok_or(slterm_workspace::LayoutError::GroupNotFound)?;
        let active = group.active().clone();
        let closing = group
            .views()
            .iter()
            .filter(|view| match mode {
                GroupCloseMode::Others => *view != &active,
                GroupCloseMode::All => true,
            })
            .cloned()
            .collect::<Vec<_>>();
        if closing.is_empty() {
            return Ok(());
        }
        if matches!(mode, GroupCloseMode::Others) {
            self.panel_for_view(project_id, &active, cx)?;
        }
        if document_decisions.is_empty() && !hooks_decided {
            let dirty_documents = self.dirty_documents_for_views(&closing)?;
            let mut hooks_panels = Vec::new();
            for view in &closing {
                if let Ok(panel) = self.panel_for_view(project_id, view, cx) {
                    hooks_panels.push(panel);
                }
            }
            let hooks_panels = self.dirty_hooks_panels(hooks_panels);
            if !dirty_documents.is_empty() || !hooks_panels.is_empty() {
                let others_only = matches!(mode, GroupCloseMode::Others);
                self.open_close_decision(
                    super::close_decision::CloseDecisionScope::Group {
                        group_id,
                        others_only,
                    },
                    dirty_documents,
                    hooks_panels.clone(),
                    !hooks_panels.is_empty(),
                    window,
                    cx,
                )?;
                return Ok(());
            }
        }
        if !running_confirmed {
            let busy = self.busy_terminals_for_views(&closing, cx);
            if !busy.is_empty() {
                return self.open_terminal_close_confirm(
                    busy,
                    super::TerminalCloseResume::Group {
                        group_id,
                        mode,
                        document_decisions,
                        hooks_decided,
                    },
                    window,
                    cx,
                );
            }
        }
        self.begin_views_close(
            ViewsClosePlan {
                project_id,
                group_id,
                closing,
                decision_scope: super::close_decision::CloseDecisionScope::Group {
                    group_id,
                    others_only: matches!(mode, GroupCloseMode::Others),
                },
            },
            document_decisions,
            hooks_decided,
            window,
            cx,
        )
    }

    /// 单视图关闭入口：只关闭给定视图，复用同一批量关闭链与重试语义。
    pub(super) fn close_view_from_request(
        &mut self,
        view: ViewKey,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_view_gated(view, document_decisions, hooks_decided, false, window, cx)
    }

    pub(super) fn close_view_after_running_confirm(
        &mut self,
        view: ViewKey,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.close_view_gated(view, document_decisions, hooks_decided, true, window, cx)
    }

    fn close_view_gated(
        &mut self,
        view: ViewKey,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        running_confirmed: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        if let Some(terminal_id) = self.oldest_unresolved_terminal_close_failure() {
            if let Some(batch_id) = self.terminal_close_batch_members.get(&terminal_id).copied() {
                return self
                    .retry_batch_close(batch_id, &document_decisions, window, cx)
                    .map(|_| ());
            }
            return self.close_terminal(terminal_id, window, cx).map(|_| ());
        }
        if let Some(batch_id) = self.batch_for_view(&view) {
            return self
                .retry_batch_close(batch_id, &document_decisions, window, cx)
                .map(|_| ());
        }
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.sync_focus(window, cx);
        let project_id = self.active_project()?;
        if view.project_id() != Some(project_id) {
            return Err(AppRootError::ProjectNotActive);
        }
        let group_id = self.group_for_view(project_id, &view)?;
        if document_decisions.is_empty() && !hooks_decided {
            let dirty_documents = self.dirty_documents_for_views(std::slice::from_ref(&view))?;
            let hooks_panels = self
                .panel_for_view(project_id, &view, cx)
                .map(|panel| self.dirty_hooks_panels([panel]))
                .unwrap_or_default();
            if !dirty_documents.is_empty() || !hooks_panels.is_empty() {
                self.open_close_decision(
                    super::close_decision::CloseDecisionScope::View { view },
                    dirty_documents,
                    hooks_panels.clone(),
                    !hooks_panels.is_empty(),
                    window,
                    cx,
                )?;
                return Ok(());
            }
        }
        if !running_confirmed {
            let busy = self.busy_terminals_for_views(std::slice::from_ref(&view), cx);
            if !busy.is_empty() {
                return self.open_terminal_close_confirm(
                    busy,
                    super::TerminalCloseResume::View {
                        view,
                        document_decisions,
                        hooks_decided,
                    },
                    window,
                    cx,
                );
            }
        }
        self.begin_views_close(
            ViewsClosePlan {
                project_id,
                group_id,
                closing: vec![view.clone()],
                decision_scope: super::close_decision::CloseDecisionScope::View { view },
            },
            document_decisions,
            hooks_decided,
            window,
            cx,
        )
    }

    pub(super) fn group_for_view(
        &self,
        project_id: ProjectId,
        view: &ViewKey,
    ) -> Result<PanelGroupId, AppRootError> {
        let project = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        project
            .layout()
            .group_ids()
            .into_iter()
            .find(|group_id| {
                project
                    .layout()
                    .group(*group_id)
                    .is_some_and(|group| group.views().contains(view))
            })
            .ok_or(AppRootError::MissingPanel)
    }

    fn begin_views_close(
        &mut self,
        plan: ViewsClosePlan,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let ViewsClosePlan {
            project_id,
            group_id,
            closing,
            decision_scope,
        } = plan;
        if closing.is_empty() {
            return Ok(());
        }
        let mut panels = Vec::new();
        let mut members = BTreeMap::new();
        for view in &closing {
            let panel_id = self.panel_for_view(project_id, view, cx)?;
            panels.push((view.clone(), panel_id));
            if let ViewKey::Terminal { terminal_id, .. } = view {
                if self.terminal_closes.contains_key(terminal_id)
                    || self.terminal_close_batch_members.contains_key(terminal_id)
                {
                    return Err(AppRootError::TerminalCloseRunning);
                }
                let record = self
                    .snapshot
                    .terminal(*terminal_id)
                    .cloned()
                    .ok_or(ProjectSnapshotError::MissingTerminal(*terminal_id))?;
                let (terminal_panel, _terminal) = self
                    .terminal_panel(project_id, *terminal_id, cx)
                    .ok_or(AppRootError::MissingPanel)?;
                if terminal_panel != panel_id {
                    return Err(AppRootError::MissingPanel);
                }
                members.insert(*terminal_id, BatchTerminalMember { record });
            }
        }
        if !hooks_decided
            && panels.iter().any(|(_, panel)| {
                self.hook_drafts
                    .owner_has_dirty(crate::ai_hook::draft_host::HooksDraftOwner::Panel(*panel))
            })
        {
            super::events::notify_hooks_draft_close_pending(cx);
            return Err(AppRootError::HooksDraftPending);
        }
        let entries =
            self.collect_document_close_with_autosave(&closing, &document_decisions, cx)?;
        let _ = self.snapshot.without_views(&closing)?;
        let batch_id = Uuid::now_v7();
        let initiation_sequence = self.allocate_terminal_close_sequence()?;
        for terminal_id in members.keys() {
            self.terminal_close_batch_members
                .insert(*terminal_id, batch_id);
        }
        let has_save = entries
            .iter()
            .any(|entry| entry.decision == CloseDecision::Save);
        self.terminal_close_batches.insert(
            batch_id,
            LocalTerminalBatchClose {
                project_id,
                group_id,
                decision_scope,
                members,
                panels,
                window: window.window_handle(),
                phase: if has_save {
                    CloseOperationPhase::Saving
                } else {
                    CloseOperationPhase::Committing
                },
                initiation_sequence,
                decisions: document_decisions,
                document_close: entries,
            },
        );
        if has_save {
            self.start_batch_save(batch_id, cx);
            return Ok(());
        }
        if self.project_writer.is_some() {
            if let Err(error) = self.start_batch_commit(batch_id, cx) {
                log::warn!("batch close commit could not start: {error}");
                return Err(error);
            }
        } else {
            let cleanup = self.complete_batch_close_memory_cleanup(batch_id, window, cx);
            if let Some(cleanup) = cleanup {
                self.finish_batch_cleanup_panels(cleanup, batch_id, cx);
            }
        }
        Ok(())
    }

    fn batch_for_view(&self, view: &ViewKey) -> Option<Uuid> {
        self.terminal_close_batches
            .iter()
            .find(|(_, close)| close.panels.iter().any(|(candidate, _)| candidate == view))
            .map(|(id, _)| *id)
    }

    fn batch_for_group(&self, group_id: PanelGroupId) -> Option<Uuid> {
        self.terminal_close_batches
            .iter()
            .find(|(_, close)| close.group_id == group_id)
            .map(|(id, _)| *id)
    }

    /// 单终端入口遇到批量成员时只重试原批次，不生成第二条关闭链。
    pub(super) fn close_batch_member(
        &mut self,
        batch_id: Uuid,
        terminal_id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<TerminalRecord, AppRootError> {
        let record = self
            .terminal_close_batches
            .get(&batch_id)
            .and_then(|close| close.members.get(&terminal_id))
            .map(|member| member.record.clone())
            .ok_or(AppRootError::MissingPanel)?;
        self.retry_batch_close(batch_id, &BTreeMap::new(), window, cx)?;
        Ok(record)
    }

    /// 关闭失败决定面复用同一重试语义；缺文档决定时由既有链继续阻断。
    pub(super) fn retry_close_failure_batch(
        &mut self,
        batch_id: Uuid,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.retry_batch_close(batch_id, &BTreeMap::new(), window, cx)
    }

    fn retry_batch_close(
        &mut self,
        batch_id: Uuid,
        document_decisions: &BTreeMap<DocumentId, CloseDecision>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.terminal_close_batches.get(&batch_id) else {
            return Err(AppRootError::MissingPanel);
        };
        if close.phase.is_in_flight() {
            return Err(AppRootError::TerminalCloseRunning);
        }
        if close.phase.failure_stage().is_none() {
            return Err(AppRootError::TerminalCloseState);
        }
        let closing = close
            .panels
            .iter()
            .map(|(view, _)| view.clone())
            .collect::<Vec<_>>();
        let decision_scope = close.decision_scope.clone();
        let panels = close
            .panels
            .iter()
            .map(|(_, panel)| *panel)
            .collect::<Vec<_>>();
        let mut decisions = close.decisions.clone();
        decisions.extend(
            document_decisions
                .iter()
                .map(|(id, decision)| (*id, *decision)),
        );
        let entries = match self.collect_document_close_with_autosave(&closing, &decisions, cx) {
            Ok(entries) => entries,
            Err(slterm_workspace::DocumentCloseError::MissingDecision(_)) => {
                let dirty_documents = self.dirty_documents_for_views(&closing)?;
                let hooks_panels = self.dirty_hooks_panels(panels);
                self.open_close_decision(
                    decision_scope,
                    dirty_documents,
                    hooks_panels.clone(),
                    !hooks_panels.is_empty(),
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
        let Some(close) = self.terminal_close_batches.get_mut(&batch_id) else {
            return Err(AppRootError::MissingPanel);
        };
        close.decisions = decisions;
        close.document_close = entries;
        close.phase = if has_save {
            CloseOperationPhase::Saving
        } else {
            CloseOperationPhase::Committing
        };
        if has_save {
            self.start_batch_save(batch_id, cx);
            return Ok(());
        }
        if self.project_writer.is_some() {
            self.start_batch_commit(batch_id, cx)?;
        } else {
            let handle = self
                .terminal_close_batches
                .get(&batch_id)
                .map(|close| close.window)
                .ok_or(AppRootError::MissingPanel)?;
            let result = handle.update(cx, |_, window, cx_app| {
                self.complete_batch_close_memory_cleanup(batch_id, window, cx_app)
            });
            if let Ok(Some(cleanup)) = result {
                self.finish_batch_cleanup_panels(cleanup, batch_id, cx);
            }
        }
        Ok(())
    }

    pub(super) fn oldest_unresolved_batch_failure(&self) -> Option<(u64, TerminalId)> {
        self.terminal_close_batches
            .values()
            .filter(|close| close.phase.failure_stage().is_some())
            .filter_map(|close| {
                close
                    .members
                    .keys()
                    .next()
                    .map(|terminal_id| (close.initiation_sequence, *terminal_id))
            })
            .min_by_key(|(sequence, _)| *sequence)
    }

    fn remove_batch_registration(&mut self, batch_id: Uuid) -> Option<LocalTerminalBatchClose> {
        let close = self.terminal_close_batches.remove(&batch_id)?;
        for terminal_id in close.members.keys() {
            self.terminal_close_batch_members.remove(terminal_id);
        }
        Some(close)
    }

    fn start_batch_commit(
        &mut self,
        batch_id: Uuid,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.terminal_close_batches.get(&batch_id) else {
            return Err(AppRootError::MissingPanel);
        };
        let writer = self
            .project_writer
            .clone()
            .ok_or(AppRootError::WorkspaceEpochUnavailable)?;
        let window = close.window;
        let closing = close
            .panels
            .iter()
            .map(|(view, _)| view.clone())
            .collect::<Vec<_>>();
        let candidate = match self.snapshot.without_views(&closing) {
            Ok((candidate, _)) => candidate,
            Err(error) => {
                log::warn!("batch close candidate build failed: {error}");
                if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                return Err(error.into());
            }
        };
        let response = match writer.commit_project_snapshot(&candidate) {
            Ok(response) => response,
            Err(error) => {
                log::warn!("batch close commit request failed: {error}");
                if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                super::events::notify_workspace_write_failed(cx);
                return Ok(());
            }
        };
        let executor = cx.background_executor().clone();
        let task_id = TaskId::TerminalCloseBatch(batch_id);
        let registration_result = self.tasks.register_with_new(task_id, move || {
            let commit = executor.spawn(async move { response.recv() });
            cx.spawn(async move |this, cx| {
                let result = commit.await;
                let completion = this.clone();
                let updated = window.downcast::<gpui_component::Root>().map(|window| {
                    window.update(cx, |_, window, cx| {
                        completion.update(cx, |root, cx| {
                            root.finish_batch_commit(batch_id, result, window, cx)
                        })
                    })
                });
                if !matches!(updated, Some(Ok(Ok(())))) {
                    let _ = this.update(cx, |root, _cx| root.fail_batch_commit(batch_id));
                }
            })
        });
        if registration_result.is_err() {
            if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
            }
            self.resume_deferred_project_snapshot();
            return Err(AppRootError::TerminalCloseState);
        }
        Ok(())
    }

    fn finish_batch_commit(
        &mut self,
        batch_id: Uuid,
        result: Result<
            Result<(), crate::persistence::project::ProjectStoreError>,
            std::sync::mpsc::RecvError,
        >,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.terminal_close_batches.get(&batch_id) else {
            return;
        };
        if close.phase != CloseOperationPhase::Committing {
            return;
        }
        self.tasks.complete(TaskId::TerminalCloseBatch(batch_id));
        match result {
            Ok(Ok(())) => {
                let cleanup = self.complete_batch_close_memory_cleanup(batch_id, window, cx);
                if let Some(cleanup) = cleanup {
                    self.finish_batch_cleanup_panels(cleanup, batch_id, cx);
                }
                cx.notify();
            }
            Ok(Err(error)) => {
                if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("batch close commit failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("batch close commit receipt disconnected");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
        }
    }

    fn fail_batch_commit(&mut self, batch_id: Uuid) {
        if let Some(close) = self.terminal_close_batches.get_mut(&batch_id)
            && close.phase == CloseOperationPhase::Committing
        {
            close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
        }
        self.resume_deferred_project_snapshot();
    }

    fn complete_batch_close_memory_cleanup(
        &mut self,
        batch_id: Uuid,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<ClosedBatchCleanup> {
        let close = self.remove_batch_registration(batch_id)?;
        let closing = close
            .panels
            .iter()
            .map(|(view, _)| view.clone())
            .collect::<Vec<_>>();
        let panel_ids = close
            .panels
            .iter()
            .map(|(_, panel)| *panel)
            .collect::<Vec<_>>();
        let candidate = match self.snapshot.without_views(&closing) {
            Ok((candidate, _)) => candidate,
            Err(error) => {
                log::warn!("batch close memory snapshot reconcile failed: {error}");
                self.snapshot.clone()
            }
        };
        let divider_focus_removed =
            self.focused_split_divider_removed(close.project_id, &candidate, window, cx);
        let preferred_panel =
            self.preferred_close_panel(close.project_id, &panel_ids, &candidate, cx);
        self.commit_project_snapshot(candidate.clone(), cx);
        self.detach_panels(
            close.project_id,
            &panel_ids,
            preferred_panel,
            divider_focus_removed,
            window,
            cx,
        );
        if let Some(project) = self.projects.get(&close.project_id) {
            project.update(cx, |project, _| {
                project
                    .panels
                    .retain(|panel_id, _| !panel_ids.contains(panel_id));
                if project
                    .focused_panel
                    .is_some_and(|panel_id| panel_ids.contains(&panel_id))
                {
                    project.focused_panel = None;
                }
            });
        }
        for panel_id in &panel_ids {
            self.forget_panel_runtime(*panel_id, cx);
        }
        self.delete_document_snapshots(
            close.document_close.iter().map(|entry| entry.document_id),
            &candidate,
        );
        Some(ClosedBatchCleanup {
            panel_ids,
            terminal_ids: close.members.keys().copied().collect(),
        })
    }

    fn finish_batch_cleanup_panels(
        &mut self,
        cleanup: ClosedBatchCleanup,
        batch_id: Uuid,
        cx: &mut Context<'_, Self>,
    ) {
        for panel_id in cleanup.panel_ids {
            self.discard_panel_hooks_for_close(panel_id, cx);
        }
        self.retire_terminal_workers(
            cleanup.terminal_ids,
            TaskId::TerminalCloseBatch(batch_id),
            cx,
        );
        cx.notify();
    }

    pub(super) fn resume_blocked_batch_saves(&mut self, _cx: &mut Context<'_, Self>) {
        // 新关闭链在保存失败后保留失败现场，由用户显式重试；不自动重启保存。
    }

    pub(super) fn collect_document_close_with_autosave(
        &mut self,
        closing: &[ViewKey],
        decisions: &BTreeMap<DocumentId, CloseDecision>,
        cx: &App,
    ) -> Result<Vec<DocumentCloseEntry>, slterm_workspace::DocumentCloseError> {
        self.sync_document_autosave_enabled(cx);
        let mut decisions = decisions.clone();
        let scope_documents = slterm_workspace::documents_in_views(closing);
        decisions.retain(|id, _| {
            scope_documents.contains(id)
                && self
                    .documents
                    .session(*id)
                    .is_some_and(|session| session.is_dirty())
        });
        loop {
            match slterm_workspace::collect_document_close(
                &self.snapshot,
                &self.documents,
                closing,
                &decisions,
            ) {
                Err(slterm_workspace::DocumentCloseError::MissingDecision(id))
                    if !self.document_autosave_blocked(id)
                        && self
                            .document_autosave
                            .on_last_reference(id, &self.documents)
                            == vec![id] =>
                {
                    decisions.insert(id, CloseDecision::Save);
                }
                result => return result,
            }
        }
    }

    fn start_batch_save(&mut self, batch_id: Uuid, cx: &mut Context<'_, Self>) {
        let task_id = TaskId::TerminalCloseBatch(batch_id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let Some(close) = self.terminal_close_batches.get(&batch_id) else {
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
                    root.finish_batch_save(batch_id, failures, writes, cx);
                });
            })
        });
        if registration.is_err() {
            for (id, generation) in pending {
                let _ = self.documents.fail_save(id, generation);
            }
            if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::Save);
            }
            log::warn!("batch close save task registration failed");
            cx.notify();
        }
    }

    fn finish_batch_save(
        &mut self,
        batch_id: Uuid,
        failures: Vec<crate::app_shell::document_close::DocumentSaveFailure>,
        writes: Vec<crate::app_shell::document_close::DocumentSaveWriteOutcome>,
        cx: &mut Context<'_, Self>,
    ) {
        let entries = self
            .terminal_close_batches
            .get(&batch_id)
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
        let Some(close) = self.terminal_close_batches.get(&batch_id) else {
            self.reconcile_document_registry(cx);
            return;
        };
        if close.phase != CloseOperationPhase::Saving {
            return;
        }
        self.tasks.complete(TaskId::TerminalCloseBatch(batch_id));
        if let Err(failures) = result {
            if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::Save);
            }
            log::warn!("Document 批量保存失败，关闭未提交: {} 项", failures.len());
            super::events::notify_document_save_error(
                &crate::text_document::SaveError::Io(std::io::Error::other(
                    "批量关闭前的文档保存失败",
                )),
                cx,
            );
            cx.notify();
            return;
        }
        let window = close.window;
        if let Some(close) = self.terminal_close_batches.get_mut(&batch_id) {
            close.phase = CloseOperationPhase::Committing;
        }
        if self.project_writer.is_some() {
            if let Err(error) = self.start_batch_commit(batch_id, cx) {
                log::warn!("batch close commit after save failed: {error}");
            }
        } else {
            let result = window.update(cx, |_, window, cx_app| {
                self.complete_batch_close_memory_cleanup(batch_id, window, cx_app)
            });
            if let Ok(Some(cleanup)) = result {
                self.finish_batch_cleanup_panels(cleanup, batch_id, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn document_close_grants(
        &self,
        entries: &[DocumentCloseEntry],
    ) -> BTreeMap<DocumentId, Vec<slterm_path::PathGrant>> {
        entries
            .iter()
            .filter(|entry| entry.decision == CloseDecision::Save)
            .map(|entry| (entry.document_id, self.document_grants(entry.document_id)))
            .collect()
    }
}
