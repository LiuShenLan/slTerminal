//! 单终端局部关闭：原子状态提交后，后台回收 PTY，再按序清理并销毁 Panel。

use std::collections::BTreeSet;

use gpui::{AnyWindowHandle, App, Context, Window};
use sha2::{Digest as _, Sha256};
use slterm_workspace::{
    CloseAttempt, CloseCoordinator, CloseDecision, CloseEffect, CloseIntent, CloseObject,
    ClosePhase, CloseScope, CloseStage, CloseTarget, ProjectSnapshot, TerminalId, TerminalRecord,
    ViewKey,
};

use crate::persistence::close::{
    CloseCommitError, CloseCommitStatus, CloseStoreError, PersistedCloseIntent,
};

use super::AppRoot;
use super::commands::AppRootError;
use super::task_service::{CancellationToken, TaskId};

/// 已消费的 PTY 只能在显式重试时复用停止事实，不能再次 join。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PtyStopObservation {
    Stopped,
    Panicked,
}

pub(super) struct LocalTerminalClose {
    pub(super) record: TerminalRecord,
    pub(super) panel_id: slterm_workspace::PanelId,
    pub(super) coordinator: CloseCoordinator<CloseTarget>,
    pub(super) persisted: Option<PersistedCloseIntent>,
    pub(super) stop_observation: Option<PtyStopObservation>,
    pub(super) outcome_unknown: bool,
    pub(super) initiation_sequence: u64,
    pub(super) unresolved_failure: bool,
}

impl AppRoot {
    pub(super) fn allocate_terminal_close_sequence(&mut self) -> Result<u64, AppRootError> {
        let sequence = self.next_terminal_close_sequence;
        self.next_terminal_close_sequence = self
            .next_terminal_close_sequence
            .checked_add(1)
            .ok_or(AppRootError::TerminalCloseState)?;
        Ok(sequence)
    }

