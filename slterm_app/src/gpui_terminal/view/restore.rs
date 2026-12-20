//! Agent 会话恢复：就绪信号或有界超时后，每个 PTY 代次只注入一次。

use gpui::Context;
use slterm_agents::AgentSession;

use super::TerminalView;
use crate::app_shell::app_root::navigation::{
    restore_injection_timeout, restore_shell_from_program,
};
use crate::app_shell::config::Settings;

/// 恢复命令的排队结论：只表达任务已接管，不等于真实注入成功。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentCommandQueueOutcome {
    Queued,
    Unavailable,
}

pub(crate) struct PendingResume {
    pub(super) command: String,
    /// 丢弃即取消；提示符提前就绪时不保留迟到写入。
    _timeout: gpui::Task<()>,
}

impl TerminalView {
    /// 测试观察点：待注入的 Agent 命令是否存在。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn has_pending_agent_command_for_test(&self) -> bool {
        self.pending_resume.is_some()
    }

    /// 只有恢复与显式重连调用；普通新建不从历史状态派生命令。
    pub(crate) fn schedule_agent_resume(
        &mut self,
        agent: Option<&AgentSession>,
        cx: &mut Context<'_, Self>,
    ) {
        if !cx
            .try_global::<Settings>()
            .is_none_or(|settings| settings.resume_ai)
        {
            return;
        }
        let Some(command) = agent.and_then(AgentSession::resume_command) else {
            return;
        };
        let _ = self.schedule_agent_command(command, cx);
    }

    /// 历史恢复与重连的 Agent 命令注入：命令必须由 AgentCatalog 构造并校验；
    /// 在真实提示符或超时后只执行一次，退出、关闭、重连替换与 View 销毁取消待注入任务。
    pub(crate) fn schedule_agent_command(
        &mut self,
        command: String,
        cx: &mut Context<'_, Self>,
    ) -> AgentCommandQueueOutcome {
        self.pending_resume = None;
        if self.exited.is_some() {
            return AgentCommandQueueOutcome::Unavailable;
        }
        let delay = restore_injection_timeout(restore_shell_from_program(
            self.exec_context
                .as_ref()
                .and_then(crate::completion::PaneExecContext::shell_program),
        ));
        let executor = cx.background_executor().clone();
        let timeout = cx.spawn(async move |this, cx| {
            executor.timer(delay).await;
            let _ = this.update(cx, |view, cx| {
                view.inject_agent_resume();
                cx.notify();
            });
        });
        self.pending_resume = Some(PendingResume {
            command,
            _timeout: timeout,
        });
        self.inject_agent_resume_if_ready();
        AgentCommandQueueOutcome::Queued
    }

    /// 不可变帧中的真实提示符边界是唯一提前就绪证据。
    pub(super) fn inject_agent_resume_if_ready(&mut self) {
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.prompt().is_some())
        {
            self.inject_agent_resume();
        }
    }

    fn inject_agent_resume(&mut self) {
        let Some(pending) = self.pending_resume.take() else {
            return;
        };
        let PendingResume { command, _timeout } = pending;
        if self.exited.is_some() {
            return;
        }
        let mut command = command.into_bytes();
        command.push(b'\r');
        let sent = self
            .send_worker_command(slterm_terminal::event_loop::Msg::Input(
                std::borrow::Cow::Owned(command),
            ))
            .is_ok();
        if !sent {
            // 不携带命令正文；本代次已消费，不以自动重试制造重复执行。
            // 单次发送失败是瞬态提示，不替换终端画面。
            self.notice = Some("Agent 会话恢复注入失败".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn resume_delay_is_shell_specific_and_bounded() {
        use crate::app_shell::app_root::navigation::RestoreShell;

        for shell in ["cmd.exe", "C:/Windows/System32/CMD.EXE"] {
            assert_eq!(restore_shell_from_program(Some(shell)), RestoreShell::Cmd);
            assert_eq!(
                restore_injection_timeout(RestoreShell::Cmd),
                Duration::from_millis(500)
            );
        }
        for shell in ["pwsh.exe", "C:/PowerShell/7/powershell.exe"] {
            assert_eq!(
                restore_shell_from_program(Some(shell)),
                RestoreShell::PowerShell
            );
            assert_eq!(
                restore_injection_timeout(RestoreShell::PowerShell),
                Duration::from_secs(10)
            );
        }
        for shell in [None, Some("bash.exe")] {
            assert_eq!(
                restore_shell_from_program(shell),
                RestoreShell::Other,
                "未知程序不得冒充 PowerShell"
            );
            assert_eq!(
                restore_injection_timeout(RestoreShell::Other),
                Duration::from_secs(10)
            );
        }
    }
}
