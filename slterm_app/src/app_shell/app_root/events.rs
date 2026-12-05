//! AppRoot 的壳事件落点。

use std::time::Duration;

use gpui::{App, Context, Window};
use slterm_path::CanonicalPath;
use slterm_runtime_protocol::{DomainErrorCode, HandoverParams, HandoverResponse, JsonRpcError};
use slterm_workspace::ProjectCommandError;

use super::AppRoot;
use super::command_registry::{CommandId, CommandParameters, CommandSource, CommandTarget};
use super::commands::AppRootError;
use super::focus_manager::FocusError;
use super::task_service::CancellationToken;
use crate::app_shell::markdown::link::MarkdownLinkFailure;
use crate::app_shell::{SltermShellEvent, documents::DocumentOpenError, handover_error};

/// 窗口或实体先行销毁时，也必须为未结算 handover 返回 Closing。
struct HandoverCompletionGuard {
    completion: Option<std::sync::mpsc::SyncSender<Result<HandoverResponse, JsonRpcError>>>,
}

impl HandoverCompletionGuard {
    fn new(
        completion: std::sync::mpsc::SyncSender<Result<HandoverResponse, JsonRpcError>>,
    ) -> Self {
        Self {
            completion: Some(completion),
        }
    }

    fn send(mut self, response: Result<HandoverResponse, JsonRpcError>) {
        if let Some(completion) = self.completion.take() {
            let _ = completion.try_send(response);
        }
    }
}

impl Drop for HandoverCompletionGuard {
    fn drop(&mut self) {
        if let Some(completion) = self.completion.take() {
            let _ = completion.try_send(Err(closing_handover_error()));
        }
    }
}

