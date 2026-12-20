//! 关闭失败决定面：列出全部未完成关闭事实并复用既有重试命令。
//!
//! 决定面只描述事实与动作；保存、快照提交、PTY 停止与清理仍由各作用域
//! 既有命令链执行，本模块不另建关闭通道。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_workspace::ClosePhase;

use super::AppRoot;
use super::close_decision::decision_button;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use crate::i18n::{Message, UiLanguage};

/// 决定面模式：应用关闭提供强制退出，作用域关闭只允许重试或稍后。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseFailureMode {
    Application,
    Scope,
}

/// 强制退出进度：保存决定、归档、归档失败后的紧急确认与最终退出。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ForceExitPrompt {
    #[default]
    Normal,
    Saving,
    Archiving,
    EmergencyConfirm,
    Exiting,
}

pub(super) struct CloseFailureModal {
    pub(super) mode: CloseFailureMode,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

/// 行身份的封闭目标：决定面与设置区共用同一既有重试入口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseFailureTarget {
    Application,
    Terminal(slterm_workspace::TerminalId),
    Batch(uuid::Uuid),
    Project(slterm_workspace::ProjectId),
}

/// 行标题只来自运行期快照；批量行用计数，不伪造单终端标题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CloseFailureLabel {
    Application,
    Text(String),
    UntitledTerminal,
    Batch(usize),
}

/// 单条未完成关闭事实；成员标题只用于批量行展开。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CloseFailureRow {
    pub(super) target: CloseFailureTarget,
    pub(super) label: CloseFailureLabel,
    pub(super) members: Vec<Option<String>>,
    pub(super) stage: slterm_workspace::CloseStage,
    pub(super) running: bool,
}

impl AppRoot {
    /// 打开决定面；已有决定面时只还焦，不叠加第二层模态。
    pub(super) fn open_close_failure(
        &mut self,
        mode: CloseFailureMode,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if let Some(modal) = &mut self.close_failure {
            // 应用关窗被未完成事实拒绝时必须升级为应用模式以提供强制退出与续退出。
            if mode == CloseFailureMode::Application {
                modal.mode = CloseFailureMode::Application;
                cx.notify();
            }
            let token = modal.registration.token();
            self.focus_manager.request_focus(token, window, cx)?;
            return Ok(());
        }
        let focus_handle = cx.focus_handle();
        let registration = self.focus_manager.register(
            &focus_handle,
            self.focus_manager.workspace_token(),
            None,
            true,
        )?;
        if let Err(error) = self.focus_manager.open_modal(
            self.focus_manager.workspace_token(),
            self.focus_manager.workspace_token(),
            registration.token(),
            window,
            cx,
        ) {
            let _ = self.focus_manager.unregister(registration.token());
            return Err(error.into());
        }
        self.close_failure = Some(CloseFailureModal {
            mode,
            focus_handle,
            registration,
        });
        super::events::raise_close_failure_taskbar();
        cx.notify();
        Ok(())
    }

    /// 稍后处理：只收合决定面并保留全部失败事实。
    pub(super) fn postpone_close_failure(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        // 稍后处理同样取消未落定的强制退出，但不删除任何失败事实。
        if self.force_exit_prompt != ForceExitPrompt::Normal {
            self.cancel_force_exit();
        }
        // 应用关闭模式下稍后处理即取消本次退出；作用域模式只保留失败事实。
        if self
            .close_failure
            .as_ref()
            .is_some_and(|modal| modal.mode == CloseFailureMode::Application)
        {
            self.pending_application_close = None;
            self.pending_application_close_decisions.clear();
            self.pending_application_close_hooks_discard = false;
            if self.application_close.is_none() && !self.close_completed {
                self.close_in_progress = false;
            }
            self.cancel_update_install();
            self.clear_restart_after_close();
        }
        self.close_failure_dismissed = self.close_failure_key();
        self.close_failure_resume_exit = false;
        super::events::clear_close_failure_taskbar();
        self.close_close_failure(window, cx)
    }

