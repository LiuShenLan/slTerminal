//! 进程树身份扫描：无 hook 的 pane 由确定性进程后代建立 Agent 身份。
//!
//! 快照读取在后台执行体；前台只消费结果。扫描失败保留上一次身份。

use gpui::Context;
use slterm_workspace::RunIntent;

use super::AppRoot;
use super::task_service::{CancellationToken, TaskId};
use crate::gpui_terminal::PaneId;

impl AppRoot {
    /// 1 Hz 节拍入口：收集存活终端的 PTY 根进程，后台扫描其进程树。
    pub(crate) fn poll_agent_identity(&mut self, cx: &mut Context<'_, Self>) {
        if self.tasks.is_registered(TaskId::AgentIdentityScan) {
            return;
        }
        let terminals = self
            .snapshot
            .terminals()
            .map(|record| (record.project_id(), record.id(), record.run_intent()))
            .collect::<Vec<_>>();
        let mut roots = Vec::new();
        for (project_id, terminal_id, intent) in terminals {
            if intent != RunIntent::Launch {
                continue;
            }
            let Some((panel_id, _)) = self.terminal_panel(project_id, terminal_id, cx) else {
                continue;
            };
            let pane = PaneId(panel_id.sequence());
            if self.agents.host(pane).is_none() {
                continue;
            }
            let registry = self.terminals.borrow();
            let Some(target) = registry.target(terminal_id) else {
                continue;
            };
            let Ok(process) = registry.process_identity(target) else {
                continue;
            };
            roots.push((pane, process.pid().get()));
        }
        if roots.is_empty() {
            return;
        }

        let executor = cx.background_executor().clone();
        let registration = self.tasks.register_with(
            TaskId::AgentIdentityScan,
            CancellationToken::new(),
            move || {
                let samples = executor.spawn(async move {
                    roots
                        .into_iter()
                        .map(|(pane, pid)| {
                            let scan = crate::process_tree::scan_agent_descendant(pid)
                                .map(|found| found.map(|(_, slug)| slug));
                            (pane, scan)
                        })
                        .collect::<Vec<_>>()
                });
                cx.spawn(async move |this, cx| {
                    let samples = samples.await;
                    cx.update(|cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.apply_agent_identity_samples(samples, cx);
                        });
                    });
                })
            },
        );
        if registration.is_err() {
            log::debug!("进程身份扫描任务未登记");
        }
    }

    /// 前台消费扫描结果：外层 None 表示快照失败，保留旧身份。
    pub(crate) fn apply_agent_identity_samples(
        &mut self,
        samples: Vec<(PaneId, Option<Option<String>>)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::AgentIdentityScan);
        let mut changed = false;
        for (pane, scan) in samples {
            let Some(found) = scan else {
                continue;
            };
            changed |= self.agents.observe_process_identity(pane, found.as_deref());
        }
        if changed {
            self.sync_nav_rows(cx);
            cx.notify();
        }
    }

    /// 测试接缝：直接注入一轮扫描结果，绕过后台进程快照。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn apply_agent_identity_samples_for_test(
        &mut self,
        samples: Vec<(PaneId, Option<Option<String>>)>,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_agent_identity_samples(samples, cx);
    }
}