impl AppRoot {
    /// 后台只负责定时唤醒；通道排空与状态变更都在窗口前台完成。
    pub(crate) fn start_shell_event_pump(
        &mut self,
        receiver: std::sync::mpsc::Receiver<SltermShellEvent>,
        window_handle: gpui::AnyWindowHandle,
        cx: &mut Context<'_, Self>,
    ) {
        let executor = cx.background_executor().clone();
        let cancellation = CancellationToken::new();
        let task = {
            let cancellation = cancellation.clone();
            cx.spawn(async move |this, cx| {
                let mut tray_tick = 0_u32;
                loop {
                    executor.timer(Duration::from_millis(120)).await;
                    if cancellation.is_cancelled() {
                        break;
                    }
                    tray_tick = tray_tick.wrapping_add(1);
                    let mut events = Vec::new();
                    while let Ok(event) = receiver.try_recv() {
                        events.push(event);
                    }
                    cx.update(|cx| {
                        let _ = window_handle.update(cx, |_root, window, cx| {
                            let _ = this.update(cx, |root, cx| {
                                let mut events = events.into_iter();
                                while let Some(event) = events.next() {
                                    root.handle_shell_event(event, window, cx);
                                    if root.close_completed {
                                        // 关闭后不再消费领域事件，但同批 handover 必须得到
                                        // 结构化 Closing，不能只让调用方观察发送端断连。
                                        for event in events {
                                            match event {
                                                SltermShellEvent::Handover {
                                                    completion, ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_handover_error()));
                                                }
                                                SltermShellEvent::RuntimeSnapshot {
                                                    completion,
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeMutation {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeRead {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeWait {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeAgents { completion } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeGitStatus {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeGitDiff {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                SltermShellEvent::RuntimeGitOpen {
                                                    completion,
                                                    ..
                                                } => {
                                                    let _ = completion
                                                        .try_send(Err(closing_snapshot_error()));
                                                }
                                                _ => {}
                                            }
                                        }
                                        break;
                                    }
                                }
                                if root.close_completed {
                                    root.fail_pending_snapshot_replies();
                                } else {
                                    root.poll_snapshot_replies(cx);
                                    root.poll_startup_close_advance(cx);
                                    root.poll_close_failure(window, cx);
                                    root.poll_force_exit(window, cx);
                                    root.poll_fs_watch(window, cx);
                                    root.resume_pending_application_close(cx);
                                    root.poll_document_autosave(cx);
                                    root.poll_settings_save(cx);
                                    root.poll_in_app_notices(cx);
                                    root.retry_pending_update_prompt(window, cx);
                                    root.refresh_update_download_progress(cx);
                                    if tray_tick.is_multiple_of(8) {
                                        root.poll_agent_identity(cx);
                                        root.poll_agent_screen(cx);
                                        root.poll_explorer_status_refresh(window, cx);
                                        root.poll_tray(cx);
                                        // 可见历史视图的相对时间按 1 Hz 重绘；隐藏时不通知。
                                        root.tick_agent_history(cx);
                                        if tray_tick.is_multiple_of(240) {
                                            // 约 30 秒低频复核：缺失 Agent 根自动重新发现。
                                            root.recheck_agent_roots_if_visible(cx);
                                            root.recheck_nav_roots_if_visible(window, cx);
                                        }
                                    }
                                }
                            });
                        });
                    });
                }
            })
        };
        if let Err(error) =
            self.tasks
                .register(super::task_service::TaskId::ShellEvents, cancellation, task)
        {
            log::warn!("壳事件泵重复注册被拒绝: {error:?}");
        }
    }

    /// 1 Hz 托盘快照：内容去抖；启用态每次重投挂载请求，成为 `NIM_ADD`
    /// 失败后的真实重试节拍。只在前台派生，不触碰 Win32 阻塞调用。
    pub(crate) fn poll_tray(&mut self, cx: &mut Context<'_, Self>) {
        let settings = cx.global::<crate::app_shell::config::Settings>();
        if !settings.tray {
            return;
        }
        let language = settings.language;
        let agents = self.tray_agents(cx);
        let _ = crate::background_tasks::run_once(
            crate::background_tasks::AGENT_SCREEN_WATCHDOG,
            || {
                crate::tray::set_enabled(true);
                crate::tray::update(agents, language);
                Ok(())
            },
        );
    }

    fn tray_agents(&self, cx: &App) -> Vec<crate::tray::TrayAgent> {
        let mut agents = Vec::new();
        for terminal in self.snapshot.terminals() {
            let Some((panel_id, _)) = self.terminal_panel(terminal.project_id(), terminal.id(), cx)
            else {
                continue;
            };
            let pane = crate::gpui_terminal::PaneId(panel_id.sequence());
            let session = self
                .agents
                .session_agent(pane)
                .or_else(|| terminal.agent().cloned());
            let Some(session) = session else {
                continue;
            };
            let status = self
                .agents
                .host(pane)
                .map(|host| host.status())
                .unwrap_or_default();
            let tail = terminal
                .cwd()
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let label = match tail {
                Some(tail) if !tail.is_empty() => format!("{} · {tail}", session.source),
                _ => session.source.clone(),
            };
            agents.push(crate::tray::TrayAgent {
                pane,
                label,
                needs_attention: status == crate::ai_agents::AgentStatus::Blocked,
            });
        }
        agents
    }

    pub(crate) fn handle_shell_event(
        &mut self,
        event: SltermShellEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            SltermShellEvent::NotificationFocus(pane) => {
                crate::windowing::focus::focus_window(window);
                if let Some(pane) = pane
                    && let Err(error) = self.focus_notification_pane(pane, window, cx)
                {
                    log::warn!("通知目标终端不存在: {error}");
                }
                cx.notify();
            }
            SltermShellEvent::NotificationChoice { pane_id } => {
                crate::windowing::focus::focus_window(window);
                if let Err(error) = self.focus_notification_pane(pane_id, window, cx) {
                    log::warn!("通知动作目标终端不存在: {error}");
                }
                crate::audit::record(crate::audit::AuditEvent::new(
                    "notification_choice",
                    "app_shell::app_root::events::handle_shell_event",
                    crate::audit::AuditResult::Acknowledged,
                ));
                cx.notify();
            }
            SltermShellEvent::TrayQuit | SltermShellEvent::SessionEndRequested => {
                let _ = self.request_close(window, cx);
            }
            SltermShellEvent::WorkspaceWriteFailed => {
                notify_workspace_write_failed(cx);
                cx.notify();
            }
            SltermShellEvent::UpdateAvailable(result) => {
                if !self.close_in_progress
                    && self.application_close.is_none()
                    && !self.close_completed
                {
                    self.on_update_available(result, window, cx);
                }
            }
            SltermShellEvent::AiHookAlert(kind) => {
                if !self.close_in_progress
                    && self.application_close.is_none()
                    && !self.close_completed
                {
                    notify_ai_hook_failure(kind, cx);
                }
                cx.notify();
            }
            SltermShellEvent::AiHookEvents(events) => {
                if !self.close_in_progress
                    && self.application_close.is_none()
                    && !self.close_completed
                {
                    self.on_ai_hook_events(events, cx);
                }
            }
            SltermShellEvent::WorkspaceRecovered(notice) => {
                notify_workspace_recovered(notice, cx);
                cx.notify();
            }
            SltermShellEvent::Handover { params, completion } => {
                let response = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_handover_error())
                } else {
                    match params {
                        HandoverParams::Focus => {
                            crate::windowing::focus::focus_window(window);
                            cx.notify();
                            Ok(HandoverResponse::accepted())
                        }
                        HandoverParams::OpenProject { project_root } => {
                            let path = match CanonicalPath::new(project_root) {
                                Ok(path) => path,
                                Err(_) => {
                                    let _ =
                                        completion.try_send(Err(invalid_open_project_request()));
                                    return;
                                }
                            };
                            let asynchronous_completion =
                                HandoverCompletionGuard::new(completion.clone());
                            self.open_project_with_completion(
                                path,
                                window,
                                cx,
                                move |result, _, window, cx| {
                                    let response = match result {
                                        Ok(_) => {
                                            if let Some(window) = window {
                                                crate::windowing::focus::focus_window(window);
                                                cx.notify();
                                                Ok(HandoverResponse::accepted())
                                            } else {
                                                Err(closing_handover_error())
                                            }
                                        }
                                        Err(error) => Err(open_project_handover_error(error)),
                                    };
                                    asynchronous_completion.send(response);
                                },
                            );
                            return;
                        }
                        HandoverParams::NewTerminal { project_root, cwd } => {
                            let created = parse_new_terminal_paths(project_root, cwd).and_then(
                                |(project_root, cwd)| {
                                    let shell = self.shell.clone();
                                    self.execute_command(
                                        CommandId::NewTerminal,
                                        CommandSource::Application,
                                        CommandTarget::Focused,
                                        Some(CommandParameters::NewTerminal {
                                            shell,
                                            project_root,
                                            cwd,
                                        }),
                                        window,
                                        cx,
                                    )
                                    .map(|_| ())
                                    .map_err(new_terminal_handover_error)
                                },
                            );
                            match created {
                                Ok(()) => {
                                    crate::windowing::focus::focus_window(window);
                                    cx.notify();
                                    Ok(HandoverResponse::accepted())
                                }
                                Err(error) => Err(error),
                            }
                        }
                        HandoverParams::OpenFile { path } => {
                            let path = match CanonicalPath::new(path) {
                                Ok(path) => path,
                                Err(_) => {
                                    let _ = completion.try_send(Err(invalid_open_file_request()));
                                    return;
                                }
                            };
                            let request = match self.prepare_document_handover(path, window, cx) {
                                Ok(request) => request,
                                Err(error) => {
                                    let _ =
                                        completion.try_send(Err(open_file_handover_error(error)));
                                    return;
                                }
                            };
                            let asynchronous_completion =
                                HandoverCompletionGuard::new(completion.clone());
                            self.queue_document_open(
                                request,
                                Some(Box::new(move |result, window, cx| {
                                    let response = match result {
                                        Ok(()) => {
                                            crate::windowing::focus::focus_window(window);
                                            cx.notify();
                                            Ok(HandoverResponse::accepted())
                                        }
                                        Err(error) => Err(open_file_handover_error(error)),
                                    };
                                    asynchronous_completion.send(response);
                                })),
                                window,
                                cx,
                            );
                            return;
                        }
                    }
                };
                // 回执接收端可能已超时退出；非阻塞发送失败只结束本次答复。
                let _ = completion.try_send(response);
            }
            SltermShellEvent::RuntimeSnapshot { completion } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.runtime_snapshot_resources()
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeMutation {
                mutation,
                completion,
            } => match self.handle_runtime_mutation(mutation, &completion, window, cx) {
                super::runtime_snapshot::RuntimeMutationDispatch::Reply(reply) => {
                    let _ = completion.try_send(reply);
                }
                super::runtime_snapshot::RuntimeMutationDispatch::Deferred => {}
            },
            SltermShellEvent::RuntimeRead {
                terminal_id,
                generation,
                agent_id,
                completion,
            } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.handle_runtime_read(terminal_id, generation, agent_id.as_deref(), cx)
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeWait {
                terminal_id,
                generation,
                agent_id,
                completion,
            } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.handle_runtime_wait(terminal_id, generation, agent_id.as_deref(), cx)
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeAgents { completion } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.runtime_agents(cx)
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeGitStatus {
                project_id,
                completion,
            } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.runtime_git_target(project_id)
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeGitDiff {
                project_id,
                path,
                completion,
            } => {
                let result = if self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed
                {
                    Err(closing_snapshot_error())
                } else {
                    self.runtime_git_diff_target(project_id, path)
                };
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeGitOpen {
                project_id,
                binding,
                path,
                kind,
                completion,
            } => {
                let result =
                    self.handle_runtime_git_open(project_id, binding, path, kind, window, cx);
                let _ = completion.try_send(result);
            }
            SltermShellEvent::RuntimeGitRefresh { project_id } => {
                // Git 写已完成；只刷新同一项目的 Commit 视图，其他视图由 watcher 刷新。
                if !(self.close_in_progress
                    || self.application_close.is_some()
                    || self.close_completed)
                {
                    self.refresh_commit_view_for_project(project_id, window, cx);
                }
            }
            SltermShellEvent::OpenDirectories(paths) => {
                for path in paths {
                    match CanonicalPath::new(path) {
                        Ok(path) => {
                            self.open_project_with_completion(
                                path,
                                window,
                                cx,
                                |result, _, _, _| {
                                    if let Err(error) = result {
                                        log::warn!("打开外部目录失败: {error}");
                                    }
                                },
                            );
                        }
                        Err(error) => log::warn!("外部目录路径无效: {error}"),
                    }
                }
            }
        }
    }
}

fn parse_new_terminal_paths(
    project_root: Option<String>,
    cwd: Option<String>,
) -> Result<(Option<CanonicalPath>, Option<CanonicalPath>), JsonRpcError> {
    let project_root = project_root
        .map(CanonicalPath::new)
        .transpose()
        .map_err(|_| invalid_new_terminal_request())?;
    let cwd = cwd
        .map(CanonicalPath::new)
        .transpose()
        .map_err(|_| invalid_new_terminal_request())?;
    Ok((project_root, cwd))
}

fn invalid_new_terminal_request() -> JsonRpcError {
    handover_error(
        DomainErrorCode::InvalidRequest,
        -32000,
        "invalid new terminal path",
    )
}

fn new_terminal_handover_error(error: AppRootError) -> JsonRpcError {
    match error {
        AppRootError::Closing => closing_handover_error(),
        AppRootError::Focus(FocusError::ModalActive)
        | AppRootError::NewTerminalTargetUnauthorized
        | AppRootError::Project(ProjectCommandError::TerminalCwdOutsideProject) => handover_error(
            DomainErrorCode::Unauthorized,
            -32002,
            "new terminal is not authorized",
        ),
        _ => handover_error(
            DomainErrorCode::NotReady,
            -32001,
            "new terminal is not ready",
        ),
    }
}

fn invalid_open_project_request() -> JsonRpcError {
    handover_error(
        DomainErrorCode::InvalidRequest,
        -32000,
        "invalid project root",
    )
}

fn open_project_handover_error(error: AppRootError) -> JsonRpcError {
    match error {
        AppRootError::Closing => closing_handover_error(),
        AppRootError::Focus(FocusError::ModalActive) => handover_error(
            DomainErrorCode::Unauthorized,
            -32002,
            "project activation is not authorized",
        ),
        _ => handover_error(
            DomainErrorCode::NotReady,
            -32001,
            "open project is not ready",
        ),
    }
}

fn invalid_open_file_request() -> JsonRpcError {
    handover_error(DomainErrorCode::InvalidRequest, -32000, "invalid file path")
}

pub(super) fn open_file_handover_error(error: AppRootError) -> JsonRpcError {
    match error {
        AppRootError::Closing => closing_handover_error(),
        AppRootError::Focus(FocusError::ModalActive)
        | AppRootError::OpenFileTargetUnauthorized
        | AppRootError::DocumentOpen(DocumentOpenError::Unauthorized) => handover_error(
            DomainErrorCode::Unauthorized,
            -32002,
            "open file is not authorized",
        ),
        AppRootError::DocumentOpen(DocumentOpenError::Io(error))
            if error.kind() == std::io::ErrorKind::InvalidInput =>
        {
            invalid_open_file_request()
        }
        _ => handover_error(DomainErrorCode::NotReady, -32001, "open file is not ready"),
    }
}

fn closing_handover_error() -> JsonRpcError {
    handover_error(DomainErrorCode::Closing, -32004, "closing")
}

fn closing_snapshot_error() -> JsonRpcError {
    handover_error(DomainErrorCode::Closing, -32004, "closing")
}

/// Markdown 链接未打开时给出封闭原因；不携带 URL、路径或系统错误正文。
pub(crate) fn notify_markdown_link_failure(failure: MarkdownLinkFailure, cx: &mut App) {
    use crate::i18n::Message;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let message = match failure {
        MarkdownLinkFailure::UnsupportedTarget => Message::NotifyMarkdownLinkUnsupported,
        MarkdownLinkFailure::Unauthorized => Message::NotifyMarkdownLinkUnauthorized,
        MarkdownLinkFailure::MissingTarget => Message::NotifyMarkdownLinkMissing,
        MarkdownLinkFailure::UnreadableTarget => Message::NotifyMarkdownLinkUnreadable,
        MarkdownLinkFailure::SystemOpenFailed => Message::NotifyMarkdownLinkSystemFailed,
    };
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language.text(message).to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 新建终端命令失败：入口已有用户操作，必须给出 typed 可见反馈。
pub(crate) fn notify_new_terminal_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyNewTerminalFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 设置页停用失败：卸载待完成事实点亮任务栏错误，按同一来源键清除。
pub(crate) fn raise_hook_uninstall_taskbar() {
    crate::notify::apply_taskbar_signal(
        crate::taskbar::TaskbarSignal::ProcessErrorRaised(
            crate::taskbar::ProcessErrorSource::HookUninstall,
        ),
        crate::windowing::focus::published_hwnd(),
    );
}

pub(crate) fn clear_hook_uninstall_taskbar() {
    crate::notify::apply_taskbar_signal(
        crate::taskbar::TaskbarSignal::ProcessErrorCleared(
            crate::taskbar::ProcessErrorSource::HookUninstall,
        ),
        crate::windowing::focus::published_hwnd(),
    );
}

/// 退出卸载回执：失败只本次通知并写审计，不阻断退出。
pub(crate) fn notify_hook_exit_report(report: &crate::ai_hook::HookExitReport, cx: &mut App) {
    let result = if report.problematic() {
        crate::audit::AuditResult::Suspended
    } else {
        crate::audit::AuditResult::Ok
    };
    crate::audit::record(crate::audit::AuditEvent::new(
        "hook_exit_uninstall",
        "app_shell::application_close",
        result,
    ));
    if !report.problematic() {
        return;
    }
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: hook_exit_report_text(report, language),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 决定面打开后正文发生变化：旧决定已失配，必须重新选择。
pub(crate) fn notify_close_decision_stale(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyCloseDecisionStale)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 退出卸载失败的封闭明细；只含类别与 CLI 显示名，不含路径或命令。
fn hook_exit_report_text(
    report: &crate::ai_hook::HookExitReport,
    language: crate::i18n::UiLanguage,
) -> String {
    use crate::i18n::Message;
    let mut details = Vec::new();
    if !report.failures.is_empty() {
        let agents = report
            .failures
            .iter()
            .map(|agent| agent.label())
            .collect::<Vec<_>>()
            .join(", ");
        details.push(language.format(Message::NotifyHookExitAgents, &[("agents", &agents)]));
    }
    for (failed, message) in [
        (
            report.statusline_cleanup_failed,
            Message::NotifyHookExitStatuslineCleanup,
        ),
        (
            report.statusline_residue,
            Message::NotifyHookExitStatuslineResidue,
        ),
        (report.journal_pending, Message::NotifyHookExitJournal),
        (report.budget_exhausted, Message::NotifyHookExitBudget),
        (report.guard_stop_failed, Message::NotifyHookExitGuard),
        (report.lock_failed, Message::NotifyHookExitLock),
    ] {
        if failed {
            details.push(language.text(message).to_owned());
        }
    }
    let summary = language.text(Message::NotifyHookExitUninstallFailed);
    if details.is_empty() {
        return summary.to_owned();
    }
    language.format(
        Message::NotifyHookExitFailedDetails,
        &[("summary", summary), ("details", &details.join("; "))],
    )
}

/// 打开文件前没有活跃项目：命令失败必须可见，不得静默 return。
pub(crate) fn notify_open_file_no_project(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyOpenFileNoProject)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 打开文件准备或真实读取失败：给出封闭可见反馈。
pub(crate) fn notify_open_file_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyOpenFileFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 打开文件失败的分类反馈：权限与路径缺失给具体原因，其余保持泛化。
pub(crate) fn notify_open_file_failed_with(error: &AppRootError, cx: &mut App) {
    use crate::text_document::{SaveIoFailure, classify_save_io};
    let message = match error {
        AppRootError::DocumentOpen(DocumentOpenError::Unauthorized) => {
            crate::i18n::Message::NotifyOpenFileFailedPermission
        }
        AppRootError::DocumentOpen(DocumentOpenError::Io(error)) => match classify_save_io(error) {
            SaveIoFailure::PermissionDenied => crate::i18n::Message::NotifyOpenFileFailedPermission,
            SaveIoFailure::PathMissing => crate::i18n::Message::NotifyOpenFileFailedNotFound,
            _ => crate::i18n::Message::NotifyOpenFileFailed,
        },
        _ => crate::i18n::Message::NotifyOpenFileFailed,
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language.text(message).to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 重开撤销快照时真实读盘失败：保留撤销状态并给出 typed 可见反馈。
pub(crate) fn notify_document_reauthorization_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::EditorReauthorizationFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// Commit 行无法打开 Diff：保留行并给出可重试的可见错误。
pub(crate) fn notify_commit_diff_unavailable(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::CommitDiffUnavailable)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

pub(crate) fn notify_workspace_write_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyWorkspaceWriteFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

pub(crate) fn notify_settings_imported(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifySettingsImported)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

fn notify_settings_transfer_alert(message: crate::i18n::Message, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language.text(message).to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 设置导入/导出的 I/O 失败分类；导入额外区分信封无效。
fn settings_transfer_failure_message(
    error: &std::io::Error,
    importing: bool,
) -> crate::i18n::Message {
    use crate::i18n::Message;
    use crate::text_document::{SaveIoFailure, classify_save_io};
    if importing && error.kind() == std::io::ErrorKind::InvalidData {
        return Message::NotifySettingsImportFailedInvalid;
    }
    match classify_save_io(error) {
        SaveIoFailure::PermissionDenied => {
            if importing {
                Message::NotifySettingsImportFailedPermission
            } else {
                Message::NotifySettingsExportFailedPermission
            }
        }
        SaveIoFailure::DiskFull => {
            if importing {
                Message::NotifySettingsImportFailedDiskFull
            } else {
                Message::NotifySettingsExportFailedDiskFull
            }
        }
        SaveIoFailure::PathMissing => {
            if importing {
                Message::NotifySettingsImportFailedPathMissing
            } else {
                Message::NotifySettingsExportFailedPathMissing
            }
        }
        _ => {
            if importing {
                Message::NotifySettingsImportFailed
            } else {
                Message::NotifySettingsExportFailed
            }
        }
    }
}

/// 文件操作重入被拒绝：明确告知，不静默丢弃请求。
pub(crate) fn notify_file_operation_busy(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::SidebarFileOperationBusy)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 导入文件没有任何可应用字段：明确告知，不静默返回。
pub(crate) fn notify_settings_no_changes(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifySettingsNoChanges)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 壁纸原生选择器打开失败；不是读图失败，文案独立。
pub(crate) fn notify_wallpaper_pick_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::SettingsAppearanceWallpaperPickFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

pub(crate) fn notify_settings_import_failed(cx: &mut App) {
    notify_settings_transfer_alert(crate::i18n::Message::NotifySettingsImportFailed, cx);
}

pub(crate) fn notify_settings_import_failed_with(error: &std::io::Error, cx: &mut App) {
    notify_settings_transfer_alert(settings_transfer_failure_message(error, true), cx);
}

pub(crate) fn notify_settings_exported(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifySettingsExported)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

pub(crate) fn notify_settings_export_failed_with(error: &std::io::Error, cx: &mut App) {
    notify_settings_transfer_alert(settings_transfer_failure_message(error, false), cx);
}

pub(crate) fn notify_update_up_to_date(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::UpdateUpToDate)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 手动检查失败只给封闭文案：底层错误不进通知。
pub(crate) fn notify_update_check_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::UpdateCheckFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 下载结算（提示面已关闭）：完成给出安装入口，失败给出重试入口。
pub(crate) fn notify_update_download_settled(ready: bool, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let (message, severity) = if ready {
        (
            crate::i18n::Message::NotifyUpdateDownloaded,
            crate::notify::AlertSeverity::Info,
        )
    } else {
        (
            crate::i18n::Message::NotifyUpdateDownloadFailed,
            crate::notify::AlertSeverity::Warning,
        )
    };
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ActionableAlert {
            text: language.text(message).to_owned(),
            severity,
            action: crate::notify::NoticeAction::ReopenUpdatePrompt,
        },
        cx,
    );
}

pub(crate) fn notify_diagnostics_copied(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::DiagnosticsCopied)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

pub(crate) fn notify_diagnostics_exported(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::DiagnosticsExported)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

pub(crate) fn notify_backup_exported(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::BackupExported)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 历史删除失败：与项目重定位是不同动作，不得复用其文案。
pub(crate) fn notify_nav_history_delete_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NavHistoryDeleteFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

pub(crate) fn notify_project_relocation_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NavRelocateFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

pub(crate) fn notify_terminal_cwd_fallback(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyTerminalCwdFallback)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

fn workspace_repair_text(count: usize, language: crate::i18n::UiLanguage) -> String {
    language.format(
        crate::i18n::Message::NotifyWorkspaceRepairs,
        &[("count", &count.to_string())],
    )
}

/// 设置文件重置失败：原文件未改动，保留重试入口。
pub(crate) fn notify_settings_reset_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifySettingsResetFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 设置加载降级必须进入首帧汇总，并提供「打开设置」动作。
pub(crate) fn notify_settings_degraded(
    warning: crate::settings_state::SettingsLoadWarning,
    cx: &mut App,
) {
    use crate::i18n::Message;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = match warning {
        crate::settings_state::SettingsLoadWarning::Corrupted => {
            language.text(Message::SettingsStatusCorrupted).to_owned()
        }
        crate::settings_state::SettingsLoadWarning::UnsupportedVersion(version) => language.format(
            Message::SettingsStatusUnsupportedVersion,
            &[("version", &version.to_string())],
        ),
        crate::settings_state::SettingsLoadWarning::ReadFailed => {
            language.text(Message::SettingsStatusReadFailed).to_owned()
        }
    };
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
            action: crate::notify::NoticeAction::OpenSettings,
        },
        cx,
    );
}

/// 非就绪项目根的首帧汇总；入口固定在项目导航行，不携带路径。
pub(crate) fn notify_project_roots_unavailable(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.format(
        crate::i18n::Message::NotifyProjectRootsUnavailable,
        &[("count", &count.to_string())],
    );
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 启动恢复跳过或修复条目后的聚合提示；不含路径或具体条目。
pub(crate) fn notify_workspace_repairs(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = workspace_repair_text(count, language);
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
            action: crate::notify::NoticeAction::OpenSettings,
        },
        cx,
    );
}

impl super::AppRoot {
    /// 同一 typed 原因 2 秒内只提示一次；不同原因互不吞掉。
    pub(super) fn notify_close_rejected(&mut self, reason: super::CloseRejectReason, cx: &mut App) {
        const DEDUPE: std::time::Duration = std::time::Duration::from_secs(2);
        let now = std::time::Instant::now();
        if self
            .close_rejection_notices
            .get(&reason)
            .is_some_and(|at| now.saturating_duration_since(*at) < DEDUPE)
        {
            return;
        }
        self.close_rejection_notices.insert(reason, now);
        notify_close_rejected(reason, cx);
    }
}

/// 关闭拒绝的 typed 提示；决定面本身已可见时不重复提示。
pub(crate) fn notify_close_rejected(reason: super::CloseRejectReason, cx: &mut App) {
    let message = match reason {
        super::CloseRejectReason::DecisionRequired => return,
        super::CloseRejectReason::UnfinishedCloseFacts => {
            crate::i18n::Message::NotifyCloseRejectedUnfinished
        }
        super::CloseRejectReason::InProgress => crate::i18n::Message::NotifyCloseRejectedInProgress,
        super::CloseRejectReason::InFlightWork => crate::i18n::Message::NotifyCloseRejectedInFlight,
        super::CloseRejectReason::WriteUnavailable => {
            crate::i18n::Message::NotifyCloseRejectedWriteUnavailable
        }
        super::CloseRejectReason::WriteFailed => {
            crate::i18n::Message::NotifyCloseRejectedWriteFailed
        }
        super::CloseRejectReason::StoreEpochUnavailable => {
            crate::i18n::Message::NotifyCloseRejectedEpoch
        }
        super::CloseRejectReason::Internal => crate::i18n::Message::NotifyCloseRejectedInternal,
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::TypedProcessAlert {
            text: language.text(message).to_owned(),
            severity: crate::notify::AlertSeverity::Error,
            source: crate::taskbar::ProcessErrorSource::CloseFailure,
        },
        cx,
    );
}

/// 启动期自动推进的关闭事实数量。
pub(crate) fn notify_startup_close_advanced(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.format(
        crate::i18n::Message::NotifyStartupCloseAdvanced,
        &[("count", &count.to_string())],
    );
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 仍需用户处理的关闭事实数量；进入设置「未完成操作」的提示。
pub(crate) fn notify_startup_close_pending(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.format(
        crate::i18n::Message::NotifyStartupClosePending,
        &[("count", &count.to_string())],
    );
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

/// 启动期成功按 schema 最小修复的侧栏状态；不携带视图内容。
pub(crate) fn notify_side_view_states_repaired(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.format(
        crate::i18n::Message::NotifySideViewStateRepaired,
        &[("count", &count.to_string())],
    );
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Info,
            action: crate::notify::NoticeAction::OpenSettingsAcknowledgeRepairs,
        },
        cx,
    );
}

/// 无法修复的侧栏状态保留原记录，并进入后续设置区处理。
pub(crate) fn notify_side_view_states_damaged(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.format(
        crate::i18n::Message::NotifySideViewStateDamaged,
        &[("count", &count.to_string())],
    );
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
            action: crate::notify::NoticeAction::OpenSettingsAcknowledgeRepairs,
        },
        cx,
    );
}

/// 关闭失败事实出现：按封闭来源键点亮任务栏错误，不合成 pane。
pub(crate) fn raise_close_failure_taskbar() {
    crate::notify::apply_taskbar_signal(
        crate::taskbar::TaskbarSignal::ProcessErrorRaised(
            crate::taskbar::ProcessErrorSource::CloseFailure,
        ),
        crate::windowing::focus::published_hwnd(),
    );
}

/// 失败关闭重试成功或用户关闭提示后，只清除该来源的错误态。
pub(crate) fn clear_close_failure_taskbar() {
    crate::notify::apply_taskbar_signal(
        crate::taskbar::TaskbarSignal::ProcessErrorCleared(
            crate::taskbar::ProcessErrorSource::CloseFailure,
        ),
        crate::windowing::focus::published_hwnd(),
    );
}

/// 强制退出的 Save 决定未能落盘：取消本次强制退出并保留失败事实。
pub(crate) fn notify_force_exit_save_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::NotifyCloseFailureForceSaveFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 损坏侧栏状态经设置区显式重置成功。
pub(crate) fn notify_side_view_state_reset_succeeded(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::SettingsUnfinishedResetSucceeded)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 重置写请求失败：保留损坏记录与写屏障，允许用户再次重试。
pub(crate) fn notify_side_view_state_reset_failed(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text: language
                .text(crate::i18n::Message::SettingsUnfinishedResetFailed)
                .to_owned(),
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 旧版侧栏布局按无记录处理：独立类别提示，不计入损坏/修复计数。
pub(crate) fn notify_sidebar_layout_reset(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language
        .text(crate::i18n::Message::NotifySidebarLayoutReset)
        .to_owned();
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Info,
            action: crate::notify::NoticeAction::OpenSettingsAcknowledgeRepairs,
        },
        cx,
    );
}

