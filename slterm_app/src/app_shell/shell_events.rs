//! 壳事件类型与有界投递 helper。
//!
//! 事件只携带稳定身份与一次性回执；领域消费者在 AppRoot 事件泵中实现。
//! 所有投递都是非阻塞 `try_send`，队列满或断连映射结构化错误。

use std::sync::mpsc;

use crate::gpui_terminal::PaneId;
use crate::single_instance::{HandoverFailure, HandoverIntent};

/// 壳跨线程唤醒事件；生产者与消费归各领域模块。
pub(crate) enum SltermShellEvent {
    /// 消费(右键「在此处打开」/on_open_urls 落盘)归窗口/平台域;本模块只登记发送端。
    #[allow(dead_code)] // 打开目录载荷由平台消费，壳事件本身只负责转发。
    OpenDirectories(Vec<String>),
    /// toast 点击回窗(统一走窗口 facade)。
    /// 托盘左键/菜单「显示」同样走这条单窗回窗语义。
    NotificationFocus(Option<PaneId>),
    /// 权限确认 toast 的动作按钮回传(只携回窗目标;不回写权限决定)。
    NotificationChoice { pane_id: PaneId },
    /// 托盘「退出」:与关窗同一条退出链(终局快照 + 退出)。
    TrayQuit,
    /// 系统关机/注销守卫投递：复用与托盘退出相同的统一关闭链。
    SessionEndRequested,
    /// 工作区状态后台写失败；不携带路径、SQL 或状态正文。
    WorkspaceWriteFailed,
    /// Document 崩溃快照后台写失败；不携带路径或正文。
    DocumentSnapshotWriteFailed,
    /// 更新检查结果；只在前台决定提示、下载或跳过。
    UpdateAvailable(crate::update_check::UpdateCheckResult),
    /// Hook 安装自愈失败；只携带封闭类别，前台按语言呈现。
    AiHookAlert(crate::ai_hook::HookFailureKind),
    /// 命名管道 hook 事件；前台按 pane 所有权门路由到 AgentHub。
    AiHookEvents(Vec<crate::ai_hook::AiHookEvent>),
    /// 启动时副本恢复或双损隔离已完成；只携带封闭通知类型。
    WorkspaceRecovered(crate::persistence::startup::WorkspaceRecoveryNotice),
    /// 第二实例意图与一次性完成回执；AppRoot 前台消费，真实完成后答复。
    Handover {
        intent: HandoverIntent,
        completion: mpsc::SyncSender<Result<(), HandoverFailure>>,
    },
}

pub(crate) const SHELL_EVENT_CAPACITY: usize = 64;

pub(crate) fn shell_event_channel() -> (
    mpsc::SyncSender<SltermShellEvent>,
    mpsc::Receiver<SltermShellEvent>,
) {
    mpsc::sync_channel(SHELL_EVENT_CAPACITY)
}

pub(crate) fn try_send_shell_event(
    sender: &mpsc::SyncSender<SltermShellEvent>,
    event: SltermShellEvent,
    queue: &'static str,
) {
    match sender.try_send(event) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(_)) => log::warn!("{queue} event queue full"),
        Err(mpsc::TrySendError::Disconnected(_)) => log::debug!("{queue} event channel closed"),
    }
}

/// 非阻塞投递第二实例意图；调用方只在后台执行体等待完成回执。
pub(crate) fn try_send_handover(
    sender: &mpsc::SyncSender<SltermShellEvent>,
    intent: HandoverIntent,
) -> Result<mpsc::Receiver<Result<(), HandoverFailure>>, HandoverFailure> {
    let (completion, response) = mpsc::sync_channel(1);
    match sender.try_send(SltermShellEvent::Handover { intent, completion }) {
        Ok(()) => Ok(response),
        Err(mpsc::TrySendError::Full(_)) => {
            log::warn!("handover event queue full");
            Err(HandoverFailure::QueueFull)
        }
        Err(mpsc::TrySendError::Disconnected(_)) => {
            log::debug!("handover event channel closed");
            Err(HandoverFailure::Closing)
        }
    }
}
