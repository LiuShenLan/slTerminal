//! 应用退出的局部关闭段：保存决定先结算，一次快照提交后停止 PTY 并移交终局冲刷。

use gpui::{Context, Window};
use slterm_document::DocumentId;
use slterm_workspace::{CloseDecision, DocumentCloseEntry};

use super::AppRoot;
use super::close_failure::CloseFailureStage;
use super::task_service::TaskId;
use crate::app_shell::FinalShutdownOutcome;
use crate::app_shell::global_close::{GlobalCloseError, GlobalCloseRequestError};
use crate::persistence::workspace_writer::WorkspaceWriterClient;

/// 关闭被拒绝的封闭原因；调用方据此给出 typed 提示或决定面。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CloseRejectReason {
    DecisionRequired,
    UnfinishedCloseFacts,
    InProgress,
    InFlightWork,
    WriteUnavailable,
    WriteFailed,
    Internal,
}

/// 应用关闭启动结果：同步完成、异步推进、等待在途工作或未开始。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApplicationCloseStart {
    Completed,
    Started,
    Deferred,
    Rejected(CloseRejectReason),
}

/// 关窗入口的结构化结果；原生关窗回调按 Completed 映射为 true。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseRequestResult {
    Completed,
    Started,
    Deferred,
    Rejected(CloseRejectReason),
}

/// 应用关闭的进程内阶段；失败只在本进程保留供显式重试或强制退出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApplicationCloseStage {
    Saving,
    Committing,
    StoppingPty,
    StopServices,
    Failed(CloseFailureStage),
    Completed,
}

impl ApplicationCloseStage {
    pub(super) const fn failure_stage(self) -> Option<CloseFailureStage> {
        match self {
            Self::Failed(stage) => Some(stage),
            Self::Saving
            | Self::Committing
            | Self::StoppingPty
            | Self::StopServices
            | Self::Completed => None,
        }
    }
}

pub(super) struct ApplicationClose {
    pub(super) stage: ApplicationCloseStage,
    pub(super) window: gpui::AnyWindowHandle,
    pub(super) decisions: std::collections::BTreeMap<DocumentId, CloseDecision>,
    pub(super) document_close: Vec<DocumentCloseEntry>,
    /// 决定面选择丢弃的 Hooks 草稿，在提交成功后落地。
    pub(super) hooks_discard: bool,
    pub(super) hooks_discard_applied: bool,
    /// 恢复失败会话不得用内存空布局覆盖持久快照。
    skip_snapshot_commit: bool,
}

impl AppRoot {
    /// 重启意图只在本次显式关闭真正完成时转为进程级请求；撤回时同步清理。
    pub(super) fn clear_restart_after_close(&mut self) {
        self.restart_after_close = false;
        crate::app_shell::clear_restart_request();
    }

    pub(super) fn complete_restart_after_close(&mut self) {
        if std::mem::take(&mut self.restart_after_close) {
            crate::app_shell::request_restart();
        }
    }

    pub(super) fn start_application_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> CloseRequestResult {
        let result = self.start_application_close_inner(window, cx);
        if matches!(result, CloseRequestResult::Rejected(_)) {
            self.clear_restart_after_close();
        }
        result
    }

    fn start_application_close_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> CloseRequestResult {
        if self.force_exit_prompt != super::close_failure::ForceExitPrompt::Normal {
            return CloseRequestResult::Rejected(CloseRejectReason::InProgress);
        }
        if self.hook_drafts.dirty_drafts().next().is_some() {
            if let Err(error) = self.open_application_close_decision(window, cx) {
                log::warn!("应用关闭决定面打开失败: {error:?}");
                super::events::notify_hooks_draft_close_pending(cx);
            }
            return CloseRequestResult::Rejected(CloseRejectReason::DecisionRequired);
        }
        match self.start_application_close_with_decisions(Default::default(), true, window, cx) {
            Ok(ApplicationCloseStart::Completed) => CloseRequestResult::Completed,
            Ok(ApplicationCloseStart::Started) => CloseRequestResult::Started,
            Ok(ApplicationCloseStart::Deferred) => CloseRequestResult::Deferred,
            Ok(ApplicationCloseStart::Rejected(reason)) => CloseRequestResult::Rejected(reason),
            Err(slterm_workspace::DocumentCloseError::MissingDecision(_)) => {
                log::warn!("application close requires document decisions");
                if let Err(open_error) = self.open_application_close_decision(window, cx) {
                    log::warn!("应用关闭决定面打开失败: {open_error:?}");
                    super::events::notify_close_rejected(CloseRejectReason::Internal, cx);
                }
                CloseRequestResult::Rejected(CloseRejectReason::DecisionRequired)
            }
            Err(error) => {
                log::warn!("application close failed before start: {error}");
                super::events::notify_close_rejected(CloseRejectReason::Internal, cx);
                CloseRequestResult::Rejected(CloseRejectReason::Internal)
            }
        }
    }