/// Agent 历史恢复失败的真实阶段；只用于 typed 提示，不携带路径或正文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentHistoryRestoreFailure {
    PathUnavailable,
    ProjectBusy,
    SnapshotBusy,
    FocusFailed,
    TerminalFailed,
    ProjectFailed,
    Stale,
}

impl AgentHistoryRestoreFailure {
    fn message(self) -> crate::i18n::Message {
        match self {
            Self::PathUnavailable => crate::i18n::Message::NotifyAgentHistoryRestorePathUnavailable,
            Self::ProjectBusy => crate::i18n::Message::NotifyAgentHistoryRestoreProjectBusy,
            Self::SnapshotBusy => crate::i18n::Message::NotifyAgentHistoryRestoreSnapshotBusy,
            Self::FocusFailed => crate::i18n::Message::NotifyAgentHistoryRestoreFocusFailed,
            Self::TerminalFailed => crate::i18n::Message::NotifyAgentHistoryRestoreTerminalFailed,
            Self::ProjectFailed => crate::i18n::Message::NotifyAgentHistoryRestoreProjectFailed,
            Self::Stale => crate::i18n::Message::NotifyAgentHistoryRestoreStale,
        }
    }
}

/// 历史恢复失败按真实阶段提示，已归属与未归属行共用。
pub(crate) fn notify_agent_history_restore_failed(
    failure: AgentHistoryRestoreFailure,
    cx: &mut App,
) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language.text(failure.message()).to_owned();
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

