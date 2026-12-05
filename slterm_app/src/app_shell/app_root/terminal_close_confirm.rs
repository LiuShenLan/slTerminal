//! 运行中终端关闭确认：进程与 Agent 运行态聚合一次确认，再回原关闭链。

use std::collections::BTreeMap;

use gpui::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_document::DocumentId;
use slterm_workspace::{CloseDecision, PanelGroupId, ProjectId, RunIntent, TerminalId, ViewKey};

use super::AppRoot;
use super::batch_close::GroupCloseMode;
use super::commands::AppRootError;
use crate::ai_agents::AgentStatus;
use crate::app_shell::ui_scale as ui;
use crate::i18n::Message;

/// 关闭确认展示的运行态；Agent 状态优先于裸子进程信号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalBusyState {
    AgentWorking,
    AgentBlocked,
    ChildProcesses,
}

impl TerminalBusyState {
    fn message(self) -> Message {
        match self {
            Self::AgentWorking => Message::TerminalCloseBusyAgentWorking,
            Self::AgentBlocked => Message::TerminalCloseBusyAgentBlocked,
            Self::ChildProcesses => Message::TerminalCloseBusyChildProcesses,
        }
    }
}

/// 打开确认时冻结的一行事实：标题只用于展示，终端身份仍由关闭链重新校验。
#[derive(Clone, Debug)]
pub(super) struct BusyTerminal {
    pub(super) title: String,
    pub(super) state: TerminalBusyState,
}

/// 确认后继续的原始请求；Document 与 Hooks 决定随请求原样带回。
pub(super) enum TerminalCloseResume {
    View {
        view: ViewKey,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
    },
    Group {
        group_id: PanelGroupId,
        mode: GroupCloseMode,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        hooks_decided: bool,
    },
    Focused {
        terminal_id: TerminalId,
    },
    Project {
        project_id: ProjectId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
        allow_hooks_discard: bool,
    },
}