    /// 应用关闭决定面：脏文档列表与 Hooks 草稿事实同一时刻从布局派生。
    fn open_application_close_decision(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let closing = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .collect::<Vec<_>>();
        let dirty_documents = match self.dirty_documents_for_views(&closing) {
            Ok(documents) => documents,
            Err(error) => {
                log::warn!("应用关闭脏文档收集失败: {error}");
                super::events::notify_close_rejected(CloseRejectReason::Internal, cx);
                return Ok(());
            }
        };
        let hooks_dirty = self.hook_drafts.dirty_drafts().next().is_some();
        self.open_close_decision(
            super::close_decision::CloseDecisionScope::Application,
            dirty_documents,
            Vec::new(),
            hooks_dirty,
            window,
            cx,
        )
    }

    /// 带显式 Document 决定的应用关闭；缺决定只返回错误，不弹任何交互。
    pub(super) fn start_application_close_with_decisions(
        &mut self,
        decisions: std::collections::BTreeMap<DocumentId, CloseDecision>,
        defer_on_inflight: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<ApplicationCloseStart, slterm_workspace::DocumentCloseError> {
        self.start_application_close_with_decisions_and_hooks(
            decisions,
            defer_on_inflight,
            false,
            window,
            cx,
        )
    }

    pub(super) fn start_application_close_with_decisions_and_hooks(
        &mut self,
        decisions: std::collections::BTreeMap<DocumentId, CloseDecision>,
        defer_on_inflight: bool,
        discard_hooks: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<ApplicationCloseStart, slterm_workspace::DocumentCloseError> {
        if self.force_exit_prompt != super::close_failure::ForceExitPrompt::Normal {
            return Ok(ApplicationCloseStart::Rejected(
                CloseRejectReason::InProgress,
            ));
        }
        if let Some(close) = self.application_close.as_mut() {
            if matches!(close.stage, ApplicationCloseStage::Failed(_)) {
                for (id, decision) in decisions {
                    if decision != CloseDecision::NotRequired {
                        close.decisions.insert(id, decision);
                    }
                }
                if discard_hooks {
                    close.hooks_discard = true;
                }
                self.retry_application_close(cx);
                return Ok(ApplicationCloseStart::Started);
            }
            return Ok(ApplicationCloseStart::Rejected(
                CloseRejectReason::InProgress,
            ));
        }
        if self.pending_application_close.is_some() {
            return Ok(if defer_on_inflight {
                ApplicationCloseStart::Deferred
            } else {
                ApplicationCloseStart::Rejected(CloseRejectReason::InProgress)
            });
        }
        if self.close_in_progress {
            return Ok(ApplicationCloseStart::Rejected(
                CloseRejectReason::InProgress,
            ));
        }
        if self.has_inflight_document_work() {
            if !defer_on_inflight {
                return Ok(ApplicationCloseStart::Rejected(
                    CloseRejectReason::InFlightWork,
                ));
            }
            self.pending_application_close = Some(window.window_handle());
            self.pending_application_close_decisions = decisions;
            self.pending_application_close_hooks_discard = discard_hooks;
            self.close_in_progress = true;
            return Ok(ApplicationCloseStart::Deferred);
        }
        if self.close_failure_key().is_some() {
            return Ok(ApplicationCloseStart::Rejected(
                CloseRejectReason::UnfinishedCloseFacts,
            ));
        }
        if !self.terminal_closes.is_empty()
            || !self.terminal_close_batches.is_empty()
            || !self.project_closes.is_empty()
        {
            if !defer_on_inflight {
                return Ok(ApplicationCloseStart::Rejected(
                    CloseRejectReason::InProgress,
                ));
            }
            self.pending_application_close = Some(window.window_handle());
            self.pending_application_close_decisions = decisions;
            self.pending_application_close_hooks_discard = discard_hooks;
            self.close_in_progress = true;
            return Ok(ApplicationCloseStart::Deferred);
        }
        let entries = self.collect_application_documents(decisions.clone(), cx)?;
        let mut effective = decisions;
        for entry in &entries {
            if matches!(entry.decision, CloseDecision::Save | CloseDecision::Discard) {
                effective.insert(entry.document_id, entry.decision);
            }
        }
        let Some(writer) = self.project_writer.clone() else {
            if entries
                .iter()
                .any(|entry| entry.decision == CloseDecision::Save)
            {
                return Ok(ApplicationCloseStart::Rejected(
                    CloseRejectReason::WriteUnavailable,
                ));
            }
            self.close_in_progress = true;
            self.close_completed = true;
            if discard_hooks {
                self.discard_all_hooks_drafts_for_close(cx);
            }
            self.cancel_update_install();
            self.complete_restart_after_close();
            window.remove_window();
            return Ok(ApplicationCloseStart::Completed);
        };
        let has_save = entries
            .iter()
            .any(|entry| entry.decision == CloseDecision::Save);
        let skip_snapshot_commit = self.project_snapshot_recovery_failed;
        self.hook_exit_ran = false;
        self.application_close = Some(ApplicationClose {
            stage: if has_save {
                ApplicationCloseStage::Saving
            } else {
                ApplicationCloseStage::Committing
            },
            window: window.window_handle(),
            decisions: effective,
            document_close: entries,
            hooks_discard: discard_hooks,
            hooks_discard_applied: false,
            skip_snapshot_commit,
        });
        self.close_in_progress = true;
        self.sidebar_drag = None;
        self.side_button_drag = None;
        self.split_drag = None;
        let snapshot = self.snapshot.clone();
        if let Err(error) =
            self.side_view_persistence
                .submit_final_states(&self.side_views, &snapshot, cx)
        {
            self.application_close = None;
            self.close_in_progress = false;
            self.side_view_persistence
                .resume_checkpoint_for_close_retry(&self.side_views, cx);
            log::warn!("application close final-state handoff failed: {error}");
            super::events::notify_workspace_write_failed(cx);
            return Ok(ApplicationCloseStart::Rejected(
                CloseRejectReason::WriteFailed,
            ));
        }
        if has_save {
            self.start_application_save(cx);
        } else if skip_snapshot_commit {
            self.skip_application_snapshot_commit(cx);
        } else {
            self.start_application_commit(writer, cx);
        }
        Ok(ApplicationCloseStart::Started)
    }

    fn has_inflight_document_work(&self) -> bool {
        self.documents.ids().any(|id| {
            self.tasks.is_registered(TaskId::DocumentSave(id))
                || self.tasks.is_registered(TaskId::DocumentExternal(id))
        }) || !self.pending_document_relocations.is_empty()
            || !self.pending_document_refreshes.is_empty()
    }

    pub(super) fn resume_pending_application_close(&mut self, cx: &mut Context<'_, Self>) {
        let Some(window) = self.pending_application_close else {
            return;
        };
        if self.has_inflight_document_work()
            || self.close_failure_key().is_some()
            || !self.terminal_closes.is_empty()
            || !self.terminal_close_batches.is_empty()
            || !self.project_closes.is_empty()
        {
            return;
        }
        self.pending_application_close = None;
        self.close_in_progress = false;
        let decisions = std::mem::take(&mut self.pending_application_close_decisions);
        let discard_hooks = std::mem::take(&mut self.pending_application_close_hooks_discard);
        let root = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = root.update(cx, |root, cx| {
                    root.resume_application_close_after_inflight(
                        decisions,
                        discard_hooks,
                        window,
                        cx,
                    );
                });
            });
        });
    }

    /// Deferred 恢复入口：传播关闭错误，缺决定时重新打开决定面。
    fn resume_application_close_after_inflight(
        &mut self,
        decisions: std::collections::BTreeMap<DocumentId, CloseDecision>,
        discard_hooks: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match self.start_application_close_with_decisions_and_hooks(
            decisions,
            true,
            discard_hooks,
            window,
            cx,
        ) {
            Ok(ApplicationCloseStart::Rejected(reason)) => {
                self.clear_restart_after_close();
                self.notify_close_rejected(reason, cx);
            }
            Ok(_) => {}
            Err(slterm_workspace::DocumentCloseError::MissingDecision(_)) => {
                if let Err(error) = self.open_application_close_decision(window, cx) {
                    log::warn!("Deferred 应用关闭重新取决定失败: {error:?}");
                    self.notify_close_rejected(CloseRejectReason::Internal, cx);
                }
            }
            Err(error) => {
                log::warn!("Deferred 应用关闭恢复失败: {error}");
                self.notify_close_rejected(CloseRejectReason::Internal, cx);
            }
        }
    }

    fn collect_application_documents(
        &mut self,
        mut decisions: std::collections::BTreeMap<DocumentId, CloseDecision>,
        cx: &gpui::App,
    ) -> Result<Vec<DocumentCloseEntry>, slterm_workspace::DocumentCloseError> {
        decisions.retain(|id, _| {
            self.documents
                .session(*id)
                .is_some_and(|session| session.is_dirty())
        });
        self.sync_document_autosave_enabled(cx);
        let closing = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .collect::<Vec<_>>();
        let scope_documents = slterm_workspace::documents_in_views(&closing);
        for id in self.document_autosave.on_exit(&self.documents) {
            if scope_documents.contains(&id) && !self.document_autosave_blocked(id) {
                decisions.entry(id).or_insert(CloseDecision::Save);
            }
        }
        slterm_workspace::collect_document_close(
            &self.snapshot,
            &self.documents,
            &closing,
            &decisions,
        )
    }

    /// 失败重试前按当前布局与已有决定重收集；新变脏正文缺决定时重开决定面。
    fn recollect_application_close(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(decisions) = self
            .application_close
            .as_ref()
            .map(|close| close.decisions.clone())
        else {
            return false;
        };
        let entries = match self.collect_application_documents(decisions.clone(), cx) {
            Ok(entries) => entries,
            Err(slterm_workspace::DocumentCloseError::MissingDecision(_)) => {
                log::warn!("application close recollect requires document decisions");
                self.reopen_application_close_decision(cx);
                return false;
            }
            Err(error) => {
                log::warn!("application close recollect failed: {error}");
                super::events::notify_close_rejected(CloseRejectReason::Internal, cx);
                return false;
            }
        };
        let has_save = entries
            .iter()
            .any(|entry| entry.decision == CloseDecision::Save);
        let Some(close) = self.application_close.as_mut() else {
            return false;
        };
        let mut effective = decisions;
        for entry in &entries {
            if matches!(entry.decision, CloseDecision::Save | CloseDecision::Discard) {
                effective.insert(entry.document_id, entry.decision);
            }
        }
        close.decisions = effective;
        close.document_close = entries;
        close.stage = if has_save {
            ApplicationCloseStage::Saving
        } else {
            ApplicationCloseStage::Committing
        };
        true
    }

    /// 重收集缺少决定：在下一次事件中按最新布局重开决定面，避免重入。
    fn reopen_application_close_decision(&mut self, cx: &mut Context<'_, Self>) {
        let Some(window) = self.application_close.as_ref().map(|close| close.window) else {
            return;
        };
        let entity = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                entity.update(cx, |root, cx| {
                    if let Err(error) = root.open_application_close_decision(window, cx) {
                        log::warn!("应用关闭重新取决定失败: {error:?}");
                        super::events::notify_close_rejected(CloseRejectReason::Internal, cx);
                    }
                });
            });
        });
    }

    pub(super) fn retry_application_close(&mut self, cx: &mut Context<'_, Self>) {
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        let Some(stage) = close.stage.failure_stage() else {
            return;
        };
        match stage {
            CloseFailureStage::Save | CloseFailureStage::CommitState => {
                if !self.recollect_application_close(cx) {
                    self.clear_restart_after_close();
                    self.close_in_progress = false;
                    cx.notify();
                    return;
                }
            }
            CloseFailureStage::StopServices | CloseFailureStage::CommitCleanShutdown => {
                if let Some(close) = self.application_close.as_mut() {
                    close.stage = ApplicationCloseStage::StopServices;
                }
            }
        }
        self.close_in_progress = true;
        self.drive_application_close(cx);
        cx.notify();
    }

    fn drive_application_close(&mut self, cx: &mut Context<'_, Self>) {
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        match close.stage {
            ApplicationCloseStage::Saving => {
                if !self.tasks.is_registered(TaskId::CloseFlush) {
                    self.start_application_save(cx);
                }
            }
            ApplicationCloseStage::Committing => {
                if self.tasks.is_registered(TaskId::CloseFlush) {
                    return;
                }
                if self
                    .application_close
                    .as_ref()
                    .is_some_and(|close| close.skip_snapshot_commit)
                {
                    self.skip_application_snapshot_commit(cx);
                    return;
                }
                let Some(writer) = self.project_writer.clone() else {
                    self.fail_application_close_stage(CloseFailureStage::CommitState, cx);
                    return;
                };
                self.start_application_commit(writer, cx);
            }
            ApplicationCloseStage::StoppingPty => {
                if !self.tasks.is_registered(TaskId::CloseFlush) {
                    self.start_application_stop(cx);
                }
            }
            ApplicationCloseStage::StopServices => {
                let window = close.window;
                if !self.hook_exit_ran {
                    self.begin_hook_exit(false, cx);
                    return;
                }
                if self.tasks.is_registered(TaskId::CloseFlush) {
                    return;
                }
                if let Some(writer) = self.project_writer.clone() {
                    self.start_close_flush(writer, window, cx);
                }
            }
            ApplicationCloseStage::Failed(_) | ApplicationCloseStage::Completed => {}
        }
    }

    /// 恢复失败会话不覆盖持久快照：只等待设置落盘后直接进入 PTY 停止段。
    fn skip_application_snapshot_commit(&mut self, cx: &mut Context<'_, Self>) {
        if self.flush_settings_or_wait_for_close(cx) {
            return;
        }
        let discard_hooks = self
            .application_close
            .as_ref()
            .is_some_and(|close| close.hooks_discard && !close.hooks_discard_applied);
        if discard_hooks {
            if let Some(close) = self.application_close.as_mut() {
                close.hooks_discard_applied = true;
            }
            self.discard_all_hooks_drafts_for_close(cx);
        }
        if let Some(close) = self.application_close.as_mut() {
            close.stage = ApplicationCloseStage::StoppingPty;
        }
        self.start_application_stop(cx);
    }

    /// 待写设置先于文档保存与提交落盘；在途或失败时返回 true 让关闭等待/停住。
    fn flush_settings_or_wait_for_close(&mut self, cx: &mut Context<'_, Self>) -> bool {
        if !self.settings.is_saving() && self.settings.pending_len() == 0 {
            return false;
        }
        if !self.settings.is_saving() {
            self.settings.retry_pending(std::time::Instant::now());
            self.poll_settings_save(cx);
        }
        if self.settings.is_saving() {
            return true;
        }
        let failure_stage = self
            .application_close
            .as_ref()
            .map(|close| match close.stage {
                ApplicationCloseStage::Committing => CloseFailureStage::CommitState,
                ApplicationCloseStage::StopServices => CloseFailureStage::StopServices,
                _ => CloseFailureStage::Save,
            })
            .unwrap_or(CloseFailureStage::Save);
        if let Some(close) = self.application_close.as_mut()
            && matches!(
                close.stage,
                ApplicationCloseStage::Saving | ApplicationCloseStage::Committing
            )
        {
            close.stage = ApplicationCloseStage::Failed(failure_stage);
        }
        self.surface_application_close_failure(cx);
        super::events::notify_settings_write_failed(cx);
        true
    }

    fn start_application_save(&mut self, cx: &mut Context<'_, Self>) {
        if self.tasks.is_registered(TaskId::CloseFlush)
            || self.tasks.is_registered(TaskId::SettingsImport)
        {
            return;
        }
        if self.flush_settings_or_wait_for_close(cx) {
            return;
        }
        let Some(entries) = self
            .application_close
            .as_ref()
            .map(|close| close.document_close.clone())
        else {
            return;
        };
        let grants = self.document_close_grants(&entries);
        let prepared = crate::app_shell::document_close::prepare_document_save_stage(
            &mut self.documents,
            &entries,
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
        let registration = self.tasks.register_with_new(TaskId::CloseFlush, move || {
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
                    root.finish_application_save(entries, failures, writes, cx);
                });
            })
        });
        if registration.is_err() {
            for (id, generation) in pending {
                let _ = self.documents.fail_save(id, generation);
            }
            if let Some(close) = self.application_close.as_mut() {
                close.stage = ApplicationCloseStage::Failed(CloseFailureStage::Save);
            }
            self.surface_application_close_failure(cx);
            log::warn!("application close save task registration failed");
            cx.notify();
        }
    }

    fn finish_application_save(
        &mut self,
        entries: Vec<DocumentCloseEntry>,
        failures: Vec<crate::app_shell::document_close::DocumentSaveFailure>,
        writes: Vec<crate::app_shell::document_close::DocumentSaveWriteOutcome>,
        cx: &mut Context<'_, Self>,
    ) {
        let result = crate::app_shell::document_close::complete_document_save_stage(
            &mut self.documents,
            failures,
            writes,
        )
        .and_then(|()| {
            crate::app_shell::document_close::validate_document_close_generations(
                &self.documents,
                &entries,
            )
        });
        self.tasks.complete(TaskId::CloseFlush);
        self.sync_snapshots_for_documents(&entries);
        if let Err(failures) = result {
            if let Some(close) = self.application_close.as_mut() {
                close.stage = ApplicationCloseStage::Failed(CloseFailureStage::Save);
            }
            log::warn!("应用退出前的 Document 保存失败: {} 项", failures.len());
            super::events::notify_document_save_error(
                &crate::text_document::SaveError::Io(std::io::Error::other(
                    "应用退出前的文档保存失败",
                )),
                cx,
            );
            self.surface_application_close_failure(cx);
            cx.notify();
            return;
        }
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        if close.stage != ApplicationCloseStage::Saving {
            return;
        }
        if let Some(close) = self.application_close.as_mut() {
            close.stage = ApplicationCloseStage::Committing;
        }
        self.drive_application_close(cx);
        cx.notify();
    }

    fn start_application_commit(
        &mut self,
        writer: WorkspaceWriterClient,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tasks.is_registered(TaskId::CloseFlush) {
            return;
        }
        if self.flush_settings_or_wait_for_close(cx) {
            return;
        }
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        if close.stage != ApplicationCloseStage::Committing {
            return;
        }
        if let Err(failures) = crate::app_shell::document_close::validate_document_close_generations(
            &self.documents,
            &close.document_close,
        ) {
            if let Some(close) = self.application_close.as_mut() {
                close.stage = ApplicationCloseStage::Failed(CloseFailureStage::CommitState);
            }
            self.surface_application_close_failure(cx);
            log::warn!("应用关闭提交前 Document 代次已变化: {} 项", failures.len());
            super::events::notify_document_save_error(
                &crate::text_document::SaveError::Io(std::io::Error::other(
                    "应用关闭提交前的文档代次已变化",
                )),
                cx,
            );
            cx.notify();
            return;
        }
        let snapshot = self.snapshot.clone();
        let response = match writer.commit_project_snapshot(&snapshot) {
            Ok(response) => response,
            Err(error) => {
                if let Some(close) = self.application_close.as_mut() {
                    close.stage = ApplicationCloseStage::Failed(CloseFailureStage::CommitState);
                }
                self.surface_application_close_failure(cx);
                log::warn!("application close commit request failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                return;
            }
        };
        let executor = cx.background_executor().clone();
        let task_cx = &mut *cx;
        let registration = self.tasks.register_with_new(TaskId::CloseFlush, move || {
            let commit = executor.spawn(async move { response.recv() });
            task_cx.spawn(async move |this, cx| {
                let result = commit.await;
                let _ = this.update(cx, |root, cx| {
                    root.finish_application_commit(result, cx);
                });
            })
        });
        if registration.is_err() {
            if let Some(close) = self.application_close.as_mut() {
                close.stage = ApplicationCloseStage::Failed(CloseFailureStage::CommitState);
            }
            self.surface_application_close_failure(cx);
            log::warn!("application close commit task registration failed");
            cx.notify();
        }
    }

    fn finish_application_commit(
        &mut self,
        result: Result<
            Result<(), crate::persistence::project::ProjectStoreError>,
            std::sync::mpsc::RecvError,
        >,
        cx: &mut Context<'_, Self>,
    ) {
        if self.application_close.is_none() {
            return;
        }
        self.tasks.complete(TaskId::CloseFlush);
        match result {
            Ok(Ok(())) => {
                self.delete_all_document_snapshots();
                let discard_hooks = self
                    .application_close
                    .as_ref()
                    .is_some_and(|close| close.hooks_discard && !close.hooks_discard_applied);
                if discard_hooks {
                    if let Some(close) = self.application_close.as_mut() {
                        close.hooks_discard_applied = true;
                    }
                    self.discard_all_hooks_drafts_for_close(cx);
                }
                let Some(close) = self.application_close.as_mut() else {
                    return;
                };
                if close.stage != ApplicationCloseStage::Committing {
                    return;
                }
                close.stage = ApplicationCloseStage::StoppingPty;
                self.start_application_stop(cx);
                cx.notify();
            }
            Ok(Err(error)) => {
                if let Some(close) = self.application_close.as_mut() {
                    close.stage = ApplicationCloseStage::Failed(CloseFailureStage::CommitState);
                }
                self.surface_application_close_failure(cx);
                log::warn!("application close commit failed: {error}");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
            Err(_) => {
                if let Some(close) = self.application_close.as_mut() {
                    close.stage = ApplicationCloseStage::Failed(CloseFailureStage::CommitState);
                }
                self.surface_application_close_failure(cx);
                log::warn!("application close commit receipt disconnected");
                super::events::notify_workspace_write_failed(cx);
                cx.notify();
            }
        }
    }

    fn start_application_stop(&mut self, cx: &mut Context<'_, Self>) {
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        if close.stage != ApplicationCloseStage::StoppingPty {
            return;
        }
        if self.tasks.is_registered(TaskId::CloseFlush) {
            return;
        }
        let terminal_ids = self
            .snapshot
            .terminals()
            .map(|terminal| terminal.id())
            .collect::<Vec<_>>();
        if terminal_ids.is_empty() {
            if let Some(close) = self.application_close.as_mut() {
                close.stage = ApplicationCloseStage::StopServices;
            }
            self.drive_application_close(cx);
            return;
        }
        let registry = std::rc::Rc::clone(&self.terminals);
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with_new(TaskId::CloseFlush, move || {
            let sessions = terminal_ids
                .into_iter()
                .filter_map(|id| super::commands::take_terminal_worker(&registry, id))
                .collect::<Vec<_>>();
            let stop = executor.spawn(async move {
                for session in sessions {
                    if session.shutdown().is_err() {
                        log::warn!("terminal PTY worker terminated abnormally");
                    }
                }
            });
            cx.spawn(async move |this, cx| {
                stop.await;
                let _ = this.update(cx, |root, cx| {
                    root.finish_application_stop(cx);
                });
            })
        });
        if registration.is_err() {
            log::debug!("application PTY stop already scheduled or registration failed");
        }
    }

    fn finish_application_stop(&mut self, cx: &mut Context<'_, Self>) {
        self.tasks.complete(TaskId::CloseFlush);
        let Some(close) = self.application_close.as_mut() else {
            return;
        };
        if close.stage != ApplicationCloseStage::StoppingPty {
            return;
        }
        close.stage = ApplicationCloseStage::StopServices;
        self.drive_application_close(cx);
        cx.notify();
    }

    /// 执行一次退出卸载；完成后回到应用关闭驱动或全局强制关闭。
    pub(super) fn begin_hook_exit(
        &mut self,
        force_after_archive: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let force_generation = force_after_archive.then_some(self.force_exit_generation);
        if force_after_archive {
            self.force_exit_after_hook_exit = true;
        }
        let Some(port) = self.hooks_exit.clone().filter(|_| !self.hook_exit_ran) else {
            if force_generation.is_some_and(|generation| generation != self.force_exit_generation) {
                return;
            }
            self.hook_exit_ran = true;
            if force_after_archive {
                self.start_global_force_exit(cx);
            } else {
                self.drive_application_close(cx);
            }
            return;
        };
        if self.tasks.is_registered(TaskId::HookExitUninstall) {
            return;
        }
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let report = executor
                .spawn(async move { port.shutdown_and_uninstall() })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.finish_hook_exit(report, force_generation, cx);
            });
        });
        if let Err(error) = self.tasks.register_new(TaskId::HookExitUninstall, task) {
            log::warn!("退出卸载任务注册失败: {error:?}");
            if force_generation.is_some_and(|generation| generation != self.force_exit_generation) {
                return;
            }
            self.hook_exit_ran = true;
            if force_after_archive {
                self.start_global_force_exit(cx);
            } else {
                self.drive_application_close(cx);
            }
        }
    }

    fn finish_hook_exit(
        &mut self,
        report: crate::ai_hook::HookExitReport,
        force_generation: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        if force_generation.is_some_and(|generation| generation != self.force_exit_generation) {
            return;
        }
        self.tasks.complete(TaskId::HookExitUninstall);
        self.hook_exit_ran = true;
        super::events::notify_hook_exit_report(&report, cx);
        if force_generation.is_some() {
            if self.force_exit_after_hook_exit {
                self.force_exit_after_hook_exit = false;
                self.start_global_force_exit(cx);
            }
        } else {
            self.drive_application_close(cx);
        }
        cx.notify();
    }

    pub(super) fn start_application_global_close(&mut self, cx: &mut Context<'_, Self>) {
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        if close.stage != ApplicationCloseStage::StopServices {
            return;
        }
        let Some(client) = self.global_close.clone() else {
            return;
        };
        let owner = crate::windowing::focus::window_hwnd(cx);
        let response = match client.request(owner) {
            Ok(response) => response,
            Err(GlobalCloseRequestError::Full) => {
                log::warn!("application global close request queue full");
                self.fail_application_close_stage(CloseFailureStage::StopServices, cx);
                cx.notify();
                return;
            }
            Err(GlobalCloseRequestError::Disconnected) => {
                log::warn!("application global close worker disconnected");
                self.fail_application_close_stage(CloseFailureStage::CommitCleanShutdown, cx);
                self.cx_notify_app(cx);
                return;
            }
        };
        let executor = cx.background_executor().clone();
        let task_cx = &mut *cx;
        let registration = self.tasks.register_with_new(TaskId::CloseFlush, move || {
            let completion = executor.spawn(async move { response.recv() });
            task_cx.spawn(async move |this, cx| {
                let result = completion.await;
                let _ = this.update(cx, |root, cx| {
                    root.finish_application_global(result, cx);
                });
            })
        });
        if registration.is_err() {
            self.fail_application_close_stage(CloseFailureStage::StopServices, cx);
            cx.notify();
        }
    }

    fn cx_notify_app(&mut self, cx: &mut Context<'_, Self>) {
        super::events::notify_workspace_write_failed(cx);
        cx.notify();
    }

    fn finish_application_global(
        &mut self,
        result: Result<Result<FinalShutdownOutcome, GlobalCloseError>, std::sync::mpsc::RecvError>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(close) = self.application_close.as_ref() else {
            return;
        };
        if close.stage != ApplicationCloseStage::StopServices {
            return;
        }
        let window = close.window;
        self.tasks.complete(TaskId::CloseFlush);
        match result {
            Ok(Ok(outcome)) => {
                if let Some(close) = self.application_close.as_mut() {
                    close.stage = ApplicationCloseStage::Completed;
                }
                self.close_in_progress = false;
                self.close_completed = true;
                if outcome == FinalShutdownOutcome::Completed {
                    if let Err(error) = self.finish_update_install() {
                        log::warn!("确认更新安装预约失败: {error}");
                    }
                    self.complete_restart_after_close();
                } else {
                    self.cancel_update_install();
                    self.clear_restart_after_close();
                }
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            Ok(Err(GlobalCloseError::SingleInstanceCleanupFailed)) => {
                log::warn!("application single instance cleanup failed");
                self.fail_application_close_stage(CloseFailureStage::StopServices, cx);
            }
            Ok(Err(GlobalCloseError::Writer(error))) => {
                log::warn!("application global writer shutdown failed: {error}");
                self.fail_application_close_stage(CloseFailureStage::CommitCleanShutdown, cx);
                super::events::notify_workspace_write_failed(cx);
            }
            Err(_) => {
                log::warn!("application global close receipt disconnected");
                self.fail_application_close_stage(CloseFailureStage::CommitCleanShutdown, cx);
                super::events::notify_workspace_write_failed(cx);
            }
        }
        cx.notify();
    }

    /// 应用关闭处于失败且未在途：允许设置入口进入「未完成操作」。
    pub(super) fn application_close_failed(&self) -> bool {
        !self.close_in_progress
            && self
                .application_close
                .as_ref()
                .is_some_and(|close| matches!(close.stage, ApplicationCloseStage::Failed(_)))
    }

    /// 应用关闭 Save 阶段是否正在等待设置写盘结算。
    pub(super) fn application_close_waiting_for_settings(&self) -> bool {
        self.application_close.as_ref().is_some_and(|close| {
            matches!(
                close.stage,
                ApplicationCloseStage::Saving | ApplicationCloseStage::Committing
            )
        }) && !self.tasks.is_registered(TaskId::CloseFlush)
            && !self.tasks.is_registered(TaskId::SettingsImport)
    }

    /// 设置写盘在关闭 Save 阶段失败：显式失败并保留可重试关闭事实。
    pub(super) fn fail_application_close_settings_save(&mut self, cx: &mut Context<'_, Self>) {
        let stage = self
            .application_close
            .as_ref()
            .map(|close| match close.stage {
                ApplicationCloseStage::Committing => CloseFailureStage::CommitState,
                _ => CloseFailureStage::Save,
            })
            .unwrap_or(CloseFailureStage::Save);
        if let Some(close) = self.application_close.as_mut()
            && matches!(
                close.stage,
                ApplicationCloseStage::Saving | ApplicationCloseStage::Committing
            )
        {
            close.stage = ApplicationCloseStage::Failed(stage);
        }
        self.surface_application_close_failure(cx);
        super::events::notify_settings_write_failed(cx);
    }

    /// 设置写盘或导入结算完成后，若关闭仍在等待则继续推进。
    pub(super) fn resume_application_close_after_settings(&mut self, cx: &mut Context<'_, Self>) {
        if self.application_close_waiting_for_settings() {
            self.drive_application_close(cx);
        }
    }

    pub(super) fn fail_application_close_stage(
        &mut self,
        stage: CloseFailureStage,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(close) = self.application_close.as_mut()
            && close.stage != ApplicationCloseStage::Completed
        {
            close.stage = ApplicationCloseStage::Failed(stage);
        }
        self.surface_application_close_failure(cx);
        cx.notify();
    }

    fn surface_application_close_failure(&mut self, cx: &mut Context<'_, Self>) {
        self.close_in_progress = false;
        self.cancel_update_install();
        self.clear_restart_after_close();
        self.side_view_persistence
            .resume_checkpoint_for_close_retry(&self.side_views, cx);
        super::events::raise_close_failure_taskbar();
    }
}
