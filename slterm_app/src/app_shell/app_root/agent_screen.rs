//! Agent 屏幕看门狗：1 Hz 采样终端尾部文本并交给 AgentHub 识别。
//!
//! 采样与托盘快照同拍但解耦：托盘关闭时仍运行，未装 hook 的 pane 由屏幕
//! chrome 建立身份与状态。读取经 worker 文本快照命令，等待在后台执行体
//! 完成，GPUI 前台不锁实时网格。

use std::time::Duration;

use gpui::Context;
use slterm_workspace::RunIntent;

use super::AppRoot;
use super::task_service::{CancellationToken, TaskId};
use crate::gpui_terminal::PaneId;

/// 单轮等待 worker 文本快照的上限；超时的 pane 下一拍重试。
const SCREEN_SAMPLE_TIMEOUT: Duration = Duration::from_millis(750);
/// 屏幕识别只看当前屏幕附近的尾部行，含最近几行回滚。
const SCREEN_TAIL_LINES: usize = 24;

impl AppRoot {
    /// 前台节拍入口：收集存活终端的文本快照请求，后台等待后回前台识别。
    pub(crate) fn poll_agent_screen(&mut self, cx: &mut Context<'_, Self>) {
        if !crate::background_tasks::enabled(crate::background_tasks::AGENT_SCREEN_WATCHDOG) {
            return;
        }
        // 上一轮仍在等待回执时跳过本拍；下一拍自动重试。
        if self.tasks.is_registered(TaskId::AgentScreenWatchdog) {
            return;
        }
        let mut receivers = Vec::new();
        for terminal in self.snapshot.terminals() {
            if terminal.run_intent() != RunIntent::Launch {
                continue;
            }
            let Some((panel_id, view)) =
                self.terminal_panel(terminal.project_id(), terminal.id(), cx)
            else {
                continue;
            };
            let pane = PaneId(panel_id.sequence());
            if self.agents.host(pane).is_none() {
                continue;
            }
            let Ok(receiver) = view.read(cx).runtime_text_snapshot() else {
                continue;
            };
            receivers.push((pane, receiver));
        }
        if receivers.is_empty() {
            return;
        }
        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with(
            TaskId::AgentScreenWatchdog,
            CancellationToken::new(),
            move || {
                let samples = executor.spawn(async move {
                    receivers
                        .into_iter()
                        .filter_map(|(pane, receiver)| {
                            let snapshot = receiver.recv_timeout(SCREEN_SAMPLE_TIMEOUT).ok()?;
                            Some((pane, snapshot.text))
                        })
                        .collect::<Vec<_>>()
                });
                cx.spawn(async move |this, cx| {
                    let samples = samples.await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.apply_agent_screen_samples(samples, cx);
                        });
                    });
                })
            },
        );
        if registration.is_err() {
            log::debug!("屏幕看门狗任务未登记");
        }
    }

    /// 把一轮屏幕样本交给 AgentHub；身份或状态变化时刷新导航并请求重绘。
    pub(crate) fn apply_agent_screen_samples(
        &mut self,
        samples: Vec<(PaneId, String)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::AgentScreenWatchdog);
        let mut changed = false;
        for (pane, text) in samples {
            let tail = crate::agent_host::screen_tail(&text, SCREEN_TAIL_LINES);
            changed |= self.agents.observe_screen(pane, &tail);
        }
        if changed {
            // 页签状态点与导航行同源，重绘即可读取最新 AgentHub 状态。
            self.sync_nav_rows(cx);
            cx.notify();
        }
    }

    /// 测试接缝：跳过 worker 读取，直接注入一轮屏幕样本。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn poll_agent_screen_with_samples(
        &mut self,
        samples: Vec<(PaneId, String)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_agent_screen_samples(samples, cx);
    }
}