/// 成功判定为终端已创建且恢复命令已排队；随后立即提示。
pub(crate) fn notify_agent_history_restore_succeeded(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language
        .text(crate::i18n::Message::NotifyAgentHistoryRestoreSucceeded)
        .to_owned();
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Info,
        },
        cx,
    );
}

/// 旧版 Agent 文件根身份按默认状态重置；独立提示，不与修复计数混淆。
pub(crate) fn notify_agent_files_state_reset(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language
        .text(crate::i18n::Message::NotifyAgentFilesStateReset)
        .to_owned();
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ActionableAlert {
            text,
            severity: crate::notify::AlertSeverity::Info,
            action: crate::notify::NoticeAction::OpenSettingsAcknowledgeRepairs,
        },
        cx,
    );
}

/// 设置页恢复命中当前宿主不可用页时的显式提示。
pub(crate) fn notify_settings_page_fallback(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language
        .text(crate::i18n::Message::NotifySettingsPageFallback)
        .to_owned();
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

pub(crate) fn notify_workspace_recovered(
    notice: crate::persistence::startup::WorkspaceRecoveryNotice,
    cx: &mut App,
) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let message = match notice {
        crate::persistence::startup::WorkspaceRecoveryNotice::RestoredFromBackup => {
            crate::i18n::Message::NotifyWorkspaceRestoredFromBackup
        }
        crate::persistence::startup::WorkspaceRecoveryNotice::Isolated => {
            crate::i18n::Message::NotifyWorkspaceIsolated
        }
    };
    crate::notify::deliver_startup_summary(
        &crate::notify::Notification::ProcessAlert {
            text: language.text(message).to_owned(),
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

fn document_save_error_text(
    error: &crate::text_document::SaveError,
    language: crate::i18n::UiLanguage,
) -> String {
    use crate::text_document::SaveError;
    match error {
        SaveError::Changed => language
            .text(crate::i18n::Message::EditorSaveChanged)
            .to_owned(),
        SaveError::ReadOnly => language
            .text(crate::i18n::Message::EditorSaveReadOnly)
            .to_owned(),
        SaveError::Unauthorized => language
            .text(crate::i18n::Message::EditorSaveFailedUnauthorized)
            .to_owned(),
        SaveError::TargetOpen => language
            .text(crate::i18n::Message::EditorSaveFailedTargetOpen)
            .to_owned(),
        SaveError::TargetExists => language
            .text(crate::i18n::Message::EditorSaveFailedTargetExists)
            .to_owned(),
        SaveError::Unrepresentable => language
            .text(crate::i18n::Message::EditorSaveFailedUnrepresentable)
            .to_owned(),
        SaveError::Io(error) => {
            use crate::i18n::Message;
            use crate::text_document::{SaveIoFailure, classify_save_io};
            match classify_save_io(error) {
                SaveIoFailure::PermissionDenied => language
                    .text(Message::EditorSaveFailedPermission)
                    .to_owned(),
                SaveIoFailure::Locked => language.text(Message::EditorSaveFailedLocked).to_owned(),
                SaveIoFailure::DiskFull => {
                    language.text(Message::EditorSaveFailedDiskFull).to_owned()
                }
                SaveIoFailure::PathMissing => language
                    .text(Message::EditorSaveFailedPathMissing)
                    .to_owned(),
                SaveIoFailure::Other => language.text(Message::EditorSaveFailedIo).to_owned(),
            }
        }
    }
}

fn application_close_decision_text(count: usize, language: crate::i18n::UiLanguage) -> String {
    language.format(
        crate::i18n::Message::EditorCloseWindowDetail,
        &[("count", &count.to_string())],
    )
}

/// hook 自愈失败只呈现封闭类别与 CLI 显示名，不携带命令或配置正文。
fn ai_hook_alert_text(
    kind: crate::ai_hook::HookFailureKind,
    language: crate::i18n::UiLanguage,
) -> String {
    use crate::i18n::Message;
    match kind {
        crate::ai_hook::HookFailureKind::Install { agent } => {
            let display = slterm_agents::AgentKind::parse(&agent)
                .map_or(agent, |kind| kind.display_name().to_owned());
            language.format(Message::NotifyHookInstallFailed, &[("agent", &display)])
        }
        crate::ai_hook::HookFailureKind::Settings => language
            .text(Message::NotifyHookSettingsUnreadable)
            .to_owned(),
    }
}

pub(crate) fn notify_ai_hook_failure(kind: crate::ai_hook::HookFailureKind, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = ai_hook_alert_text(kind, language);
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

pub(crate) fn notify_hooks_draft_close_pending(cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = language
        .text(crate::i18n::Message::SettingsAgentsHooksClosePending)
        .to_owned();
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

pub(crate) fn notify_application_close_decision_required(count: usize, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = application_close_decision_text(count, language);
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Warning,
        },
        cx,
    );
}

pub(crate) fn notify_document_save_error(error: &crate::text_document::SaveError, cx: &mut App) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = document_save_error_text(error, language);
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

fn document_save_state_text(
    error: slterm_document::SaveTransactionError,
    language: crate::i18n::UiLanguage,
) -> String {
    if error == slterm_document::SaveTransactionError::ReadOnly {
        language
            .text(crate::i18n::Message::EditorSaveReadOnly)
            .to_owned()
    } else {
        language.format(
            crate::i18n::Message::EditorSaveFailed,
            &[("error", &error.to_string())],
        )
    }
}

pub(crate) fn notify_document_save_state(
    error: slterm_document::SaveTransactionError,
    cx: &mut App,
) {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let text = document_save_state_text(error, language);
    crate::notify::deliver_process_alert(
        &crate::notify::Notification::ProcessAlert {
            text,
            severity: crate::notify::AlertSeverity::Error,
        },
        cx,
    );
}

#[cfg(test)]
mod document_save_notice_tests {
    use super::{
        ai_hook_alert_text, application_close_decision_text, document_save_error_text,
        document_save_state_text, hook_exit_report_text, workspace_repair_text,
    };
    use crate::ai_hook::HookFailureKind;
    use crate::i18n::{Message, UiLanguage};
    use crate::text_document::SaveError;

    /// 退出卸载失败必须逐类显式列出，且只含 CLI 显示名与封闭类别。
    #[test]
    fn hook_exit_report_text_lists_each_failure_category() {
        use crate::ai_hook::HookExitReport;
        use slterm_settings::AgentHook;
        let report = HookExitReport {
            failures: vec![AgentHook::Claude, AgentHook::Codex],
            guard_stop_failed: true,
            lock_failed: true,
            budget_exhausted: true,
            statusline_cleanup_failed: true,
            statusline_residue: true,
            journal_pending: true,
        };
        for language in [UiLanguage::EnUs, UiLanguage::ZhCn] {
            let text = hook_exit_report_text(&report, language);
            assert!(text.contains("Claude") && text.contains("Codex"), "{text}");
            for message in [
                Message::NotifyHookExitStatuslineCleanup,
                Message::NotifyHookExitStatuslineResidue,
                Message::NotifyHookExitJournal,
                Message::NotifyHookExitBudget,
                Message::NotifyHookExitGuard,
                Message::NotifyHookExitLock,
            ] {
                assert!(text.contains(language.text(message)), "{text}");
            }
            assert!(!text.contains("C:"), "不得携带路径: {text}");
            assert!(!text.contains('\\'), "不得携带路径: {text}");
        }
        let clean = HookExitReport::default();
        assert_eq!(
            hook_exit_report_text(&clean, UiLanguage::EnUs),
            UiLanguage::EnUs
                .text(Message::NotifyHookExitUninstallFailed)
                .to_owned()
        );
    }

    /// 启动恢复聚合提示带计数且不插入路径或具体条目。
    #[test]
    fn workspace_repair_notice_states_the_skipped_item_count() {
        let en = workspace_repair_text(3, UiLanguage::EnUs);
        assert!(en.contains('3'), "必须显示条目数: {en}");
        assert!(!en.contains("C:"), "提示不得携带路径: {en}");
        let zh = workspace_repair_text(3, UiLanguage::ZhCn);
        assert!(zh.contains('3'), "必须显示条目数: {zh}");
    }

    /// 保存失败文案按封闭类别 typed 展示，英文界面不得出现中文底层错误。
    #[test]
    fn save_failure_text_is_typed_without_raw_errors() {
        use std::io;
        let errors = [
            SaveError::Changed,
            SaveError::ReadOnly,
            SaveError::Unauthorized,
            SaveError::TargetOpen,
            SaveError::TargetExists,
            SaveError::Unrepresentable,
            SaveError::Io(io::Error::other("disk")),
        ];
        for error in errors {
            let en = document_save_error_text(&error, UiLanguage::EnUs);
            assert!(
                !en.chars().any(|c| (0x4e00..=0x9fff).contains(&(c as u32))),
                "英文文案不得含中文: {en}"
            );
        }
    }

    #[test]
    fn ai_hook_alert_uses_display_name_and_no_synthetic_command() {
        let install = HookFailureKind::Install {
            agent: "claude".to_owned(),
        };
        let en = ai_hook_alert_text(install.clone(), UiLanguage::EnUs);
        assert_eq!(
            en,
            UiLanguage::EnUs.format(
                Message::NotifyHookInstallFailed,
                &[("agent", "Claude Code")]
            )
        );
        let zh = ai_hook_alert_text(install, UiLanguage::ZhCn);
        assert!(zh.contains("Claude Code"), "中文提示同样带显示名: {zh}");
        assert!(!en.contains("slterm-hook") && !zh.contains("slterm-hook"));
        assert_eq!(
            ai_hook_alert_text(HookFailureKind::Settings, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::NotifyHookSettingsUnreadable)
        );
    }

    #[test]
    fn application_close_decision_notice_preserves_document_count() {
        assert_eq!(
            application_close_decision_text(2, UiLanguage::EnUs),
            UiLanguage::EnUs.format(Message::EditorCloseWindowDetail, &[("count", "2")])
        );
    }

    #[test]
    fn save_failures_keep_specific_user_visible_causes() {
        assert_eq!(
            document_save_error_text(&SaveError::Changed, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveChanged)
        );
        assert_eq!(
            document_save_error_text(&SaveError::ReadOnly, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveReadOnly)
        );
        assert_eq!(
            document_save_state_text(
                slterm_document::SaveTransactionError::ReadOnly,
                UiLanguage::EnUs,
            ),
            UiLanguage::EnUs.text(Message::EditorSaveReadOnly)
        );
        let error = SaveError::Unauthorized;
        assert_eq!(
            document_save_error_text(&error, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveFailedUnauthorized),
            "未授权保存必须使用 typed 文案，不得拼接底层错误"
        );
        let permission = SaveError::Io(std::io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED as i32,
        ));
        assert_eq!(
            document_save_error_text(&permission, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveFailedPermission)
        );
        let locked = SaveError::Io(std::io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32,
        ));
        assert_eq!(
            document_save_error_text(&locked, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveFailedLocked)
        );
        let disk_full = SaveError::Io(std::io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_DISK_FULL as i32,
        ));
        assert_eq!(
            document_save_error_text(&disk_full, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveFailedDiskFull)
        );
        let missing = SaveError::Io(std::io::Error::from_raw_os_error(
            windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32,
        ));
        assert_eq!(
            document_save_error_text(&missing, UiLanguage::EnUs),
            UiLanguage::EnUs.text(Message::EditorSaveFailedPathMissing)
        );
    }
}