impl AppRoot {
    /// 测试注入子进程探针；只替换判断，不改变聚合与关闭链。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn set_terminal_busy_probe_for_test(
        &mut self,
        probe: std::rc::Rc<dyn Fn(u32) -> bool>,
    ) {
        self.terminal_busy_probe_for_test = Some(probe);
    }

    /// 终端当前是否处于运行中：已退出记录不再确认。
    fn terminal_busy_state(&self, terminal_id: TerminalId, cx: &App) -> Option<TerminalBusyState> {
        let record = self.snapshot.terminal(terminal_id)?;
        if record.run_intent() != RunIntent::Launch {
            return None;
        }
        match self.terminal_agent_status(terminal_id, cx) {
            AgentStatus::Working => return Some(TerminalBusyState::AgentWorking),
            AgentStatus::Blocked => return Some(TerminalBusyState::AgentBlocked),
            _ => {}
        }
        let process = {
            let registry = self.terminals.borrow();
            let target = registry.target(terminal_id)?;
            registry.process_identity(target).ok()?
        };
        self.live_descendant_probe(process.pid().get())
            .then_some(TerminalBusyState::ChildProcesses)
    }

    fn live_descendant_probe(&self, pid: u32) -> bool {
        #[cfg(all(test, feature = "gpui-test-support"))]
        if let Some(probe) = &self.terminal_busy_probe_for_test {
            return probe(pid);
        }
        slterm_terminal::tty::has_live_descendant_processes(pid)
    }

    /// 按视图集合聚合运行中终端；顺序与页签顺序一致。
    pub(super) fn busy_terminals_for_views(
        &self,
        views: &[ViewKey],
        cx: &App,
    ) -> Vec<BusyTerminal> {
        views
            .iter()
            .filter_map(|view| {
                let ViewKey::Terminal { terminal_id, .. } = view else {
                    return None;
                };
                let state = self.terminal_busy_state(*terminal_id, cx)?;
                Some(BusyTerminal {
                    title: self.tab_title(view, cx),
                    state,
                })
            })
            .collect()
    }

    pub(super) fn busy_terminals_in_project(
        &self,
        project_id: ProjectId,
        cx: &App,
    ) -> Vec<BusyTerminal> {
        self.snapshot
            .terminals()
            .filter(|record| record.project_id() == project_id)
            .filter_map(|record| {
                let state = self.terminal_busy_state(record.id(), cx)?;
                let view = ViewKey::Terminal {
                    project_id,
                    terminal_id: record.id(),
                };
                Some(BusyTerminal {
                    title: self.tab_title(&view, cx),
                    state,
                })
            })
            .collect()
    }

    pub(super) fn open_terminal_close_confirm(
        &mut self,
        targets: Vec<BusyTerminal>,
        resume: TerminalCloseResume,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.terminal_close_confirm.is_some() {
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
        self.terminal_close_confirm = Some(super::TerminalCloseConfirm {
            targets,
            resume,
            focus_handle,
            registration,
            action_focus: super::modal_actions::ActionFocus::new(2, 0),
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn cancel_terminal_close_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(confirm) = self.terminal_close_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn accept_terminal_close_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(confirm) = self.terminal_close_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        match confirm.resume {
            TerminalCloseResume::View {
                view,
                document_decisions,
                hooks_decided,
            } => self.close_view_after_running_confirm(
                view,
                document_decisions,
                hooks_decided,
                window,
                cx,
            ),
            TerminalCloseResume::Group {
                group_id,
                mode,
                document_decisions,
                hooks_decided,
            } => self.close_group_after_running_confirm(
                super::batch_close::GroupCloseTarget { group_id, mode },
                document_decisions,
                hooks_decided,
                window,
                cx,
            ),
            TerminalCloseResume::Focused { terminal_id } => {
                self.close_terminal(terminal_id, window, cx).map(|_| ())
            }
            TerminalCloseResume::Project {
                project_id,
                document_decisions,
                allow_hooks_discard,
            } => self.remove_project_after_running_confirm(
                project_id,
                document_decisions,
                allow_hooks_discard,
                window,
                cx,
            ),
        }
    }

    /// 关闭确认面：逐项列出终端标题与运行态，成员来自打开时聚合。
    pub(super) fn render_terminal_close_confirm(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let confirm = self.terminal_close_confirm.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let detail = if confirm.targets.len() > 1 {
            Message::TerminalCloseBusyDetailMany
        } else {
            Message::TerminalCloseBusyDetail
        };
        let mut rows = div().flex().flex_col().gap_1();
        for (index, target) in confirm.targets.iter().enumerate() {
            let selector = format!("terminal-close-confirm-target-{index}");
            rows = rows.child(
                div()
                    .debug_selector(move || selector.clone())
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .text_color(cx.theme().foreground)
                            .child(target.title.clone()),
                    )
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(target.state.message())),
                    ),
            );
        }
        let dialog = div()
            .debug_selector(|| "terminal-close-confirm".to_owned())
            .track_focus(&confirm.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if let Err(error) = root.cancel_terminal_close_confirm(window, cx) {
                        log::warn!("终端关闭确认取消失败: {error:?}");
                    }
                    return;
                }
                let key = root
                    .terminal_close_confirm
                    .as_mut()
                    .map(|confirm| confirm.action_focus.handle_key(event));
                match key {
                    Some(super::modal_actions::ActionKey::Moved) => cx.notify(),
                    Some(super::modal_actions::ActionKey::Activate(0)) => {
                        if let Err(error) = root.cancel_terminal_close_confirm(window, cx) {
                            log::warn!("终端关闭确认取消失败: {error:?}");
                        }
                    }
                    Some(super::modal_actions::ActionKey::Activate(1)) => {
                        if let Err(error) = root.accept_terminal_close_confirm(window, cx) {
                            log::warn!("终端关闭确认失败: {error:?}");
                        }
                    }
                    _ => {}
                }
            }))
            .w(ui::px(420.0))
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
                    .child(language.text(Message::TerminalCloseBusyTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(detail)),
            )
            .child(rows)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("terminal-close-confirm-cancel")
                            .debug_selector(|| "terminal-close-confirm-cancel".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_color(if confirm.action_focus.index() == 0 {
                                cx.theme().accent
                            } else {
                                cx.theme().foreground
                            })
                            .child(language.text(Message::EditorCancel))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) =
                                        root.cancel_terminal_close_confirm(window, cx)
                                    {
                                        log::warn!("终端关闭确认取消失败: {error:?}");
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-close-confirm-accept")
                            .debug_selector(|| "terminal-close-confirm-accept".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_color(if confirm.action_focus.index() == 1 {
                                cx.theme().accent
                            } else {
                                cx.theme().foreground
                            })
                            .child(language.text(Message::TerminalCloseBusyConfirm))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) =
                                        root.accept_terminal_close_confirm(window, cx)
                                    {
                                        log::warn!("终端关闭确认失败: {error:?}");
                                    }
                                }),
                            ),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(120.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dialog),
                )
                .into_any_element(),
        )
    }
}