    /// 无 writer 的内存测试根仍执行同一协调顺序，但不伪造持久回执。
    pub(super) fn close_terminal_in_memory(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<TerminalRecord, AppRootError> {
        self.ensure_not_closing()?;
        if let Some(close) = self.terminal_closes.get(&id) {
            let record = close.record.clone();
            match close.coordinator.phase() {
                ClosePhase::Running(_) => return Err(AppRootError::TerminalCloseRunning),
                ClosePhase::Failed(_) => {
                    self.retry_terminal_close_in_memory(id, cx)?;
                    return Ok(record);
                }
                ClosePhase::Idle | ClosePhase::Completed => {
                    return Err(AppRootError::TerminalCloseState);
                }
            }
        }

        self.ensure_project_snapshot_command_allowed()?;
        self.sync_focus(window, cx);
        let (candidate, record) = self.snapshot.without_terminal(id)?;
        let project_id = record.project_id();
        let (panel_id, _terminal) = self
            .terminal_panel(project_id, id, cx)
            .ok_or(AppRootError::MissingPanel)?;
        let scope = CloseScope::Panels { project_id };
        let intent = CloseIntent::new(
            vec![CloseObject {
                id: CloseTarget::Terminal(id),
                generation: self.snapshot_generation,
                decision: CloseDecision::NotRequired,
            }],
            [0; 32],
        )
        .map_err(|_| AppRootError::TerminalCloseState)?;
        slterm_workspace::validate_close_intent_scope(&self.snapshot, &scope, &intent)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let mut coordinator = CloseCoordinator::new();
        let collect = coordinator
            .begin(scope)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let CloseEffect::Collect { attempt } = collect else {
            unreachable!("关闭协调器必须从收集开始")
        };
        coordinator
            .collected(attempt, intent)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let commit_attempt = coordinator
            .current_attempt()
            .ok_or(AppRootError::TerminalCloseState)?;
        coordinator
            .state_committed(commit_attempt)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let initiation_sequence = self.allocate_terminal_close_sequence()?;
        self.terminal_closes.insert(
            id,
            LocalTerminalClose {
                record: record.clone(),
                panel_id,
                coordinator,
                persisted: None,
                stop_observation: None,
                outcome_unknown: false,
                initiation_sequence,
                unresolved_failure: false,
            },
        );
        let divider_focus_removed =
            self.focused_split_divider_removed(record.project_id(), &candidate, window, cx);
        let preferred_panel =
            self.preferred_close_panel(record.project_id(), &[panel_id], &candidate, cx);
        self.commit_project_snapshot(candidate, cx);
        self.detach_closing_terminal(id, preferred_panel, divider_focus_removed, window, cx);
        cx.notify();
        self.drive_terminal_close_in_memory(id, cx)?;
        Ok(record)
    }

    pub(super) fn close_terminal_persisted(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<TerminalRecord, AppRootError> {
        self.ensure_not_closing()?;
        if let Some(close) = self.terminal_closes.get(&id) {
            let record = close.record.clone();
            match close.coordinator.phase() {
                ClosePhase::Running(_) => return Err(AppRootError::TerminalCloseRunning),
                ClosePhase::Failed(_) => {
                    self.retry_terminal_close_persisted(id, cx)?;
                    return Ok(record);
                }
                ClosePhase::Idle | ClosePhase::Completed => {
                    return Err(AppRootError::TerminalCloseState);
                }
            }
        }

        self.ensure_project_snapshot_recovery_allowed()?;
        let store_epoch = self
            .terminal_close_store_epoch()?
            .ok_or(AppRootError::WorkspaceEpochUnavailable)?;
        let record = self
            .snapshot
            .terminal(id)
            .cloned()
            .ok_or(slterm_workspace::ProjectSnapshotError::MissingTerminal(id))?;
        let project_id = record.project_id();
        let (panel_id, _terminal) = self
            .terminal_panel(project_id, id, cx)
            .ok_or(AppRootError::MissingPanel)?;
        self.ensure_project_snapshot_command_allowed()?;
        self.sync_focus(window, cx);
        let (candidate, _) = self.snapshot.without_terminal(id)?;
        let close_id = uuid::Uuid::now_v7().to_string();
        let scope = CloseScope::Panels { project_id };
        let objects = vec![CloseObject {
            id: CloseTarget::Terminal(id),
            generation: self.snapshot_generation,
            decision: CloseDecision::NotRequired,
        }];
        let fingerprint = close_fingerprint(&close_id, &scope, &store_epoch, &objects);
        let intent =
            CloseIntent::new(objects, fingerprint).map_err(|_| AppRootError::TerminalCloseState)?;
        slterm_workspace::validate_close_intent_scope(&self.snapshot, &scope, &intent)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let registration = PersistedCloseIntent {
            save_completed: false,
            close_id,
            scope: scope.clone(),
            store_epoch,
            intent,
            commit_status: CloseCommitStatus::Collected,
        };
        let mut coordinator = CloseCoordinator::new();
        let collect = coordinator
            .begin(scope)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let CloseEffect::Collect { attempt } = collect else {
            unreachable!("关闭协调器必须从收集开始")
        };
        coordinator
            .collected(attempt, registration.intent.clone())
            .map_err(|_| AppRootError::TerminalCloseState)?;
        let initiation_sequence = self.allocate_terminal_close_sequence()?;
        self.terminal_closes.insert(
            id,
            LocalTerminalClose {
                record: record.clone(),
                panel_id,
                coordinator,
                persisted: Some(registration),
                stop_observation: None,
                outcome_unknown: false,
                initiation_sequence,
                unresolved_failure: false,
            },
        );
        self.start_terminal_commit(id, candidate, window, cx)?;
        Ok(record)
    }

    fn retry_terminal_close_in_memory(
        &mut self,
        id: TerminalId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let close = self
            .terminal_closes
            .get_mut(&id)
            .ok_or(AppRootError::MissingPanel)?;
        close
            .coordinator
            .retry()
            .map_err(|_| AppRootError::TerminalCloseState)?;
        self.drive_terminal_close_in_memory(id, cx)
    }

    fn retry_terminal_close_persisted(
        &mut self,
        id: TerminalId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let close = self
            .terminal_closes
            .get_mut(&id)
            .ok_or(AppRootError::MissingPanel)?;
        if close.outcome_unknown {
            return Err(AppRootError::TerminalCloseOutcomeUnknown);
        }
        close
            .coordinator
            .retry()
            .map_err(|_| AppRootError::TerminalCloseState)?;
        self.drive_terminal_close_persisted(id, cx)
    }

    pub(super) fn start_terminal_commit(
        &mut self,
        id: TerminalId,
        candidate: ProjectSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let (writer, registration, attempt) = {
            let close = self
                .terminal_closes
                .get(&id)
                .ok_or(AppRootError::MissingPanel)?;
            let writer = self
                .project_writer
                .clone()
                .ok_or(AppRootError::WorkspaceEpochUnavailable)?;
            let registration = close
                .persisted
                .clone()
                .ok_or(AppRootError::TerminalCloseState)?;
            let attempt = close
                .coordinator
                .current_attempt()
                .ok_or(AppRootError::TerminalCloseState)?;
            (writer, registration, attempt)
        };
        let response = match writer.commit_close_intent(&candidate, &registration) {
            Ok(response) => response,
            Err(error) => {
                self.terminal_closes.remove(&id);
                self.resume_deferred_project_snapshot();
                return Err(AppRootError::TerminalCloseWriter(error));
            }
        };
        let window = window.window_handle();
        let executor = cx.background_executor().clone();
        let task_id = TaskId::TerminalClose(id);
        let registration_result =
            self.tasks
                .register_with(task_id, CancellationToken::new(), move || {
                    let commit = executor.spawn(async move { response.recv() });
                    cx.spawn(async move |this, cx| {
                        let result = commit.await;
                        let _ = this.update(cx, |root, cx| {
                            root.finish_terminal_commit(id, attempt, result, window, cx);
                        });
                    })
                });
        if registration_result.is_err() {
            self.fail_terminal_close_outcome_unknown(id, attempt);
        }
        Ok(())
    }

    pub(super) fn finish_terminal_commit(
        &mut self,
        id: TerminalId,
        attempt: CloseAttempt,
        result: Result<Result<PersistedCloseIntent, CloseCommitError>, std::sync::mpsc::RecvError>,
        window: AnyWindowHandle,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        if close.coordinator.current_attempt() != Some(attempt) {
            return;
        }
        if let Ok(Ok(committed)) = &result {
            let Some(current) = &close.persisted else {
                return;
            };
            if committed.commit_status != CloseCommitStatus::StateCommitted
                || !same_close_fact(current, committed)
            {
                return;
            }
        }
        self.tasks.complete(TaskId::TerminalClose(id));
        match result {
            Ok(Ok(committed)) => {
                let mut completed = false;
                let updated = window.update(cx, |_, window, cx| {
                    match self.complete_terminal_state_commit(id, attempt, committed, window, cx) {
                        Ok(()) => completed = true,
                        Err(error) => {
                            log::warn!("terminal close state transition failed: {error}");
                            self.fail_terminal_close_outcome_unknown(id, attempt);
                        }
                    }
                });
                if updated.is_err() {
                    self.fail_terminal_close_outcome_unknown(id, attempt);
                } else if completed {
                    let _ = self.drive_terminal_close_persisted(id, cx);
                    cx.notify();
                }
            }
            Ok(Err(error)) => {
                if let Some(close) = self.terminal_closes.get_mut(&id) {
                    close.unresolved_failure = true;
                    let _ = close.coordinator.fail(attempt);
                }
                self.terminal_closes.remove(&id);
                self.resume_deferred_project_snapshot();
                log::warn!("terminal close atomic commit failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                log::warn!("terminal close atomic commit outcome is unknown");
                self.fail_terminal_close_outcome_unknown(id, attempt);
                super::events::notify_workspace_write_failed(cx);
            }
        }
    }

    fn complete_terminal_state_commit(
        &mut self,
        id: TerminalId,
        attempt: CloseAttempt,
        committed: PersistedCloseIntent,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), AppRootError> {
        if committed.commit_status != CloseCommitStatus::StateCommitted {
            return Err(AppRootError::TerminalCloseState);
        }
        // 持久候选提交后，从最新内存快照重算，保留在途 Exited 等其他变化。
        let (candidate, _) = self.snapshot.without_terminal(id)?;
        let project_id = self
            .terminal_closes
            .get(&id)
            .ok_or(AppRootError::MissingPanel)?
            .record
            .project_id();
        let divider_focus_removed =
            self.focused_split_divider_removed(project_id, &candidate, window, cx);
        let panel_id = self
            .terminal_closes
            .get(&id)
            .ok_or(AppRootError::MissingPanel)?
            .panel_id;
        let preferred_panel = self.preferred_close_panel(project_id, &[panel_id], &candidate, cx);
        let close = self
            .terminal_closes
            .get_mut(&id)
            .ok_or(AppRootError::MissingPanel)?;
        close
            .coordinator
            .state_committed(attempt)
            .map_err(|_| AppRootError::TerminalCloseState)?;
        close.persisted = Some(committed);
        self.commit_project_snapshot(candidate, cx);
        self.detach_closing_terminal(id, preferred_panel, divider_focus_removed, window, cx);
        Ok(())
    }

    fn drive_terminal_close_in_memory(
        &mut self,
        id: TerminalId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.terminal_closes.get(&id) else {
            return Ok(());
        };
        match close.coordinator.phase() {
            ClosePhase::Running(CloseStage::StopPty) => {
                if close.stop_observation.is_some() {
                    let attempt = close
                        .coordinator
                        .current_attempt()
                        .ok_or(AppRootError::TerminalCloseState)?;
                    self.terminal_closes
                        .get_mut(&id)
                        .expect("局部关闭刚读取必须仍存在")
                        .coordinator
                        .pty_stopped(attempt)
                        .map_err(|_| AppRootError::TerminalCloseState)?;
                    self.drive_terminal_close_in_memory(id, cx)
                } else {
                    self.start_terminal_stop(id, cx);
                    Ok(())
                }
            }
            ClosePhase::Running(CloseStage::Cleanup) => {
                let attempt = close
                    .coordinator
                    .current_attempt()
                    .ok_or(AppRootError::TerminalCloseState)?;
                self.terminal_closes
                    .get_mut(&id)
                    .expect("局部关闭刚读取必须仍存在")
                    .coordinator
                    .recovery_cleaned(attempt)
                    .map_err(|_| AppRootError::TerminalCloseState)?;
                self.destroy_closed_terminal(id, cx);
                Ok(())
            }
            ClosePhase::Running(CloseStage::CommitState)
            | ClosePhase::Idle
            | ClosePhase::Failed(_)
            | ClosePhase::Completed => Ok(()),
            ClosePhase::Running(_) => Err(AppRootError::TerminalCloseState),
        }
    }

    fn drive_terminal_close_persisted(
        &mut self,
        id: TerminalId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.terminal_closes.get(&id) else {
            return Ok(());
        };
        match close.coordinator.phase() {
            ClosePhase::Running(CloseStage::StopPty) => {
                if close.stop_observation.is_some() {
                    self.start_terminal_advance(id, CloseCommitStatus::PtyStopped, cx);
                } else {
                    self.start_terminal_stop(id, cx);
                }
                Ok(())
            }
            ClosePhase::Running(CloseStage::Cleanup) => {
                let status = close
                    .persisted
                    .as_ref()
                    .map(|persisted| persisted.commit_status)
                    .ok_or(AppRootError::TerminalCloseState)?;
                match status {
                    CloseCommitStatus::PtyStopped => {
                        self.start_terminal_advance(id, CloseCommitStatus::CleanupCommitted, cx);
                        Ok(())
                    }
                    CloseCommitStatus::CleanupCommitted => {
                        self.start_terminal_advance(id, CloseCommitStatus::Completed, cx);
                        Ok(())
                    }
                    _ => Err(AppRootError::TerminalCloseState),
                }
            }
            ClosePhase::Running(CloseStage::CommitState)
            | ClosePhase::Idle
            | ClosePhase::Failed(_)
            | ClosePhase::Completed => Ok(()),
            ClosePhase::Running(_) => Err(AppRootError::TerminalCloseState),
        }
    }

    /// join 只在 background executor 执行；消息发送或 Panel Drop 都不代表停止完成。
    pub(super) fn start_terminal_stop(&mut self, id: TerminalId, cx: &mut Context<'_, Self>) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        let Some(attempt) = close.coordinator.current_attempt() else {
            return;
        };
        let registry = std::rc::Rc::clone(&self.terminals);
        let executor = cx.background_executor().clone();
        let task_id = TaskId::TerminalClose(id);
        let registration = self
            .tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let session = super::commands::take_terminal_worker(&registry, id);
                let stop = executor.spawn(async move {
                    match session {
                        Some(session) => session.shutdown(),
                        None => Ok(()),
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = stop.await;
                    let _ = this.update(cx, |root, cx| {
                        root.finish_terminal_stop(id, attempt, result, cx);
                    });
                })
            });
        if registration.is_err() {
            // StopPty 重复调度是幂等操作：保留原 attempt 与任务，等待原回执。
            log::debug!("terminal stop already scheduled");
        }
    }

    pub(super) fn finish_terminal_stop(
        &mut self,
        id: TerminalId,
        attempt: CloseAttempt,
        result: std::thread::Result<()>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        if close.coordinator.current_attempt() != Some(attempt) {
            return;
        }
        self.tasks.complete(TaskId::TerminalClose(id));
        let close = self
            .terminal_closes
            .get_mut(&id)
            .expect("局部关闭刚读取必须仍存在");
        match result {
            Ok(()) => close.stop_observation = Some(PtyStopObservation::Stopped),
            Err(_) => {
                // JoinHandle 的 Err 已证明线程终止，但只有显式重试才消费该事实。
                close.stop_observation = Some(PtyStopObservation::Panicked);
                close.unresolved_failure = true;
                let _ = close.coordinator.fail(attempt);
                log::warn!("{}", terminal_stop_panic_diagnostic());
                cx.notify();
                return;
            }
        }
        let persisted = self
            .terminal_closes
            .get(&id)
            .is_some_and(|close| close.persisted.is_some());
        if persisted {
            let _ = self.drive_terminal_close_persisted(id, cx);
        } else {
            let _ = self.drive_terminal_close_in_memory(id, cx);
        }
    }

    pub(super) fn start_terminal_advance(
        &mut self,
        id: TerminalId,
        next: CloseCommitStatus,
        cx: &mut Context<'_, Self>,
    ) {
        let (writer, current, attempt) = {
            let Some(close) = self.terminal_closes.get(&id) else {
                return;
            };
            let Some(attempt) = close.coordinator.current_attempt() else {
                return;
            };
            let Some(current) = close.persisted.clone() else {
                return;
            };
            let Some(writer) = self.project_writer.clone() else {
                return;
            };
            (writer, current, attempt)
        };
        let response = match writer.advance_close_intent(&current, next) {
            Ok(response) => response,
            Err(error) => {
                if let Some(close) = self.terminal_closes.get_mut(&id) {
                    close.unresolved_failure = true;
                    let _ = close.coordinator.fail(attempt);
                }
                log::warn!("terminal close advance request failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
                return;
            }
        };
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with(
            TaskId::TerminalClose(id),
            CancellationToken::new(),
            move || {
                let advance = executor.spawn(async move { response.recv() });
                cx.spawn(async move |this, cx| {
                    let result = advance.await;
                    let _ = this.update(cx, |root, cx| {
                        root.finish_terminal_advance(id, attempt, next, result, cx);
                    });
                })
            },
        );
        if registration.is_err() {
            self.fail_terminal_close_outcome_unknown(id, attempt);
        }
    }

    pub(super) fn finish_terminal_advance(
        &mut self,
        id: TerminalId,
        attempt: CloseAttempt,
        next: CloseCommitStatus,
        result: Result<Result<PersistedCloseIntent, CloseStoreError>, std::sync::mpsc::RecvError>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        if close.coordinator.current_attempt() != Some(attempt) {
            return;
        }
        let stage_matches = matches!(
            (next, close.coordinator.phase()),
            (
                CloseCommitStatus::PtyStopped,
                ClosePhase::Running(CloseStage::StopPty)
            ) | (
                CloseCommitStatus::CleanupCommitted | CloseCommitStatus::Completed,
                ClosePhase::Running(CloseStage::Cleanup)
            )
        );
        if !stage_matches {
            return;
        }
        let Some(current) = &close.persisted else {
            return;
        };
        let expected_previous = match next {
            CloseCommitStatus::PtyStopped => CloseCommitStatus::StateCommitted,
            CloseCommitStatus::CleanupCommitted => CloseCommitStatus::PtyStopped,
            CloseCommitStatus::Completed => CloseCommitStatus::CleanupCommitted,
            _ => return,
        };
        if current.commit_status != expected_previous {
            return;
        }
        if let Ok(Ok(updated)) = &result
            && (updated.commit_status != next || !same_close_fact(current, updated))
        {
            return;
        }
        self.tasks.complete(TaskId::TerminalClose(id));
        match result {
            Ok(Ok(updated)) if updated.commit_status == next => {
                let close = self
                    .terminal_closes
                    .get_mut(&id)
                    .expect("局部关闭刚读取必须仍存在");
                close.persisted = Some(updated);
                match next {
                    CloseCommitStatus::PtyStopped => {
                        if close.coordinator.pty_stopped(attempt).is_err() {
                            self.fail_terminal_close_outcome_unknown(id, attempt);
                            return;
                        }
                    }
                    CloseCommitStatus::CleanupCommitted => {}
                    CloseCommitStatus::Completed => {
                        if close.coordinator.recovery_cleaned(attempt).is_err() {
                            self.fail_terminal_close_outcome_unknown(id, attempt);
                            return;
                        }
                        self.destroy_closed_terminal(id, cx);
                        return;
                    }
                    _ => {
                        self.fail_terminal_close_outcome_unknown(id, attempt);
                        return;
                    }
                }
                let _ = self.drive_terminal_close_persisted(id, cx);
            }
            Ok(Ok(_)) => self.fail_terminal_close_outcome_unknown(id, attempt),
            Ok(Err(error)) => {
                if let Some(close) = self.terminal_closes.get_mut(&id) {
                    close.unresolved_failure = true;
                    let _ = close.coordinator.fail(attempt);
                }
                log::warn!("terminal close advancement failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                log::warn!("terminal close advancement outcome is unknown");
                self.fail_terminal_close_outcome_unknown(id, attempt);
                super::events::notify_workspace_write_failed(cx);
            }
        }
    }

    fn fail_terminal_close_outcome_unknown(&mut self, id: TerminalId, attempt: CloseAttempt) {
        if let Some(close) = self.terminal_closes.get_mut(&id) {
            close.outcome_unknown = true;
            close.unresolved_failure = true;
            let _ = close.coordinator.fail(attempt);
        }
    }

    fn detach_closing_terminal(
        &mut self,
        id: TerminalId,
        preferred_panel: Option<slterm_workspace::PanelId>,
        divider_focus_removed: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        let panels = [close.panel_id];
        self.detach_panels(
            close.record.project_id(),
            &panels,
            preferred_panel,
            divider_focus_removed,
            window,
            cx,
        );
    }

    /// 单视图与批量关闭共用一次焦点恢复；批量先排除全部目标再选择剩余面板。
    pub(super) fn detach_panels(
        &mut self,
        project_id: slterm_workspace::ProjectId,
        panels: &[slterm_workspace::PanelId],
        preferred_panel: Option<slterm_workspace::PanelId>,
        divider_focus_removed: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(project) = self.projects.get(&project_id).cloned() else {
            return;
        };
        let closing = panels.iter().copied().collect::<BTreeSet<_>>();
        let focused_panel = panels.iter().copied().find(|panel_id| {
            project.read(cx).panels.get(panel_id).is_some_and(|panel| {
                window
                    .focused(cx)
                    .is_some_and(|focused| focused == panel.focus_handle(cx))
            })
        });
        let was_focused = divider_focus_removed || focused_panel.is_some();
        let next_panel = preferred_panel
            .filter(|panel_id| {
                !closing.contains(panel_id) && self.panel_focus.contains_key(panel_id)
            })
            .or_else(|| {
                project
                    .read(cx)
                    .panels
                    .keys()
                    .find(|candidate| {
                        !closing.contains(*candidate) && self.panel_focus.contains_key(*candidate)
                    })
                    .copied()
            });
        if self.snapshot.registry().active() == Some(project_id) && was_focused {
            let mut candidates = Vec::new();
            if let Some(next_panel) = next_panel
                && let Some(registration) = self.panel_focus.get(&next_panel)
            {
                candidates.push(registration.token());
            }
            if let Some(registration) = project.read(cx).focus_registration.as_ref() {
                candidates.push(registration.token());
            }
            candidates.push(self.focus_manager.workspace_token());
            if let Err(error) = self.focus_manager.restore_focus(&candidates, window, cx) {
                log::warn!("terminal close focus restoration failed: {error:?}");
                window.blur();
                self.focus_manager.sync_window_focus(window, cx);
            }
        }
        for panel_id in panels {
            self.tasks.cancel(TaskId::DiffHead(*panel_id));
            self.remove_editor_git(*panel_id);
            self.tasks
                .remove_view_refresh(super::task_service::ViewTaskOwner::Panel(*panel_id));
            self.forget_panel_runtime(*panel_id, cx);
            let focus_token = self.panel_focus.get(panel_id).map(|focus| focus.token());
            if let Some(token) = focus_token
                && let Err(error) = self.focus_manager.unregister(token)
            {
                log::warn!("terminal close focus unregister failed: {error:?}");
                let _ = self.focus_manager.set_visible(token, false);
                if focused_panel == Some(*panel_id) || divider_focus_removed {
                    window.blur();
                }
            }
            self.panel_focus.remove(panel_id);
            self.panel_subscriptions.remove(panel_id);
        }
        project.update(cx, |project, _| {
            if project
                .focused_panel
                .is_some_and(|panel_id| closing.contains(&panel_id))
            {
                project.focused_panel = next_panel;
            }
        });
    }

    /// 面板退出运行面：AgentHub 关联与 pane 级任务栏进度一并清理；
    /// 单终端、批量与项目移除三条销毁链共用本入口。
    pub(super) fn forget_panel_runtime(
        &mut self,
        panel_id: slterm_workspace::PanelId,
        cx: &mut App,
    ) {
        let pane = crate::gpui_terminal::PaneId(panel_id.sequence());
        self.agents.remove(pane);
        crate::notify::clear_taskbar_for(pane, crate::windowing::focus::window_hwnd(cx));
    }

    fn destroy_closed_terminal(&mut self, id: TerminalId, cx: &mut Context<'_, Self>) {
        let Some(close) = self.terminal_closes.remove(&id) else {
            return;
        };
        self.forget_panel_runtime(close.panel_id, cx);
        if let Some(project) = self.projects.get(&close.record.project_id()) {
            project.update(cx, |project, _| {
                project.panels.remove(&close.panel_id);
                if project.focused_panel == Some(close.panel_id) {
                    project.focused_panel = None;
                }
            });
        }
        cx.notify();
    }
}

pub(super) fn same_close_fact(
    current: &PersistedCloseIntent,
    receipt: &PersistedCloseIntent,
) -> bool {
    current.close_id == receipt.close_id
        && current.scope == receipt.scope
        && current.store_epoch == receipt.store_epoch
        && current.intent == receipt.intent
}

fn terminal_stop_panic_diagnostic() -> &'static str {
    "terminal PTY worker terminated abnormally"
}

pub(super) fn close_fingerprint(
    close_id: &str,
    scope: &CloseScope,
    store_epoch: &str,
    objects: &[CloseObject<CloseTarget>],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, b"slterm-close-v2");
    hash_field(&mut hasher, close_id.as_bytes());
    match scope {
        CloseScope::Panels { project_id } => {
            hash_field(&mut hasher, b"panels");
            hash_field(&mut hasher, project_id.to_string().as_bytes());
        }
        CloseScope::Project { project_id } => {
            hash_field(&mut hasher, b"project");
            hash_field(&mut hasher, project_id.to_string().as_bytes());
        }
        CloseScope::ApplicationExit => hash_field(&mut hasher, b"application-exit"),
        CloseScope::UpdateHandoff => hash_field(&mut hasher, b"update-handoff"),
    }
    hash_field(&mut hasher, store_epoch.as_bytes());
    for object in objects {
        match object.id {
            CloseTarget::Terminal(id) => {
                hash_field(&mut hasher, b"terminal");
                hash_field(&mut hasher, id.to_string().as_bytes());
            }
            CloseTarget::Document(id) => {
                hash_field(&mut hasher, b"document");
                hash_field(&mut hasher, id.to_string().as_bytes());
            }
        }
        hasher.update(object.generation.to_be_bytes());
        let decision = match object.decision {
            CloseDecision::Save => 0,
            CloseDecision::Discard => 1,
            CloseDecision::NotRequired => 2,
        };
        hasher.update([decision]);
    }
    hasher.finalize().into()
}

fn hash_field(hasher: &mut Sha256, field: &[u8]) {
    hasher.update((field.len() as u64).to_be_bytes());
    hasher.update(field);
}

impl AppRoot {
    pub(super) fn close_focused_terminal_from_request(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Option<TerminalRecord>, AppRootError> {
        self.ensure_not_closing()?;
        if let Some(terminal_id) = self.oldest_unresolved_terminal_close_failure() {
            return self.close_terminal(terminal_id, window, cx).map(Some);
        }
        if let Some(terminal_id) = self.actual_focused_terminal(window, cx)
            && self.terminal_closes.contains_key(&terminal_id)
        {
            return self.close_terminal(terminal_id, window, cx).map(Some);
        }
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.terminal_close_store_epoch()?;
        self.sync_focus(window, cx);
        let project_id = self.active_project()?;
        let panel_id = self
            .focused_panel(project_id, cx)
            .ok_or(AppRootError::MissingPanel)?;
        let terminal_id = self
            .terminal_identity(panel_id, cx)
            .filter(|terminal_id| {
                self.snapshot
                    .terminal(*terminal_id)
                    .is_some_and(|record| record.project_id() == project_id)
            })
            .ok_or(AppRootError::MissingPanel)?;
        let busy = self.busy_terminals_for_views(
            &[ViewKey::Terminal {
                project_id,
                terminal_id,
            }],
            cx,
        );
        if !busy.is_empty() {
            self.open_terminal_close_confirm(
                busy,
                super::TerminalCloseResume::Focused { terminal_id },
                window,
                cx,
            )?;
            return Ok(None);
        }
        self.close_terminal(terminal_id, window, cx).map(Some)
    }

    pub(crate) fn close_terminal(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<TerminalRecord, AppRootError> {
        if let Some(batch_id) = self.terminal_close_batch_members.get(&id).copied() {
            return self.close_batch_member(batch_id, id, window, cx);
        }
        if self.project_writer.is_none() {
            self.close_terminal_in_memory(id, window, cx)
        } else {
            self.close_terminal_persisted(id, window, cx)
        }
    }
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    fn scope() -> CloseScope {
        CloseScope::Panels {
            project_id: slterm_workspace::ProjectId::from_uuid(uuid::Uuid::now_v7()).unwrap(),
        }
    }

    fn objects() -> Vec<CloseObject<CloseTarget>> {
        vec![CloseObject {
            id: CloseTarget::Terminal(TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap()),
            generation: 17,
            decision: CloseDecision::NotRequired,
        }]
    }

    #[test]
    fn stop_panic_diagnostic_never_echoes_payload() {
        let diagnostic = terminal_stop_panic_diagnostic();
        assert_eq!(diagnostic, "terminal PTY worker terminated abnormally");
        assert!(!diagnostic.contains("sensitive-test-panic-payload"));
    }

    #[test]
    fn fingerprint_binds_close_scope_epoch_and_object_facts() {
        let scope = scope();
        let objects = objects();
        let baseline = close_fingerprint("close-a", &scope, "epoch-a", &objects);
        assert_ne!(baseline, [0; 32]);
        assert_ne!(
            baseline,
            close_fingerprint("close-b", &scope, "epoch-a", &objects)
        );
        assert_ne!(
            baseline,
            close_fingerprint("close-a", &scope, "epoch-b", &objects)
        );
        let other_scope = CloseScope::Panels {
            project_id: slterm_workspace::ProjectId::from_uuid(uuid::Uuid::now_v7()).unwrap(),
        };
        assert_ne!(
            baseline,
            close_fingerprint("close-a", &other_scope, "epoch-a", &objects)
        );
        let mut changed = objects.clone();
        changed[0].id = CloseTarget::Terminal(TerminalId::from_uuid(uuid::Uuid::now_v7()).unwrap());
        assert_ne!(
            baseline,
            close_fingerprint("close-a", &scope, "epoch-a", &changed)
        );
        let mut changed = objects.clone();
        changed[0].generation += 1;
        assert_ne!(
            baseline,
            close_fingerprint("close-a", &scope, "epoch-a", &changed)
        );
        let mut changed = objects;
        changed[0].decision = CloseDecision::Discard;
        assert_ne!(
            baseline,
            close_fingerprint("close-a", &scope, "epoch-a", &changed)
        );
    }
}