    fn close_close_failure(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(modal) = self.close_failure.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(modal.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    /// 重试全部事实：先终端与批次，后项目；重试需要文档决定时由既有链打开。
    pub(super) fn retry_close_failures(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let resume_exit = self
            .close_failure
            .as_ref()
            .is_some_and(|modal| modal.mode == CloseFailureMode::Application);
        let mut terminals = self
            .terminal_closes
            .iter()
            .filter(|(_, close)| matches!(close.coordinator.phase(), ClosePhase::Failed(_)))
            .map(|(id, close)| (*id, close.initiation_sequence))
            .collect::<Vec<_>>();
        terminals.sort_by_key(|(_, sequence)| *sequence);
        let mut batches = self
            .terminal_close_batches
            .iter()
            .filter(|(_, close)| matches!(close.coordinator.phase(), ClosePhase::Failed(_)))
            .map(|(id, close)| (*id, close.initiation_sequence))
            .collect::<Vec<_>>();
        batches.sort_by_key(|(_, sequence)| *sequence);
        let projects = self
            .project_closes
            .iter()
            .filter(|(_, close)| matches!(close.coordinator.phase(), ClosePhase::Failed(_)))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        let application_failed = self
            .application_close
            .as_ref()
            .is_some_and(|close| matches!(close.coordinator.phase(), ClosePhase::Failed(_)));
        let _ = self.close_close_failure(window, cx);
        // 重试后允许同阶段再次失败时重新打开决定面。
        self.close_failure_dismissed = None;
        for (id, _) in terminals {
            let _ = self.close_terminal(id, window, cx);
        }
        for (id, _) in batches {
            if let Err(error) = self.retry_close_failure_batch(id, window, cx) {
                log::warn!("batch close failure retry rejected: {error:?}");
            }
        }
        for id in projects {
            if let Err(error) = self.remove_project(id, window, cx) {
                log::warn!("project close failure retry rejected: {error:?}");
            }
        }
        if application_failed {
            self.retry_application_close(cx);
        }
        self.close_failure_resume_exit = resume_exit;
        cx.notify();
    }

    /// 单行重试：设置区与决定面共用同一封闭目标，不另建关闭通道。
    pub(super) fn retry_close_failure_target(
        &mut self,
        target: CloseFailureTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match target {
            CloseFailureTarget::Application => self.retry_application_close(cx),
            CloseFailureTarget::Terminal(id) => {
                if let Err(error) = self.close_terminal(id, window, cx) {
                    log::warn!("terminal close failure retry rejected: {error:?}");
                }
            }
            CloseFailureTarget::Batch(id) => {
                if let Err(error) = self.retry_close_failure_batch(id, window, cx) {
                    log::warn!("batch close failure retry rejected: {error:?}");
                }
            }
            CloseFailureTarget::Project(id) => {
                if let Err(error) = self.remove_project(id, window, cx) {
                    log::warn!("project close failure retry rejected: {error:?}");
                }
            }
        }
    }

    /// 强制退出入口：先取得全部 Document 与 Hooks 决定，再归档并清理事实。
    pub(super) fn request_force_exit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.clear_restart_after_close();
        if self
            .close_failure
            .as_ref()
            .is_none_or(|modal| modal.mode != CloseFailureMode::Application)
            || self.force_exit_prompt != ForceExitPrompt::Normal
        {
            return;
        }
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
                log::warn!("强制退出文档决定收集失败: {error}");
                super::events::notify_close_rejected(super::CloseRejectReason::Internal, cx);
                return;
            }
        };
        let hooks_dirty = self.hook_drafts.dirty_drafts().next().is_some();
        if dirty_documents.is_empty() && !hooks_dirty {
            self.force_exit_window = Some(window.window_handle());
            self.start_force_exit_archive(cx);
            return;
        }
        self.force_exit_after_decisions = true;
        self.force_exit_window = Some(window.window_handle());
        if let Err(error) = self.close_close_failure(window, cx) {
            log::warn!("强制退出前收合失败决定面失败: {error:?}");
            self.cancel_force_exit();
            return;
        }
        if let Err(error) = self.open_close_decision(
            super::close_decision::CloseDecisionScope::Application,
            dirty_documents,
            Vec::new(),
            hooks_dirty,
            window,
            cx,
        ) {
            log::warn!("强制退出文档决定面打开失败: {error:?}");
            self.cancel_force_exit();
        }
    }

    /// 文档决定完成后继续强制退出；Save 决定必须先真实保存。
    pub(super) fn continue_force_exit_with_decisions(
        &mut self,
        decisions: std::collections::BTreeMap<
            slterm_document::DocumentId,
            slterm_workspace::CloseDecision,
        >,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let save_ids = decisions
            .into_iter()
            .filter_map(|(id, decision)| {
                (decision == slterm_workspace::CloseDecision::Save).then_some(id)
            })
            .collect::<std::collections::BTreeSet<_>>();
        self.force_exit_after_decisions = false;
        if save_ids.is_empty() {
            self.start_force_exit_archive(cx);
            return;
        }
        self.force_exit_save_ids = save_ids.clone();
        self.force_exit_prompt = ForceExitPrompt::Saving;
        let window_handle = window.window_handle();
        for id in save_ids {
            self.save_document_with_mode(
                id,
                super::documents::DocumentSaveMode::Conditional,
                Some(window_handle),
                cx,
            );
        }
        cx.notify();
    }

    /// 强制退出取消：递增代次并取消在途任务，回到失败决定面，不做任何持久副作用。
    pub(super) fn cancel_force_exit(&mut self) {
        let had_force_intent = self.force_exit_prompt != ForceExitPrompt::Normal
            || self.force_exit_after_decisions
            || self.force_exit_after_hook_exit
            || self.force_exit_window.is_some();
        if had_force_intent {
            self.force_exit_generation = self.force_exit_generation.wrapping_add(1);
            self.tasks.cancel(super::task_service::TaskId::ForceExit);
            self.tasks
                .cancel(super::task_service::TaskId::ForceExitStops);
            if self.force_exit_after_hook_exit
                || matches!(
                    self.force_exit_prompt,
                    ForceExitPrompt::Archiving | ForceExitPrompt::Exiting
                )
            {
                self.tasks
                    .cancel(super::task_service::TaskId::HookExitUninstall);
            }
        }
        self.force_exit_after_decisions = false;
        self.force_exit_after_hook_exit = false;
        self.force_exit_hooks_discard = false;
        self.force_exit_save_ids.clear();
        self.force_exit_prompt = ForceExitPrompt::Normal;
        self.force_exit_window = None;
        self.force_exit_terminals_stopped = false;
    }

    pub(super) fn start_force_exit_archive(&mut self, cx: &mut Context<'_, Self>) {
        let generation = self.force_exit_generation;
        self.force_exit_prompt = ForceExitPrompt::Archiving;
        cx.notify();
        let Some(writer) = self.project_writer.clone() else {
            self.force_exit_prompt = ForceExitPrompt::EmergencyConfirm;
            cx.notify();
            return;
        };
        let response = match writer.prepare_force_exit() {
            Ok(response) => response,
            Err(error) => {
                log::warn!("强制退出归档请求失败: {error}");
                self.force_exit_prompt = ForceExitPrompt::EmergencyConfirm;
                cx.notify();
                return;
            }
        };
        let wait = cx.background_executor().spawn(async move {
            response
                .recv()
                .ok()
                .map(|result| result.map_err(|error| format!("{error:?}")))
        });
        let completion = cx.spawn(async move |this, cx| {
            let result = wait.await;
            let _ = this.update(cx, |root, cx| {
                root.finish_force_exit_archive(generation, result, cx)
            });
        });
        if let Err(error) = self.tasks.register(
            super::task_service::TaskId::ForceExit,
            super::task_service::CancellationToken::new(),
            completion,
        ) {
            log::warn!("强制退出归档任务登记失败: {error:?}");
            self.force_exit_prompt = ForceExitPrompt::EmergencyConfirm;
            cx.notify();
        }
    }

    fn finish_force_exit_archive(
        &mut self,
        generation: u64,
        result: Option<Result<crate::persistence::startup::ForceExitOutcome, String>>,
        cx: &mut Context<'_, Self>,
    ) {
        if generation != self.force_exit_generation
            || self.force_exit_prompt != ForceExitPrompt::Archiving
        {
            return;
        }
        self.tasks.complete(super::task_service::TaskId::ForceExit);
        match result {
            Some(Ok(outcome)) => {
                if !outcome.cleared {
                    log::warn!("强制退出未完成关闭事实清理，保留给下次启动");
                }
                // 归档成功后才清 Hooks 草稿并执行退出卸载；失败转紧急退出时保留。
                if self.force_exit_hooks_discard {
                    self.force_exit_hooks_discard = false;
                    self.discard_all_hooks_drafts_for_close(cx);
                }
                self.begin_hook_exit(true, cx);
            }
            other => {
                crate::app_shell::try_write_stderr(format_args!(
                    "[slterm] force exit archive failed: {other:?}"
                ));
                self.force_exit_prompt = ForceExitPrompt::EmergencyConfirm;
                cx.notify();
            }
        }
    }

    /// 强制退出决定失配后重新取得：仍保持强制退出意图，不转普通关闭。
    pub(super) fn reopen_force_exit_decisions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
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
                log::warn!("强制退出决定重新收集失败: {error}");
                self.force_exit_after_decisions = false;
                super::events::notify_close_rejected(super::CloseRejectReason::Internal, cx);
                return;
            }
        };
        let hooks_dirty = self.hook_drafts.dirty_drafts().next().is_some();
        if dirty_documents.is_empty() && !hooks_dirty {
            self.start_force_exit_archive(cx);
            return;
        }
        if let Err(error) = self.open_close_decision(
            super::close_decision::CloseDecisionScope::Application,
            dirty_documents,
            Vec::new(),
            hooks_dirty,
            window,
            cx,
        ) {
            log::warn!("强制退出决定面重新打开失败: {error:?}");
            self.force_exit_after_decisions = false;
            super::events::notify_close_rejected(super::CloseRejectReason::Internal, cx);
        }
    }

    /// 归档成功后经既有全局关闭所有者退出；全局段失败也拆窗，不再困住用户。
    pub(super) fn start_global_force_exit(&mut self, cx: &mut Context<'_, Self>) {
        if !matches!(
            self.force_exit_prompt,
            ForceExitPrompt::Archiving | ForceExitPrompt::EmergencyConfirm
        ) {
            return;
        }
        let Some(window) = self.force_exit_window else {
            return;
        };
        let generation = self.force_exit_generation;
        self.force_exit_prompt = ForceExitPrompt::Exiting;
        self.force_exit_terminals_stopped = false;
        self.cancel_update_install();
        self.force_stop_terminals(cx);
        cx.notify();
        let Some(client) = self.global_close.clone() else {
            let _ = window.update(cx, |_, window, _| window.remove_window());
            return;
        };
        let response = match client.request_force() {
            Ok(response) => response,
            Err(error) => {
                log::warn!("全局强制退出请求失败: {error:?}");
                let _ = window.update(cx, |_, window, _| window.remove_window());
                return;
            }
        };
        let wait = cx
            .background_executor()
            .spawn(async move { response.recv().ok() });
        let completion = cx.spawn(async move |this, cx| {
            let _ = wait.await;
            let _ = this.update(cx, |root, cx| root.finish_force_exit(generation, cx));
        });
        if let Err(error) = self.tasks.register(
            super::task_service::TaskId::ForceExit,
            super::task_service::CancellationToken::new(),
            completion,
        ) {
            log::warn!("全局强制退出任务登记失败: {error:?}");
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn finish_force_exit(&mut self, generation: u64, cx: &mut Context<'_, Self>) {
        if generation != self.force_exit_generation
            || self.force_exit_prompt != ForceExitPrompt::Exiting
        {
            return;
        }
        self.tasks.complete(super::task_service::TaskId::ForceExit);
        if let Some(window) = self.force_exit_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// 紧急退出：不归档、不清理，尽力停止现有 PTY 后直接退出。
    pub(super) fn confirm_emergency_exit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.force_exit_prompt != ForceExitPrompt::EmergencyConfirm {
            return;
        }
        self.force_exit_window = Some(window.window_handle());
        let _ = self.close_close_failure(window, cx);
        self.start_global_force_exit(cx);
    }

    pub(super) fn force_stop_terminals(&mut self, cx: &mut Context<'_, Self>) {
        if self
            .tasks
            .is_registered(super::task_service::TaskId::ForceExitStops)
        {
            return;
        }
        let ids = self
            .snapshot
            .terminals()
            .map(|terminal| terminal.id())
            .collect::<Vec<_>>();
        let mut sessions = Vec::new();
        {
            let mut registry = self.terminals.borrow_mut();
            for id in ids {
                let Some(target) = registry.target(id) else {
                    continue;
                };
                if let Ok(session) = registry.remove(target) {
                    sessions.push(session);
                }
            }
        }
        if sessions.is_empty() {
            self.force_exit_terminals_stopped = true;
            return;
        }
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with(
            super::task_service::TaskId::ForceExitStops,
            super::task_service::CancellationToken::new(),
            move || {
                let stop = executor.spawn(async move {
                    for session in sessions {
                        let _ = session.shutdown();
                    }
                });
                cx.spawn(async move |this, cx| {
                    stop.await;
                    let _ = this.update(cx, |root, cx| {
                        root.tasks
                            .complete(super::task_service::TaskId::ForceExitStops);
                        root.force_exit_terminals_stopped = true;
                        cx.notify();
                    });
                })
            },
        );
        if registration.is_err() {
            log::warn!("强制退出 PTY 停止任务登记失败");
        }
    }

    /// 事件泵推进强制退出：Save 决定等待真实保存，归档失败后重开紧急确认。
    pub(super) fn poll_force_exit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        match self.force_exit_prompt {
            ForceExitPrompt::Saving => {
                if self.save_conflict.is_some() {
                    return;
                }
                let ids = self.force_exit_save_ids.clone();
                let mut waiting = false;
                let mut failed = false;
                for id in &ids {
                    if self.pending_document_saves.contains(id)
                        || self
                            .tasks
                            .is_registered(super::task_service::TaskId::DocumentSave(*id))
                        || self
                            .tasks
                            .is_registered(super::task_service::TaskId::DocumentExternal(*id))
                    {
                        waiting = true;
                        break;
                    }
                    if self
                        .documents
                        .session(*id)
                        .is_some_and(|session| session.is_dirty())
                    {
                        failed = true;
                    }
                }
                if waiting {
                    return;
                }
                if failed {
                    self.cancel_force_exit();
                    super::events::notify_force_exit_save_failed(cx);
                    if let Err(error) =
                        self.open_close_failure(CloseFailureMode::Application, window, cx)
                    {
                        log::warn!("强制退出失败决定面重开失败: {error:?}");
                    }
                    return;
                }
                self.force_exit_save_ids.clear();
                self.start_force_exit_archive(cx);
            }
            ForceExitPrompt::EmergencyConfirm if self.close_failure.is_none() => {
                if let Err(error) =
                    self.open_close_failure(CloseFailureMode::Application, window, cx)
                {
                    log::warn!("紧急退出确认面打开失败: {error:?}");
                }
            }
            ForceExitPrompt::Normal
            | ForceExitPrompt::Archiving
            | ForceExitPrompt::Exiting
            | ForceExitPrompt::EmergencyConfirm => {}
        }
    }

    /// 事实集合指纹：只含关闭身份与阶段，用于去重与「稍后」抑制。
    pub(super) fn close_failure_key(&self) -> Option<String> {
        let mut parts = Vec::new();
        for (id, close) in &self.terminal_closes {
            if let ClosePhase::Failed(stage) = close.coordinator.phase() {
                parts.push(format!("t:{id}:{stage:?}"));
            }
        }
        for (id, close) in &self.terminal_close_batches {
            if let ClosePhase::Failed(stage) = close.coordinator.phase() {
                parts.push(format!("b:{id}:{stage:?}"));
            }
        }
        for (id, close) in &self.project_closes {
            if let ClosePhase::Failed(stage) = close.coordinator.phase() {
                parts.push(format!("p:{id}:{stage:?}"));
            }
        }
        if let Some(close) = &self.application_close
            && let ClosePhase::Failed(stage) = close.coordinator.phase()
        {
            parts.push(format!("a:{stage:?}"));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("|"))
        }
    }

    /// 未完成事实按终端／批次／项目顺序展示；运行中事实保留禁用行。
    pub(super) fn close_failure_rows(&self) -> Vec<CloseFailureRow> {
        let mut application = self
            .application_close
            .as_ref()
            .and_then(|close| {
                let (stage, running) = close_row_phase(close.coordinator.phase())?;
                Some(CloseFailureRow {
                    target: CloseFailureTarget::Application,
                    label: CloseFailureLabel::Application,
                    members: Vec::new(),
                    stage,
                    running,
                })
            })
            .into_iter()
            .collect::<Vec<_>>();
        let mut terminals = self
            .terminal_closes
            .iter()
            .filter_map(|(id, close)| {
                let (stage, running) = close_row_phase(close.coordinator.phase())?;
                Some((
                    close.initiation_sequence,
                    CloseFailureRow {
                        target: CloseFailureTarget::Terminal(*id),
                        label: close
                            .record
                            .custom_title()
                            .map_or(CloseFailureLabel::UntitledTerminal, |title| {
                                CloseFailureLabel::Text(title.to_owned())
                            }),
                        members: Vec::new(),
                        stage,
                        running,
                    },
                ))
            })
            .collect::<Vec<_>>();
        terminals.sort_by_key(|(sequence, _)| *sequence);
        let mut rows = terminals
            .into_iter()
            .map(|(_, row)| row)
            .collect::<Vec<_>>();
        let mut batches = self
            .terminal_close_batches
            .iter()
            .filter_map(|(id, close)| {
                let (stage, running) = close_row_phase(close.coordinator.phase())?;
                let members = close
                    .members
                    .values()
                    .map(|member| member.record.custom_title().map(str::to_owned))
                    .collect::<Vec<_>>();
                Some((
                    close.initiation_sequence,
                    CloseFailureRow {
                        target: CloseFailureTarget::Batch(*id),
                        label: CloseFailureLabel::Batch(members.len()),
                        members,
                        stage,
                        running,
                    },
                ))
            })
            .collect::<Vec<_>>();
        batches.sort_by_key(|(sequence, _)| *sequence);
        rows.extend(batches.into_iter().map(|(_, row)| row));
        rows.extend(self.project_closes.iter().filter_map(|(id, close)| {
            let (stage, running) = close_row_phase(close.coordinator.phase())?;
            Some(CloseFailureRow {
                target: CloseFailureTarget::Project(*id),
                label: CloseFailureLabel::Text(close.root.as_path().display().to_string()),
                members: Vec::new(),
                stage,
                running,
            })
        }));
        application.extend(rows);
        application
    }

    /// 事件泵轮询：失败事实出现时自动打开决定面，清空后收合并恢复退出。
    pub(super) fn poll_close_failure(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let key = self.close_failure_key();
        if key.is_none() {
            // 失败事实已解决：任务栏来源必须随事实清除，不论决定面是否仍打开。
            super::events::clear_close_failure_taskbar();
            if self.close_failure.is_some() {
                let _ = self.close_close_failure(window, cx);
            }
            if self.pending_application_close.is_some() {
                self.resume_pending_application_close(cx);
            } else if self.close_failure_resume_exit
                && self.application_close.is_none()
                && !self.close_in_progress
            {
                self.close_failure_resume_exit = false;
                let _ = self.request_close(window, cx);
            } else if self.close_failure.is_none()
                && self.pending_application_close.is_none()
                && !self.close_failure_resume_exit
            {
                self.close_failure_dismissed = None;
            }
            return;
        }
        let key = key.expect("key 已确认存在");
        if self.close_failure.is_none() && self.close_failure_dismissed.as_deref() != Some(&key) {
            let mode =
                if self.application_close.is_some() || self.pending_application_close.is_some() {
                    CloseFailureMode::Application
                } else {
                    CloseFailureMode::Scope
                };
            if let Err(error) = self.open_close_failure(mode, window, cx) {
                log::warn!("关闭失败决定面打开失败: {error:?}");
            }
        }
    }

    /// 轻量关闭进度：只阻止交互，不改变焦点权威；失败决定面优先显示。
    pub(super) fn render_close_progress(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let stopped_without_task = self.application_close.as_ref().is_some_and(|close| {
            close.coordinator.phase()
                == ClosePhase::Running(slterm_workspace::CloseStage::StopServices)
                && !self.close_in_progress
                && !self
                    .tasks
                    .is_registered(super::task_service::TaskId::CloseFlush)
        });
        let active = !stopped_without_task
            && (self.pending_application_close.is_some()
                || self.application_close.is_some()
                || self.close_in_progress
                || self.force_exit_prompt != ForceExitPrompt::Normal);
        if !active || self.close_failure.is_some() {
            return None;
        }
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        Some(
            div()
                .debug_selector(|| "close-progress".to_owned())
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.55))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .px_4()
                        .py_3()
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .text_color(cx.theme().foreground)
                        .child(language.text(Message::NotifyCloseInProgress)),
                )
                .into_any_element(),
        )
    }

    /// 模态决定面：遮罩拦截背景命中，Escape 等同稍后处理。
    /// 失败事实的常驻入口：决定面稍后收起后仍可重新打开。
    pub(super) fn render_close_failure_entry(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        if self.close_failure.is_some() {
            return None;
        }
        self.close_failure_key()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mode = if self.application_close.is_some() || self.pending_application_close.is_some() {
            CloseFailureMode::Application
        } else {
            CloseFailureMode::Scope
        };
        Some(
            div()
                .absolute()
                .top(ui::px(48.0))
                .right(ui::px(12.0))
                .occlude()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().danger.opacity(0.5))
                .bg(cx.theme().danger.opacity(0.12))
                .text_xs()
                .text_color(cx.theme().danger)
                .debug_selector(|| "close-failure-entry".to_owned())
                .child(language.text(Message::NotifyCloseFailureEntry))
                .child(decision_button(
                    "close-failure-entry-review",
                    language.text(Message::NotifyCloseFailureReview),
                    false,
                    cx,
                    cx.listener(move |root, _, window, cx| {
                        if let Err(error) = root.open_close_failure(mode, window, cx) {
                            log::warn!("关闭失败入口打开失败: {error:?}");
                        }
                    }),
                ))
                .into_any_element(),
        )
    }

    pub(super) fn render_close_failure(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let modal = self.close_failure.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let rows = self.close_failure_rows();
        let prompt = self.force_exit_prompt;
        let mut buttons = div().flex().flex_row().justify_end().gap_2();
        match prompt {
            ForceExitPrompt::EmergencyConfirm => {
                buttons = buttons
                    .child(decision_button(
                        "close-failure-emergency-cancel",
                        language.text(Message::NotifyCloseFailureEmergencyCancel),
                        false,
                        cx,
                        cx.listener(|root, _, _, cx| {
                            root.cancel_force_exit();
                            cx.notify();
                        }),
                    ))
                    .child(decision_button(
                        "close-failure-emergency-exit",
                        language.text(Message::NotifyCloseFailureEmergencyExit),
                        false,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            root.confirm_emergency_exit(window, cx);
                        }),
                    ));
            }
            ForceExitPrompt::Saving | ForceExitPrompt::Archiving | ForceExitPrompt::Exiting => {
                buttons = buttons.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.text(Message::NotifyCloseFailureForceExiting)),
                );
            }
            ForceExitPrompt::Normal => {
                buttons = buttons
                    .child(decision_button(
                        "close-failure-later",
                        language.text(Message::NotifyCloseFailureLater),
                        false,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            if let Err(error) = root.postpone_close_failure(window, cx) {
                                log::warn!("关闭失败决定面稍后处理失败: {error:?}");
                            }
                        }),
                    ))
                    .child(decision_button(
                        "close-failure-retry",
                        language.text(Message::NotifyCloseFailureRetry),
                        false,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            root.retry_close_failures(window, cx);
                        }),
                    ));
                if modal.mode == CloseFailureMode::Application {
                    buttons = buttons.child(decision_button(
                        "close-failure-force",
                        language.text(Message::NotifyCloseFailureForceExit),
                        false,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            root.request_force_exit(window, cx);
                        }),
                    ));
                }
            }
        }
        let force_note = match prompt {
            ForceExitPrompt::Saving => {
                Some(language.text(Message::NotifyCloseFailureForceArchiving))
            }
            ForceExitPrompt::Archiving => {
                Some(language.text(Message::NotifyCloseFailureForceArchiving))
            }
            ForceExitPrompt::Exiting => {
                Some(language.text(Message::NotifyCloseFailureForceExiting))
            }
            ForceExitPrompt::EmergencyConfirm => {
                Some(language.text(Message::NotifyCloseFailureEmergencyBody))
            }
            ForceExitPrompt::Normal => None,
        };
        let list = rows.into_iter().enumerate().map(|(index, row)| {
            let members = row
                .members
                .into_iter()
                .map(|member| {
                    div().pl_2().text_color(cx.theme().muted_foreground).child(
                        member.unwrap_or_else(|| {
                            language
                                .text(Message::NotifyCloseFailureUntitled)
                                .to_owned()
                        }),
                    )
                })
                .collect::<Vec<_>>();
            let state = if row.running {
                language.text(Message::SettingsUnfinishedRunning)
            } else {
                language.text(stage_message(row.stage))
            };
            div()
                .id(("close-failure-row", index))
                .debug_selector(move || format!("close-failure-row-{index}"))
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .border_1()
                .border_color(cx.theme().border)
                .text_xs()
                .child(close_failure_label_text(&row.label, language))
                .children(members)
                .child(div().text_color(cx.theme().muted_foreground).child(state))
                .into_any_element()
        });
        let dialog = div()
            .debug_selector(|| "close-failure-dialog".to_owned())
            .track_focus(&modal.focus_handle)
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if root.force_exit_prompt == ForceExitPrompt::EmergencyConfirm {
                    root.cancel_force_exit();
                    cx.notify();
                } else if let Err(error) = root.postpone_close_failure(window, cx) {
                    log::warn!("关闭失败决定面稍后处理失败: {error:?}");
                }
            }))
            .w(ui::px(460.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .text_sm()
                    .child(language.text(Message::NotifyCloseFailureTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::NotifyCloseFailureBody)),
            )
            .children(force_note.map(|note| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(note)
            }))
            .children(list)
            .child(buttons);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .child(dialog)
                .into_any_element(),
        )
    }
}

