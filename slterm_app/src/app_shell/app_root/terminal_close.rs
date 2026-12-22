//! 单终端局部关闭：工作区快照一次提交成功后，后台回收 PTY 并销毁 Panel。

use std::collections::BTreeSet;

use gpui::{AnyWindowHandle, App, Context, Window};
use slterm_workspace::{PanelId, ProjectId, ProjectSnapshot, TerminalId, TerminalRecord, ViewKey};

use super::AppRoot;
use super::close_failure::{CloseFailureStage, CloseOperationPhase};
use super::commands::AppRootError;
use super::task_service::TaskId;

pub(super) struct LocalTerminalClose {
    pub(super) record: TerminalRecord,
    pub(super) panel_id: PanelId,
    pub(super) phase: CloseOperationPhase,
    pub(super) initiation_sequence: u64,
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

    /// 无 writer 的内存测试根直接完成同一内存提交与清理顺序。
    pub(super) fn close_terminal_in_memory(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<TerminalRecord, AppRootError> {
        self.ensure_not_closing()?;
        if let Some(close) = self.terminal_closes.get(&id) {
            let record = close.record.clone();
            match close.phase {
                CloseOperationPhase::Saving | CloseOperationPhase::Committing => {
                    return Err(AppRootError::TerminalCloseRunning);
                }
                CloseOperationPhase::Failed(_) => {
                    let panel_id = close.panel_id;
                    let project_id = record.project_id();
                    let (candidate, _) = self.snapshot.without_terminal(id)?;
                    self.terminal_closes.remove(&id);
                    self.complete_terminal_close_success(
                        id, project_id, panel_id, candidate, window, cx,
                    );
                    return Ok(record);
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
        self.complete_terminal_close_success(id, project_id, panel_id, candidate, window, cx);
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
            match close.phase {
                CloseOperationPhase::Saving | CloseOperationPhase::Committing => {
                    return Err(AppRootError::TerminalCloseRunning);
                }
                CloseOperationPhase::Failed(_) => {
                    self.retry_terminal_close_persisted(id, window, cx)?;
                    return Ok(record);
                }
            }
        }
        self.ensure_project_snapshot_recovery_allowed()?;
        self.ensure_project_snapshot_command_allowed()?;
        let record = self
            .snapshot
            .terminal(id)
            .cloned()
            .ok_or(slterm_workspace::ProjectSnapshotError::MissingTerminal(id))?;
        let project_id = record.project_id();
        let (panel_id, _terminal) = self
            .terminal_panel(project_id, id, cx)
            .ok_or(AppRootError::MissingPanel)?;
        self.sync_focus(window, cx);
        let (candidate, _) = self.snapshot.without_terminal(id)?;
        let initiation_sequence = self.allocate_terminal_close_sequence()?;
        self.terminal_closes.insert(
            id,
            LocalTerminalClose {
                record: record.clone(),
                panel_id,
                phase: CloseOperationPhase::Committing,
                initiation_sequence,
            },
        );
        let window_handle = window.window_handle();
        if let Err(error) = self.start_terminal_commit(id, candidate, window_handle, cx) {
            if let Some(close) = self.terminal_closes.get_mut(&id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
            }
            self.resume_deferred_project_snapshot();
            return Err(error);
        }
        Ok(record)
    }

    fn retry_terminal_close_persisted(
        &mut self,
        id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(close) = self.terminal_closes.get(&id) else {
            return Err(AppRootError::MissingPanel);
        };
        if close.phase.is_in_flight() {
            return Err(AppRootError::TerminalCloseRunning);
        }
        if close.phase.failure_stage().is_none() {
            return Err(AppRootError::TerminalCloseState);
        }
        let (candidate, _) = self.snapshot.without_terminal(id)?;
        if let Some(close) = self.terminal_closes.get_mut(&id) {
            close.phase = CloseOperationPhase::Committing;
        }
        let window_handle = window.window_handle();
        if let Err(error) = self.start_terminal_commit(id, candidate, window_handle, cx) {
            if let Some(close) = self.terminal_closes.get_mut(&id) {
                close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
            }
            self.resume_deferred_project_snapshot();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn start_terminal_commit(
        &mut self,
        id: TerminalId,
        candidate: ProjectSnapshot,
        window: AnyWindowHandle,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let writer = self
            .project_writer
            .clone()
            .ok_or(AppRootError::WorkspaceEpochUnavailable)?;
        let response = writer
            .commit_project_snapshot(&candidate)
            .map_err(AppRootError::TerminalCloseWriter)?;
        let executor = cx.background_executor().clone();
        let task_id = TaskId::TerminalClose(id);
        let registration_result = self.tasks.register_with_new(task_id, move || {
            let commit = executor.spawn(async move { response.recv() });
            cx.spawn(async move |this, cx| {
                let result = commit.await;
                let completion = this.clone();
                let updated = window.downcast::<gpui_component::Root>().map(|window| {
                    window.update(cx, |_, window, cx| {
                        completion.update(cx, |root, cx| {
                            root.finish_terminal_commit(id, result, window, cx)
                        })
                    })
                });
                if !matches!(updated, Some(Ok(Ok(())))) {
                    let _ = this.update(cx, |root, _cx| root.fail_terminal_commit(id));
                }
            })
        });
        if registration_result.is_err() {
            return Err(AppRootError::TerminalCloseState);
        }
        Ok(())
    }

    fn finish_terminal_commit(
        &mut self,
        id: TerminalId,
        result: Result<
            Result<(), crate::persistence::project::ProjectStoreError>,
            std::sync::mpsc::RecvError,
        >,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.terminal_closes.get(&id) else {
            return;
        };
        if close.phase != CloseOperationPhase::Committing {
            return;
        }
        self.tasks.complete(TaskId::TerminalClose(id));
        match result {
            Ok(Ok(())) => {
                let Some(close) = self.terminal_closes.remove(&id) else {
                    return;
                };
                let project_id = close.record.project_id();
                let panel_id = close.panel_id;
                // 已提交快照为准；从最新内存快照重算，保留提交期间其他变化。
                let candidate = match self.snapshot.without_terminal(id) {
                    Ok((candidate, _)) => candidate,
                    Err(error) => {
                        log::warn!("terminal close memory snapshot reconcile failed: {error}");
                        self.snapshot.clone()
                    }
                };
                self.complete_terminal_close_success(
                    id, project_id, panel_id, candidate, window, cx,
                );
                cx.notify();
            }
            Ok(Err(error)) => {
                if let Some(close) = self.terminal_closes.get_mut(&id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("terminal close commit failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                if let Some(close) = self.terminal_closes.get_mut(&id) {
                    close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
                }
                self.resume_deferred_project_snapshot();
                log::warn!("terminal close commit receipt disconnected");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
        }
    }

    fn fail_terminal_commit(&mut self, id: TerminalId) {
        if let Some(close) = self.terminal_closes.get_mut(&id)
            && close.phase == CloseOperationPhase::Committing
        {
            close.phase = CloseOperationPhase::Failed(CloseFailureStage::CommitState);
        }
        self.resume_deferred_project_snapshot();
    }

    fn complete_terminal_close_success(
        &mut self,
        id: TerminalId,
        project_id: ProjectId,
        panel_id: PanelId,
        candidate: ProjectSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let divider_focus_removed =
            self.focused_split_divider_removed(project_id, &candidate, window, cx);
        let preferred_panel = self.preferred_close_panel(project_id, &[panel_id], &candidate, cx);
        self.commit_project_snapshot(candidate, cx);
        self.detach_panels(
            project_id,
            &[panel_id],
            preferred_panel,
            divider_focus_removed,
            window,
            cx,
        );
        if let Some(project) = self.projects.get(&project_id) {
            project.update(cx, |project, _| {
                project.panels.remove(&panel_id);
                if project.focused_panel == Some(panel_id) {
                    project.focused_panel = None;
                }
            });
        }
        self.forget_panel_runtime(panel_id, cx);
        self.discard_panel_hooks_for_close(panel_id, cx);
        self.retire_terminal_workers([id], TaskId::TerminalClose(id), cx);
        cx.notify();
    }

    /// PTY join 只在后台执行体进行；提交成功后的回收失败不回滚已提交快照。
    pub(super) fn retire_terminal_workers(
        &mut self,
        terminal_ids: impl IntoIterator<Item = TerminalId>,
        task_id: TaskId,
        cx: &mut Context<'_, Self>,
    ) {
        let terminal_ids = terminal_ids.into_iter().collect::<Vec<_>>();
        let has_workers = {
            let registry = self.terminals.borrow();
            terminal_ids
                .iter()
                .any(|terminal_id| registry.target(*terminal_id).is_some())
        };
        if !has_workers {
            return;
        }
        let registry = std::rc::Rc::clone(&self.terminals);
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with_new(task_id, move || {
            let sessions = terminal_ids
                .into_iter()
                .filter_map(|terminal_id| {
                    super::commands::take_terminal_worker(&registry, terminal_id)
                })
                .collect::<Vec<_>>();
            let stop = executor.spawn(async move {
                for session in sessions {
                    if session.shutdown().is_err() {
                        log::warn!("{}", terminal_stop_panic_diagnostic());
                    }
                }
            });
            cx.spawn(async move |this, cx| {
                stop.await;
                let _ = this.update(cx, |root, _cx| root.tasks.complete(task_id));
            })
        });
        if registration.is_err() {
            log::warn!("terminal PTY retirement task registration failed");
        }
    }

    /// 单视图与批量关闭共用一次焦点恢复；批量先排除全部目标再选择剩余面板。
    pub(super) fn detach_panels(
        &mut self,
        project_id: ProjectId,
        panels: &[PanelId],
        preferred_panel: Option<PanelId>,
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

    /// 面板退出运行面：AgentHub 关联与 pane 级任务栏进度一并清理。
    pub(super) fn forget_panel_runtime(&mut self, panel_id: PanelId, cx: &mut App) {
        let pane = crate::gpui_terminal::PaneId(panel_id.sequence());
        self.agents.remove(pane);
        crate::notify::clear_taskbar_for(pane, crate::windowing::focus::window_hwnd(cx));
    }
}

fn terminal_stop_panic_diagnostic() -> &'static str {
    "terminal PTY worker terminated abnormally"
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
mod tests {
    use super::*;

    #[test]
    fn stop_panic_diagnostic_never_echoes_payload() {
        let diagnostic = terminal_stop_panic_diagnostic();
        assert_eq!(diagnostic, "terminal PTY worker terminated abnormally");
        assert!(!diagnostic.contains("sensitive-test-panic-payload"));
    }
}
