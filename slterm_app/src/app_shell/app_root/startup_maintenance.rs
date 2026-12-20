//! 启动关闭事实：writer 就绪后自动推进可安全阶段，并汇报待处理数量。

use std::sync::mpsc::TryRecvError;

use gpui::Context;

use super::AppRoot;
use super::events;
use super::side_view::workspace_view_state_registry;

impl AppRoot {
    /// 提交前意图与纯数据库阶段交给唯一写线程；其余只提示待处理。
    fn deferred_startup_close_count(&self) -> usize {
        let report = self.startup_close_report;
        report
            .pending
            .saturating_add(report.auto_advance)
            .saturating_add(report.discard_before_commit)
    }

    pub(super) fn request_startup_close_advance(&mut self, cx: &mut Context<'_, Self>) {
        let report = self.startup_close_report;
        if report.auto_advance + report.discard_before_commit == 0 {
            if report.pending > 0 {
                let pending = report.pending;
                cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
            }
            return;
        }
        let Some(writer) = &self.project_writer else {
            let pending = self.deferred_startup_close_count();
            if pending > 0 {
                cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
            }
            return;
        };
        match writer.advance_startup_close_facts(workspace_view_state_registry()) {
            Ok(receipt) => self.startup_close_advance = Some(receipt),
            Err(error) => {
                log::warn!("could not queue startup close advancement: {error}");
                let pending = self.deferred_startup_close_count();
                if pending > 0 {
                    cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
                }
            }
        }
    }

    /// 事件泵轮询写线程回执；只汇报计数，不携带关闭身份或路径。
    pub(super) fn poll_startup_close_advance(&mut self, cx: &mut Context<'_, Self>) {
        let Some(receipt) = self.startup_close_advance.as_ref() else {
            return;
        };
        match receipt.try_recv() {
            Ok(Ok(outcome)) => {
                self.startup_close_advance = None;
                let handled = outcome.advanced + outcome.discarded;
                if handled > 0 {
                    cx.defer(move |cx| events::notify_startup_close_advanced(handled, cx));
                }
                if outcome.pending > 0 {
                    let pending = outcome.pending;
                    cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
                }
                cx.notify();
            }
            Ok(Err(error)) => {
                self.startup_close_advance = None;
                log::warn!("startup close advancement failed: {error}");
                let pending = self.deferred_startup_close_count();
                if pending > 0 {
                    cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.startup_close_advance = None;
                log::warn!("startup close advancement worker disconnected");
                let pending = self.deferred_startup_close_count();
                if pending > 0 {
                    cx.defer(move |cx| events::notify_startup_close_pending(pending, cx));
                }
            }
        }
    }
}