/// 行标题按同一条目语义渲染；批量只显示真实计数，不暴露内部组身份。
pub(super) fn close_failure_label_text(label: &CloseFailureLabel, language: UiLanguage) -> String {
    match label {
        CloseFailureLabel::Application => language
            .text(Message::NotifyCloseFailureApplication)
            .to_owned(),
        CloseFailureLabel::Text(text) => text.clone(),
        CloseFailureLabel::UntitledTerminal => language
            .text(Message::NotifyCloseFailureUntitled)
            .to_owned(),
        CloseFailureLabel::Batch(count) => language.format(
            Message::NotifyCloseFailureBatch,
            &[("count", &count.to_string())],
        ),
    }
}

fn close_row_phase(phase: ClosePhase) -> Option<(slterm_workspace::CloseStage, bool)> {
    match phase {
        ClosePhase::Running(stage) => Some((stage, true)),
        ClosePhase::Failed(stage) => Some((stage, false)),
        ClosePhase::Idle | ClosePhase::Completed => None,
    }
}

pub(super) fn stage_message(stage: slterm_workspace::CloseStage) -> Message {
    match stage {
        slterm_workspace::CloseStage::Collect => Message::NotifyCloseFailureStageCollect,
        slterm_workspace::CloseStage::Save => Message::NotifyCloseFailureStageSave,
        slterm_workspace::CloseStage::CommitState => Message::NotifyCloseFailureStageCommitState,
        slterm_workspace::CloseStage::StopPty => Message::NotifyCloseFailureStageStopPty,
        slterm_workspace::CloseStage::Cleanup => Message::NotifyCloseFailureStageCleanup,
        slterm_workspace::CloseStage::StopServices => Message::NotifyCloseFailureStageStopServices,
        slterm_workspace::CloseStage::CommitCleanShutdown => {
            Message::NotifyCloseFailureStageCleanShutdown
        }
    }
}