#[cfg(test)]
mod open_file_handover_error_tests {
    use super::*;

    fn open_io_error(kind: std::io::ErrorKind, message: &'static str) -> AppRootError {
        AppRootError::DocumentOpen(DocumentOpenError::Io(std::io::Error::new(kind, message)))
    }

    #[test]
    fn open_file_errors_preserve_protocol_boundary_without_paths() {
        let private_path = "D:/private/project/file.txt";
        let cases = [
            (AppRootError::Closing, DomainErrorCode::Closing),
            (
                AppRootError::Focus(FocusError::ModalActive),
                DomainErrorCode::Unauthorized,
            ),
            (
                AppRootError::OpenFileTargetUnauthorized,
                DomainErrorCode::Unauthorized,
            ),
            (
                AppRootError::DocumentOpen(DocumentOpenError::Unauthorized),
                DomainErrorCode::Unauthorized,
            ),
            (
                open_io_error(std::io::ErrorKind::PermissionDenied, private_path),
                DomainErrorCode::NotReady,
            ),
            (
                open_io_error(std::io::ErrorKind::InvalidInput, private_path),
                DomainErrorCode::InvalidRequest,
            ),
            (
                open_io_error(std::io::ErrorKind::NotFound, private_path),
                DomainErrorCode::NotReady,
            ),
        ];
        for (error, expected) in cases {
            let error = open_file_handover_error(error);
            assert_eq!(error.data.unwrap().code, expected);
            assert!(!error.message.contains(private_path));
        }
    }
}

#[cfg(test)]
mod handover_completion_guard_tests {
    use super::*;

    #[test]
    fn dropping_unsettled_guard_returns_closing_without_a_window() {
        let (completion, response) = std::sync::mpsc::sync_channel(1);
        drop(HandoverCompletionGuard::new(completion));
        let error = response.try_recv().unwrap().unwrap_err();
        assert_eq!(error.code, -32004);
        assert_eq!(
            error.data.map(|data| data.code),
            Some(DomainErrorCode::Closing)
        );
    }

    #[test]
    fn completed_guard_does_not_send_a_second_response() {
        let (completion, response) = std::sync::mpsc::sync_channel(1);
        HandoverCompletionGuard::new(completion).send(Ok(HandoverResponse::accepted()));
        assert!(response.try_recv().unwrap().unwrap().is_accepted());
        assert!(response.try_recv().is_err());
    }
}

#[cfg(test)]
mod settings_transfer_error_tests {
    use std::io::{Error, ErrorKind};

    use super::*;
    use crate::i18n::Message;

    #[test]
    fn settings_transfer_errors_are_classified() {
        assert_eq!(
            settings_transfer_failure_message(&Error::new(ErrorKind::InvalidData, "x"), true),
            Message::NotifySettingsImportFailedInvalid
        );
        assert_eq!(
            settings_transfer_failure_message(&Error::from_raw_os_error(5), true),
            Message::NotifySettingsImportFailedPermission
        );
        assert_eq!(
            settings_transfer_failure_message(&Error::from_raw_os_error(112), false),
            Message::NotifySettingsExportFailedDiskFull
        );
        assert_eq!(
            settings_transfer_failure_message(&Error::from_raw_os_error(2), true),
            Message::NotifySettingsImportFailedPathMissing
        );
        assert_eq!(
            settings_transfer_failure_message(&Error::other("x"), false),
            Message::NotifySettingsExportFailed
        );
    }
}
