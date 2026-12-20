//! 设置页 Agent 基础配置：展示过滤/名单/别名/运行时清单与 Hooks 授权开关。
//!
//! 配置读取、命名空间校验与设置写盘都在后台；Hooks 探测与安装/卸载同为
//! 阻塞 I/O，前台只读取快照、提交显式设置值并展示脱敏状态。

use crate::app_shell::ui_scale as ui;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_settings::json::Value;
use slterm_settings::{AgentFilesConfig, AgentHook, AgentRootId};

use crate::ai_agents::AgentKind;

use super::AppRoot;
use super::settings_overlay::SettingsView;
use super::task_service::{CancellationToken, TaskId};
use crate::ai_hook::integrations::{AgentIntegration, ApplyOutcome, HookInspection, agents};
use crate::ai_hook::{HOOK_JOURNAL_DIR, HookCommitState, HookJournalPort};
use crate::i18n::Message;

/// 安装审查门命中后的待确认原文；命令只进入 UI，不进入日志或通知。
#[derive(Clone)]
pub(super) struct AgentHookConfirmation {
    pub(super) hook: AgentHook,
    pub(super) commands: Vec<String>,
    /// 命中审查门前的设置值；取消时回退到此值。
    pub(super) restore_enabled: bool,
    /// 确认后重试仍需的 Journal 端口；无 writer 的测试根为 None。
    pub(super) journal: Option<HookJournalPort>,
}

/// 每行开关按同一 catalog 派生顺序读取对应设置键。
fn agent_row_states(values: &slterm_settings::RawSettings) -> Vec<bool> {
    agents()
        .into_iter()
        .map(|agent| agent.enabled(values))
        .collect()
}

fn agent_state_message(integration: Option<&AgentIntegration>) -> Message {
    let Some(integration) = integration else {
        return Message::SettingsAgentsChecking;
    };
    let inspection: &HookInspection = &integration.inspection;
    if inspection.error.is_some() {
        return Message::SettingsAgentsNeedsAttention;
    }
    if integration.executable.is_none() {
        return Message::SettingsAgentsNotDetected;
    }
    if !inspection.available {
        return Message::SettingsAgentsInitialize;
    }
    if inspection.helper_missing {
        return Message::SettingsAgentsHelperMissing;
    }
    if inspection.needs_repair {
        return Message::SettingsAgentsNeedsRepair;
    }
    if inspection.installed {
        return Message::SettingsAgentsInstalled;
    }
    Message::SettingsAgentsNotInstalled
}

/// AgentHooks 状态区：每 agent 一行状态与授权开关，另加刷新入口。
fn render_agent_hook_controls(
    view: &SettingsView,
    cx: &mut Context<'_, SettingsView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let root_entity = view.root.upgrade();
    let mut integrations: Option<Vec<AgentIntegration>> = None;
    let mut inspecting = false;
    let mut failed = false;
    let mut enabled = Vec::new();
    let mut confirmations = Vec::new();
    let mut cleanup_failures = Vec::new();
    let mut applying = Vec::new();
    let mut apply_failures = Vec::new();
    let mut usage = None;
    if let Some(root) = root_entity.as_ref() {
        let root = root.read(cx);
        integrations = root.agent_integrations.clone();
        inspecting = root.agent_hooks_inspecting;
        failed = root.agent_hooks_error;
        enabled = agent_row_states(root.settings.values());
        confirmations = root.agent_hook_confirmations.clone();
        cleanup_failures = root.agent_hook_cleanup_failures.iter().copied().collect();
        applying = root.agent_hook_applying.iter().copied().collect();
        apply_failures = root
            .agent_hook_apply_failures
            .iter()
            .map(|(hook, failure)| (*hook, *failure))
            .collect();
        usage = root.agent_hook_usage.clone();
    }
    let usage_block = usage.map(|usage| {
        let percent = usage
            .used_percentage
            .unwrap_or_else(|| 100.0 * usage.used_tokens as f64 / usage.total_tokens as f64);
        let percent = format!("{percent:.0}");
        let used = usage.used_tokens.to_string();
        let total = usage.total_tokens.to_string();
        div()
            .pb_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .debug_selector(|| "settings-agent-usage".to_owned())
            .child(language.format(
                Message::SettingsAgentsContextUsage,
                &[("percent", &percent), ("used", &used), ("total", &total)],
            ))
            .into_any_element()
    });
    let confirmation_blocks = confirmations
        .into_iter()
        .map(|confirmation| {
            let slug = confirmation.hook.slug();
            let retry_root = view.root.clone();
            let cancel_root = view.root.clone();
            let commands = confirmation
                .commands
                .iter()
                .enumerate()
                .map(|(index, command)| {
                    div()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .debug_selector(move || {
                            format!("settings-agent-hook-confirm-command-{slug}-{index}")
                        })
                        .child(SharedString::from(command.clone()))
                })
                .collect::<Vec<_>>();
            let hook = confirmation.hook;
            div()
                .flex()
                .flex_col()
                .gap_1()
                .mb_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().danger)
                .debug_selector(move || format!("settings-agent-hook-confirmation-{slug}"))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(language.text(Message::SettingsAgentsHookConfirmTitle)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.text(Message::SettingsAgentsHookConfirmHint)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(hook.label()),
                )
                .children(commands)
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "settings-agent-hook-confirm-retry-{slug}"
                                )))
                                .debug_selector(move || {
                                    format!("settings-agent-hook-confirm-retry-{slug}")
                                })
                                .text_xs()
                                .cursor_pointer()
                                .text_color(cx.theme().accent)
                                .child(language.text(Message::SettingsAgentsConfirmStatusline))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_view, _, _, cx| {
                                        let Some(root_handle) = retry_root.upgrade() else {
                                            return;
                                        };
                                        root_handle.update(cx, |root, cx| {
                                            root.confirm_agent_hook_apply(hook, cx);
                                        });
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "settings-agent-hook-confirm-cancel-{slug}"
                                )))
                                .debug_selector(move || {
                                    format!("settings-agent-hook-confirm-cancel-{slug}")
                                })
                                .text_xs()
                                .cursor_pointer()
                                .text_color(cx.theme().foreground)
                                .child(language.text(Message::SettingsAgentsHookConfirmCancel))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |_view, _, _, cx| {
                                        let Some(root_handle) = cancel_root.upgrade() else {
                                            return;
                                        };
                                        root_handle.update(cx, |root, cx| {
                                            root.cancel_agent_hook_confirmation(hook, cx);
                                        });
                                    }),
                                ),
                        ),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();
    let cleanup_blocks = cleanup_failures
        .into_iter()
        .map(|hook| {
            let slug = hook.slug();
            let retry_root = view.root.clone();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .mb_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().warning)
                .debug_selector(move || format!("settings-agent-hook-cleanup-{slug}"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().warning)
                                .child(language.text(Message::SettingsAgentsCleanupPending)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(hook.label()),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-agent-hook-cleanup-retry-{slug}"
                        )))
                        .debug_selector(move || format!("settings-agent-hook-cleanup-retry-{slug}"))
                        .text_xs()
                        .cursor_pointer()
                        .text_color(cx.theme().accent)
                        .child(language.text(Message::SettingsAgentsCleanupRetry))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_view, _, _, cx| {
                                let Some(root_handle) = retry_root.upgrade() else {
                                    return;
                                };
                                root_handle.update(cx, |root, cx| {
                                    root.retry_agent_hook_cleanup(hook, cx);
                                });
                            }),
                        ),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    let rows = agents()
        .into_iter()
        .enumerate()
        .map(|(index, agent)| {
            let slug = agent.slug();
            let name = agent.label();
            let integration = integrations
                .as_ref()
                .and_then(|list| list.iter().find(|entry| entry.agent == agent));
            let state = language.text(agent_state_message(integration));
            let is_enabled = enabled[index];
            let is_applying = applying.contains(&agent);
            let failure = apply_failures
                .iter()
                .find_map(|(hook, failure)| (*hook == agent).then_some(*failure));
            let root_handle = view.root.clone();
            let retry_root = view.root.clone();
            div()
                .py_1()
                .flex()
                .justify_between()
                .items_center()
                .gap_4()
                .debug_selector(move || format!("settings-agent-{slug}"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().foreground)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .debug_selector(move || format!("settings-agent-{slug}-state"))
                                .child(state),
                        )
                        .when(is_applying, |element| {
                            element.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .debug_selector(move || {
                                        format!("settings-agent-hook-applying-{slug}")
                                    })
                                    .child(language.text(Message::SettingsAgentsHookApplying)),
                            )
                        })
                        .when_some(failure, |element, failure| {
                            element.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .debug_selector(move || {
                                        format!("settings-agent-hook-failure-{slug}")
                                    })
                                    .child(div().text_xs().text_color(cx.theme().danger).child(
                                        language.format(
                                            Message::SettingsAgentsHookFailureLine,
                                            &[
                                                ("agent", agent.label()),
                                                (
                                                    "reason",
                                                    language.text(super::settings_agents_hook_status::hook_failure_message(failure)),
                                                ),
                                            ],
                                        ),
                                    ))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "settings-agent-hook-retry-{slug}"
                                            )))
                                            .debug_selector(move || {
                                                format!("settings-agent-hook-retry-{slug}")
                                            })
                                            .text_xs()
                                            .cursor_pointer()
                                            .text_color(cx.theme().accent)
                                            .child(language.text(Message::SettingsAgentsHookRetry))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |_view, _, _, cx| {
                                                    let Some(root_handle) = retry_root.upgrade()
                                                    else {
                                                        return;
                                                    };
                                                    root_handle.update(cx, |root, cx| {
                                                        root.retry_agent_hook_apply(agent, cx);
                                                    });
                                                }),
                                            ),
                                    ),
                            )
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("settings-agent-{slug}-toggle")))
                        .w(ui::px(36.0))
                        .h(ui::px(20.0))
                        .rounded_full()
                        .border_1()
                        .border_color(if is_enabled {
                            cx.theme().accent
                        } else {
                            cx.theme().border
                        })
                        .bg(if is_enabled {
                            cx.theme().accent.opacity(0.35)
                        } else {
                            cx.theme().transparent
                        })
                        .when(is_applying, |element| element.opacity(0.4))
                        .when(!is_applying, |element| element.cursor_pointer())
                        .debug_selector(move || format!("settings-agent-{slug}-toggle"))
                        .when(!is_applying, |element| {
                            element.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_view, _, _, cx| {
                                    let Some(root_handle) = root_handle.upgrade() else {
                                        return;
                                    };
                                    root_handle.update(cx, |root, cx| {
                                        root.set_agent_hook_enabled(agent, !is_enabled, cx);
                                    });
                                }),
                            )
                        })
                        .child(
                            div()
                                .size(ui::px(14.0))
                                .m(ui::px(3.0))
                                .rounded_full()
                                .when(is_enabled, |dot| dot.ml(ui::px(19.0)))
                                .bg(if is_enabled {
                                    cx.theme().accent
                                } else {
                                    cx.theme().muted_foreground
                                }),
                        ),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    let refresh_root = view.root.clone();
    let roots_root = view.root.clone();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .id("settings-open-agent-roots")
                .mb_2()
                .px_2()
                .h(ui::px(22.0))
                .flex()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .text_xs()
                .cursor_pointer()
                .debug_selector(|| "settings-open-agent-roots".to_owned())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_view, _, window, cx| {
                        let Some(root_handle) = roots_root.upgrade() else {
                            return;
                        };
                        root_handle.update(cx, |root, cx| {
                            if let Err(error) = root.open_agent_roots_dialog(window, cx) {
                                log::warn!("Agent 根对话框打开失败: {error:?}");
                            }
                        });
                    }),
                )
                .child(language.text(Message::SettingsAgentRootsOpen)),
        )
        .child(
            div()
                .pb_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsAgentsDescription)),
        )
        .children(usage_block)
        .when(failed, |element| {
            element.child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .debug_selector(|| "settings-agents-error".to_owned())
                    .child(language.text(Message::SettingsAgentsApplyFailed)),
            )
        })
        .children(confirmation_blocks)
        .children(cleanup_blocks)
        .child(
            div()
                .id("settings-agents-refresh")
                .mb_2()
                .px_2()
                .h(ui::px(22.0))
                .flex()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .text_xs()
                .cursor_pointer()
                .debug_selector(|| "settings-agents-refresh".to_owned())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_view, _, _, cx| {
                        let Some(root_handle) = refresh_root.upgrade() else {
                            return;
                        };
                        root_handle.update(cx, |root, cx| {
                            root.request_agent_hooks_inspect(cx);
                        });
                    }),
                )
                .child(if inspecting {
                    language.text(Message::SettingsAgentsChecking)
                } else {
                    language.text(Message::SettingsAgentsRefreshState)
                }),
        )
        .children(rows)
        .into_any_element()
}

impl AppRoot {
    /// 启动期在后台缓存受保护 CLI 配置的规范父目录别名；完成后按当前设置
    /// 重建保护集。前台构造链不执行任何规范化 I/O。
    pub(super) fn start_agent_hook_alias_cache(&mut self, cx: &mut Context<'_, Self>) {
        if cfg!(test) {
            // 单元测试根不读取真实 home 或环境目录。
            return;
        }
        let task = TaskId::AgentHookAliasCache;
        let cached = cx.background_executor().spawn(async {
            crate::ai_hook::cache_managed_cli_canonical_keys(
                &crate::ai_hook::all_cli_config_paths(),
            );
        });
        let spawned = cx.spawn(async move |this, cx| {
            cached.await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(task);
                root.refresh_hook_config_protection(cx);
                cx.notify();
            });
        });
        if let Err(error) = self.tasks.register(task, CancellationToken::new(), spawned) {
            log::debug!("Agent hook 别名缓存任务登记跳过: {error:?}");
        }
    }

    /// 后台探测各 CLI 的 hook 安装状态；重复请求复用同一任务。
    pub(super) fn request_agent_hooks_inspect(&mut self, cx: &mut Context<'_, Self>) {
        if self.agent_hooks_inspecting {
            return;
        }
        #[cfg(test)]
        if let Some(probe) = self.agent_hooks_inspect_for_test {
            self.agent_integrations = Some(probe());
            self.agent_hooks_inspecting = false;
            self.refresh_hook_config_protection(cx);
            cx.notify();
            return;
        }
        self.agent_hooks_inspecting = true;
        let cancellation = CancellationToken::new();
        let task = cx.spawn(async move |this, cx| {
            let signal = crate::ai_hook::statusline_signal_path();
            let (integrations, usage) = cx
                .background_executor()
                .spawn(async move {
                    let integrations = crate::ai_hook::integrations::inspect();
                    crate::ai_hook::cache_managed_cli_canonical_keys(
                        &crate::ai_hook::all_cli_config_paths(),
                    );
                    (integrations, crate::ai_hook::ContextUsage::read(&signal))
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.agent_integrations = Some(integrations);
                root.agent_hook_usage = usage;
                root.agent_hooks_inspecting = false;
                root.tasks.complete(TaskId::AgentHooksInspect);
                root.refresh_hook_config_protection(cx);
                cx.notify();
            });
        });
        if let Err(error) = self
            .tasks
            .register(TaskId::AgentHooksInspect, cancellation, task)
        {
            self.agent_hooks_inspecting = false;
            log::warn!("agent hooks 探测任务注册失败: {error:?}");
        }
    }

    /// 当前受保护（启用或磁盘仍安装/待清理）的 CLI 集成集合。
    pub(super) fn agent_hook_protected_agents(&self) -> std::collections::BTreeSet<AgentHook> {
        let mut agents = self.agent_hook_uninstall_pending.clone();
        agents.extend(self.agent_hook_cleanup_failures.iter().copied());
        if let Some(integrations) = &self.agent_integrations {
            agents.extend(
                integrations
                    .iter()
                    .filter(|integration| integration.inspection.installed)
                    .map(|integration| integration.agent),
            );
        }
        agents
    }

    /// 按当前设置与已安装事实刷新受保护 CLI 配置集合。
    pub(super) fn refresh_hook_config_protection(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let installed = self.agent_hook_protected_agents();
        let changed =
            crate::ai_hook::refresh_managed_cli_configs(self.settings.values(), &installed);
        if changed {
            self.refresh_document_capability_read_only(cx);
        }
        changed
    }

    /// 多文件 hook 注入的 Journal 端口；无 writer 的测试根直接写。
    fn hook_journal_port(&self) -> Option<HookJournalPort> {
        let writer = self.project_writer.clone()?;
        let store_epoch = self.store_epoch.clone()?;
        Some(HookJournalPort::new(
            writer,
            store_epoch,
            crate::platform::dirs::local_dir().join(HOOK_JOURNAL_DIR),
        ))
    }

    /// 授权开关：显式设置值立即入队，安装/卸载在后台执行并回投结果。
    pub(super) fn set_agent_hook_enabled(
        &mut self,
        hook: AgentHook,
        enabled: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.set_agent_hook_enabled_inner(hook, enabled, false, cx);
    }

    /// 未完成操作区的重试沿用同一意图值；已持久化的关值也必须重新执行卸载。
    fn set_agent_hook_enabled_inner(
        &mut self,
        hook: AgentHook,
        enabled: bool,
        force_apply: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent_hook_applying.contains(&hook) {
            return;
        }
        if self.tasks.is_registered(TaskId::AgentHookApply(hook)) {
            // 在册任务必须伴随 applying 态；冲突时保持忙碌可见，不重复登记。
            self.agent_hook_applying.insert(hook);
            cx.notify();
            return;
        }
        let restore_enabled = self
            .settings
            .values()
            .bool_on(hook.settings_key())
            .unwrap_or(false);
        if !force_apply
            && !self.settings.queue_explicit(
                &[(hook.settings_key(), Value::Bool(enabled))],
                Instant::now(),
            )
        {
            return;
        }
        // 重新启用意图立即收敛旧停用待完成事实；停用意图保留到真实回执。
        if enabled {
            self.resolve_hook_uninstall_pending(hook, cx);
        }
        // 同一 agent 的新开关意图取代其尚未确认的旧确认面。
        self.agent_hook_confirmations
            .retain(|confirmation| confirmation.hook != hook);
        self.agent_hook_apply_failures.remove(&hook);
        self.agent_hook_applying.insert(hook);
        cx.notify();
        let journal = self.hook_journal_port();
        #[cfg(test)]
        if let Some(outcome) = self.agent_hook_outcome_for_test {
            let result = outcome(hook, enabled);
            self.finish_agent_hook_apply(hook, restore_enabled, enabled, result, journal, cx);
            return;
        }
        #[cfg(test)]
        if let Some(apply) = self.agent_hook_apply_for_test {
            let result =
                apply(hook, enabled).map(|()| ApplyOutcome::Applied(HookCommitState::Committed));
            self.finish_agent_hook_apply(hook, restore_enabled, enabled, result, journal, cx);
            return;
        }
        let journal_for_finish = journal.clone();
        let cancellation = CancellationToken::new();
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                crate::ai_hook::integrations::apply_enabled_outcome(hook, enabled, journal)
            });
            let result = result.await;
            let _ = this.update(cx, |root, cx| {
                root.finish_agent_hook_apply(
                    hook,
                    restore_enabled,
                    enabled,
                    result,
                    journal_for_finish,
                    cx,
                );
            });
        });
        if let Err(error) = self
            .tasks
            .register(TaskId::AgentHookApply(hook), cancellation, task)
        {
            self.agent_hook_applying.remove(&hook);
            self.agent_hook_apply_failures
                .insert(hook, crate::ai_hook::integrations::HookApplyFailure::Other);
            if !enabled && self.agent_hook_uninstall_pending.insert(hook) {
                super::events::raise_hook_uninstall_taskbar();
            }
            self.request_agent_hooks_inspect(cx);
            self.reload_settings_snapshot(cx);
            log::warn!("agent hook 安装任务注册失败: {error:?}");
            cx.notify();
        }
    }

    /// 安装/卸载回执：已应用重新探测状态；命中审查门只保留待确认原文。
    fn finish_agent_hook_apply(
        &mut self,
        hook: AgentHook,
        restore_enabled: bool,
        enabled: bool,
        result: Result<ApplyOutcome, crate::ai_hook::integrations::HookApplyFailure>,
        journal: Option<HookJournalPort>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::AgentHookApply(hook));
        self.agent_hook_applying.remove(&hook);
        match result {
            Ok(ApplyOutcome::Applied(state)) => {
                self.agent_hooks_error = false;
                self.agent_hook_apply_failures.remove(&hook);
                self.agent_hook_confirmations
                    .retain(|confirmation| confirmation.hook != hook);
                self.resolve_hook_uninstall_pending(hook, cx);
                self.record_hook_commit_state(hook, state);
                self.request_agent_hooks_inspect(cx);
                self.refresh_user_hooks_after_install(cx);
            }
            Ok(ApplyOutcome::NeedsConfirmation(commands)) => {
                self.agent_hooks_error = false;
                if enabled {
                    self.resolve_hook_uninstall_pending(hook, cx);
                } else if self.agent_hook_uninstall_pending.insert(hook) {
                    super::events::raise_hook_uninstall_taskbar();
                }
                self.agent_hook_confirmations
                    .retain(|confirmation| confirmation.hook != hook);
                self.agent_hook_confirmations.push(AgentHookConfirmation {
                    hook,
                    commands,
                    restore_enabled,
                    journal,
                });
            }
            Err(failure) => {
                // 设置值保持用户意图；失败类别按 hook 保留并可重试。
                self.agent_hook_apply_failures.insert(hook, failure);
                self.agent_hook_confirmations
                    .retain(|confirmation| confirmation.hook != hook);
                // 停用失败：开关保持关（用户意图），磁盘仍安装，事实进入未完成操作。
                if enabled {
                    self.resolve_hook_uninstall_pending(hook, cx);
                } else if self.agent_hook_uninstall_pending.insert(hook) {
                    super::events::raise_hook_uninstall_taskbar();
                }
                // 失败后重新探测，状态行与磁盘事实保持一致。
                self.request_agent_hooks_inspect(cx);
            }
        }
        self.reload_settings_snapshot(cx);
        cx.notify();
    }

    /// 用户已确认原命令：经恒放行审查门的通道重试一次安装。
    pub(super) fn confirm_agent_hook_apply(&mut self, hook: AgentHook, cx: &mut Context<'_, Self>) {
        let Some(index) = self
            .agent_hook_confirmations
            .iter()
            .position(|confirmation| confirmation.hook == hook)
        else {
            return;
        };
        let confirmation = self.agent_hook_confirmations.remove(index);
        self.agent_hook_applying.insert(hook);
        self.agent_hook_apply_failures.remove(&hook);
        cx.notify();
        #[cfg(test)]
        if let Some(confirm) = self.agent_hook_confirm_for_test {
            let result = confirm(hook);
            self.finish_agent_hook_apply_confirmed(hook, result, cx);
            return;
        }
        let journal = confirmation.journal.clone();
        let cancellation = CancellationToken::new();
        let task = cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                crate::ai_hook::integrations::apply_enabled_confirmed(hook, true, journal.as_ref())
            });
            let result = result.await;
            let _ = this.update(cx, |root, cx| {
                root.finish_agent_hook_apply_confirmed(hook, result, cx);
            });
        });
        if let Err(error) = self
            .tasks
            .register(TaskId::AgentHookApply(hook), cancellation, task)
        {
            // 登记失败时恢复确认面，避免用户已确认的命令无入口可用。
            self.agent_hook_confirmations.push(confirmation);
            self.agent_hook_applying.remove(&hook);
            self.agent_hooks_error = true;
            log::warn!("agent hook 确认安装任务注册失败: {error:?}");
            cx.notify();
        }
    }

    /// 确认后重试回执：成功重新探测，失败只保留脱敏标记。
    fn finish_agent_hook_apply_confirmed(
        &mut self,
        hook: AgentHook,
        result: Result<HookCommitState, crate::ai_hook::integrations::HookApplyFailure>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::AgentHookApply(hook));
        self.agent_hook_applying.remove(&hook);
        match result {
            Ok(state) => {
                self.agent_hooks_error = false;
                self.agent_hook_apply_failures.remove(&hook);
                self.resolve_hook_uninstall_pending(hook, cx);
                self.record_hook_commit_state(hook, state);
                self.request_agent_hooks_inspect(cx);
                self.refresh_user_hooks_after_install(cx);
            }
            Err(failure) => {
                // 确认通道只用于重新启用：设置值为启用，不再保留停用待完成事实。
                self.resolve_hook_uninstall_pending(hook, cx);
                self.agent_hook_apply_failures.insert(hook, failure);
                self.request_agent_hooks_inspect(cx);
            }
        }
        self.reload_settings_snapshot(cx);
        cx.notify();
    }

    /// 行内重试：按当前设置意图强制重走同一安装/卸载链。
    pub(super) fn retry_agent_hook_apply(&mut self, hook: AgentHook, cx: &mut Context<'_, Self>) {
        let enabled = self
            .settings
            .values()
            .bool_on(hook.settings_key())
            .unwrap_or(false);
        self.set_agent_hook_enabled_inner(hook, enabled, true, cx);
    }

    /// 未完成操作区的显式重试：只重走同一停用命令，不改写其他设置。
    pub(super) fn retry_agent_hook_uninstall(
        &mut self,
        hook: AgentHook,
        cx: &mut Context<'_, Self>,
    ) {
        self.set_agent_hook_enabled_inner(hook, false, true, cx);
    }

    fn record_hook_commit_state(&mut self, hook: AgentHook, state: HookCommitState) {
        if state == HookCommitState::CommittedCleanupFailed {
            self.agent_hook_cleanup_failures.insert(hook);
        } else {
            self.agent_hook_cleanup_failures.remove(&hook);
        }
    }

    /// 已提交但材料清理失败：只重试清理，不重写配置。
    pub(super) fn retry_agent_hook_cleanup(&mut self, hook: AgentHook, cx: &mut Context<'_, Self>) {
        #[cfg(test)]
        if let Some(cleanup) = self.agent_hook_cleanup_for_test {
            if cleanup(hook) {
                self.agent_hook_cleanup_failures.remove(&hook);
            }
            self.reload_settings_snapshot(cx);
            cx.notify();
            return;
        }
        let cancellation = CancellationToken::new();
        let task = cx.spawn(async move |this, cx| {
            let clean = cx
                .background_executor()
                .spawn(async move { crate::ai_hook::integrations::retry_cleanup(hook) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(TaskId::AgentHookCleanup(hook));
                if clean {
                    root.agent_hook_cleanup_failures.remove(&hook);
                }
                root.reload_settings_snapshot(cx);
                cx.notify();
            });
        });
        if let Err(error) = self
            .tasks
            .register(TaskId::AgentHookCleanup(hook), cancellation, task)
        {
            log::warn!("agent hook 清理重试任务注册失败: {error:?}");
        }
    }

    /// 取消确认：零安装，设置值回退到命中审查门之前。
    pub(super) fn cancel_agent_hook_confirmation(
        &mut self,
        hook: AgentHook,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(index) = self
            .agent_hook_confirmations
            .iter()
            .position(|confirmation| confirmation.hook == hook)
        else {
            return;
        };
        let confirmation = self.agent_hook_confirmations.remove(index);
        self.settings.queue_explicit(
            &[(
                confirmation.hook.settings_key(),
                Value::Bool(confirmation.restore_enabled),
            )],
            Instant::now(),
        );
        self.agent_hooks_error = false;
        self.reload_settings_snapshot(cx);
        cx.notify();
    }

    #[cfg(test)]
    #[allow(dead_code)] // 消费点 = gpui 功能测试；非 UI 测试构建不引用注入端口。
    pub(crate) fn replace_agent_hooks_for_test(
        &mut self,
        inspect: fn() -> Vec<AgentIntegration>,
        apply: fn(AgentHook, bool) -> Result<(), crate::ai_hook::integrations::HookApplyFailure>,
    ) {
        self.agent_hooks_inspect_for_test = Some(inspect);
        self.agent_hook_apply_for_test = Some(apply);
    }

    #[cfg(test)]
    #[allow(dead_code)] // 消费点 = gpui 功能测试；非 UI 测试构建不引用注入端口。
    pub(crate) fn set_agent_hook_usage_for_test(
        &mut self,
        usage: Option<crate::ai_hook::ContextUsage>,
    ) {
        self.agent_hook_usage = usage;
    }

    #[cfg(test)]
    #[allow(dead_code)] // 消费点 = gpui 功能测试；非 UI 测试构建不引用注入端口。
    pub(crate) fn replace_agent_hook_confirmation_for_test(
        &mut self,
        outcome: fn(
            AgentHook,
            bool,
        )
            -> Result<ApplyOutcome, crate::ai_hook::integrations::HookApplyFailure>,
        confirm: fn(
            AgentHook,
        )
            -> Result<HookCommitState, crate::ai_hook::integrations::HookApplyFailure>,
    ) {
        self.agent_hook_outcome_for_test = Some(outcome);
        self.agent_hook_confirm_for_test = Some(confirm);
    }

    #[cfg(test)]
    #[allow(dead_code)] // 消费点 = gpui 功能测试；非 UI 测试构建不引用注入端口。
    pub(crate) fn set_agent_hook_cleanup_for_test(&mut self, cleanup: fn(AgentHook) -> bool) {
        self.agent_hook_cleanup_for_test = Some(cleanup);
    }
}

/// Agent 基础配置提交失败分类；前台只经封闭文案展示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentFilesConfigError {
    /// 设置段读取失败；保留原文件并展示默认值。
    Read,
    /// 名称／别名形状或段结构非法。
    Invalid,
    /// 自定义名单内重复。
    DuplicateName,
    /// 别名与内置命令或其他 CLI 冲突。
    DuplicateAlias,
    /// 统一设置写盘失败。
    Save,
}

/// 测试注入的 Agent 基础配置保存端口；生产走统一设置写通道。
#[cfg(all(test, feature = "gpui-test-support"))]
pub(crate) type AgentFilesConfigSaveHook =
    std::sync::Arc<dyn Fn(&AgentFilesConfig) -> std::io::Result<()> + Send + Sync>;

/// 测试注入的 Agent 基础配置读取端口；用于覆盖读取失败与重试。
#[cfg(all(test, feature = "gpui-test-support"))]
pub(crate) type AgentFilesConfigLoadHook =
    std::sync::Arc<dyn Fn() -> Result<AgentFilesConfig, AgentFilesConfigError> + Send + Sync>;

/// 生产读取 `agent_files` 段；IO 与解码失败都显式返回。
/// 把用户别名投影为进程级识别表；未知 slug 不进入。
pub(super) fn apply_agent_file_aliases(config: &AgentFilesConfig) {
    let mut aliases = Vec::new();
    for slug in config.cli_slugs() {
        let Some(kind) = crate::ai_agents::AgentKind::parse(slug) else {
            continue;
        };
        let Some(cli) = config.cli(slug) else {
            continue;
        };
        for alias in &cli.aliases {
            aliases.push((alias.clone(), kind));
        }
    }
    crate::ai_agents::set_agent_aliases(aliases);
}

pub(super) fn load_agent_files_config() -> Result<AgentFilesConfig, AgentFilesConfigError> {
    let loaded = crate::settings_store::load_settings().map_err(|_| AgentFilesConfigError::Read)?;
    AgentFilesConfig::from_segment(
        loaded
            .data
            .external_segment(slterm_settings::AGENT_FILES_SEGMENT),
    )
    .map_err(|_| AgentFilesConfigError::Read)
}

/// 生产保存：域外段整段替换，经统一设置写通道（白名单、锁、原子写、备份）。
fn save_agent_files_config(config: &AgentFilesConfig) -> std::io::Result<()> {
    crate::settings_store::save_settings_blocking(&[(
        slterm_settings::AGENT_FILES_SEGMENT,
        config.to_segment(),
    )])
}

/// 候选配置校验：名单/别名形状与唯一性，别名扣除全部内置命令命名空间。
fn validate_agent_files_candidate(config: &AgentFilesConfig) -> Result<(), AgentFilesConfigError> {
    let mut namespace = std::collections::BTreeMap::new();
    for kind in AgentKind::ALL {
        for name in std::iter::once(kind.slug())
            .chain(kind.aliases().iter().copied())
            .chain(std::iter::once(kind.catalog().builtin_command))
        {
            namespace.insert(name.trim().to_lowercase(), ());
        }
    }
    for kind in AgentKind::ALL {
        let Some(cli) = config.cli(kind.slug()) else {
            continue;
        };
        match slterm_settings::validate_agent_name_list(&cli.custom_names) {
            Ok(()) => {}
            Err(slterm_settings::AgentNameError::Duplicate) => {
                return Err(AgentFilesConfigError::DuplicateName);
            }
            Err(_) => return Err(AgentFilesConfigError::Invalid),
        }
        match slterm_settings::validate_agent_alias_list(&cli.aliases) {
            Ok(()) => {}
            Err(slterm_settings::AgentAliasError::Duplicate) => {
                return Err(AgentFilesConfigError::DuplicateAlias);
            }
            Err(_) => return Err(AgentFilesConfigError::Invalid),
        }
        for alias in &cli.aliases {
            if namespace.insert(alias.trim().to_lowercase(), ()).is_some() {
                return Err(AgentFilesConfigError::DuplicateAlias);
            }
        }
    }
    for (_, names) in config.runtime_entries() {
        match slterm_settings::validate_agent_name_list(names) {
            Ok(()) => {}
            Err(slterm_settings::AgentNameError::Duplicate) => {
                return Err(AgentFilesConfigError::DuplicateName);
            }
            Err(_) => return Err(AgentFilesConfigError::Invalid),
        }
    }
    Ok(())
}

pub(super) fn agent_files_error_message(error: AgentFilesConfigError) -> Message {
    match error {
        AgentFilesConfigError::Read => Message::SettingsAgentFilesLoadFailed,
        AgentFilesConfigError::DuplicateName => Message::SettingsAgentFilesDuplicateName,
        AgentFilesConfigError::DuplicateAlias => Message::SettingsAgentFilesDuplicateAlias,
        AgentFilesConfigError::Invalid | AgentFilesConfigError::Save => {
            Message::SettingsAgentFilesSaveFailed
        }
    }
}

impl AppRoot {
    /// 首帧后加载 `agent_files` 段；测试根已标记加载时不触碰真实设置文件。
    pub(super) fn ensure_agent_files_config_loading(&mut self, cx: &mut Context<'_, Self>) {
        if self.agent_files_config_loaded || self.tasks.is_registered(TaskId::AgentFilesConfigLoad)
        {
            return;
        }
        #[cfg(all(test, feature = "gpui-test-support"))]
        if self.agent_files_load_blocked_for_test {
            return;
        }
        self.agent_files_config_error = None;
        let executor = cx.background_executor().clone();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let load_override = self.agent_files_load_for_test.clone();
        self.tasks
            .register_with(
                TaskId::AgentFilesConfigLoad,
                CancellationToken::new(),
                move || {
                    let loading = executor.spawn(async move {
                        #[cfg(all(test, feature = "gpui-test-support"))]
                        if let Some(load) = load_override {
                            return load();
                        }
                        load_agent_files_config()
                    });
                    cx.spawn(async move |this, cx| {
                        let result = loading.await;
                        let _ = this.update(cx, |root, cx| {
                            root.tasks.complete(TaskId::AgentFilesConfigLoad);
                            // 注入或更早完成的配置优先，迟到回投不得覆盖。
                            if root.agent_files_config_loaded {
                                return;
                            }
                            match result {
                                Ok(config) => {
                                    apply_agent_file_aliases(&config);
                                    root.agent_files_config = config;
                                    root.agent_files_config_error = None;
                                    root.agent_files_config_loaded = true;
                                    root.sync_agent_files_roots_after_load(cx);
                                    root.flush_pending_agent_root_runtime_cleanup(cx);
                                }
                                Err(error) => {
                                    // 读取失败不得把默认快照标记为已加载，避免写回覆盖原段。
                                    root.agent_files_config_loaded = false;
                                    root.agent_files_config_error = Some(error);
                                }
                            }
                            cx.notify();
                        });
                    })
                },
            )
            .expect("AgentFilesConfigLoad 单任务登记必须唯一");
    }

    pub(super) fn agent_files_config_error(&self) -> Option<AgentFilesConfigError> {
        self.agent_files_config_error
    }

    /// 配置可编辑门槛：读取成功且无在途写盘。
    pub(super) fn agent_files_config_ready(&self) -> bool {
        self.agent_files_config_loaded && !self.agent_files_config_saving
    }

    /// 未就绪时的封闭原因，供全部编辑入口统一展示。
    pub(super) fn agent_files_config_block_reason(&self) -> Option<Message> {
        if self.agent_files_config_ready() {
            return None;
        }
        if self.agent_files_config_saving {
            return Some(Message::SettingsAgentFilesSaving);
        }
        Some(match self.agent_files_config_error {
            Some(AgentFilesConfigError::Read) => Message::SettingsAgentFilesLoadFailed,
            _ => Message::SettingsAgentFilesLoading,
        })
    }

    /// 删除自定义根后的运行时清单清理：写盘成功才从待清理集合移除。
    pub(super) fn flush_pending_agent_root_runtime_cleanup(&mut self, cx: &mut Context<'_, Self>) {
        if self.pending_runtime_cleanup.is_empty()
            || !self.agent_files_config_loaded
            || self.agent_files_config_saving
        {
            return;
        }
        let cleanup = std::mem::take(&mut self.pending_runtime_cleanup);
        let mut candidate = self.agent_files_config.clone();
        for root_id in &cleanup {
            candidate.reset_runtime_names(*root_id);
        }
        if candidate == self.agent_files_config {
            return;
        }
        if self.commit_agent_files_config(candidate, cx) {
            self.runtime_cleanup_in_flight.extend(cleanup);
        } else {
            self.pending_runtime_cleanup.extend(cleanup);
        }
    }

    /// 基础配置候选提交：后台命名空间校验 + 统一设置写盘，成功才采纳运行值。
    pub(super) fn commit_agent_files_config(
        &mut self,
        candidate: AgentFilesConfig,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        // 未加载的配置快照是默认值：先完成读取，避免用默认值覆盖既有条目。
        if !self.agent_files_config_loaded {
            self.ensure_agent_files_config_loading(cx);
            return false;
        }
        if self.agent_files_config_saving {
            return false;
        }
        self.agent_files_config_saving = true;
        self.agent_files_config_error = None;
        cx.notify();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let save_override = self.agent_files_save_for_test.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    validate_agent_files_candidate(&candidate)?;
                    let saved = {
                        #[cfg(all(test, feature = "gpui-test-support"))]
                        {
                            if let Some(save) = save_override {
                                save(&candidate)
                            } else {
                                save_agent_files_config(&candidate)
                            }
                        }
                        #[cfg(not(all(test, feature = "gpui-test-support")))]
                        {
                            save_agent_files_config(&candidate)
                        }
                    };
                    saved.map_err(|error| {
                        log::warn!("Agent 配置保存失败: {error}");
                        AgentFilesConfigError::Save
                    })?;
                    Ok::<AgentFilesConfig, AgentFilesConfigError>(candidate)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.finish_agent_files_config_commit(result, cx);
            });
        });
        if let Err(error) =
            self.tasks
                .register(TaskId::AgentFilesConfigSave, CancellationToken::new(), task)
        {
            self.agent_files_config_saving = false;
            log::warn!("Agent 配置保存任务注册失败: {error:?}");
            return false;
        }
        true
    }

    fn finish_agent_files_config_commit(
        &mut self,
        result: Result<AgentFilesConfig, AgentFilesConfigError>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::AgentFilesConfigSave);
        self.agent_files_config_saving = false;
        match result {
            Ok(config) => {
                apply_agent_file_aliases(&config);
                self.agent_files_config = config;
                self.agent_files_config_error = None;
                self.agent_files_config_loaded = true;
                self.runtime_cleanup_in_flight.clear();
                self.sync_agent_files_roots_after_load(cx);
                self.flush_pending_agent_root_runtime_cleanup(cx);
            }
            Err(error) => {
                self.pending_runtime_cleanup
                    .extend(std::mem::take(&mut self.runtime_cleanup_in_flight));
                self.agent_files_config_error = Some(error);
            }
        }
        cx.notify();
    }

    /// 测试重置为待加载态：模拟首次加载失败前的状态。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn reset_agent_files_config_loading_for_test(&mut self) {
        self.agent_files_config = AgentFilesConfig::default();
        self.agent_files_config_loaded = false;
        self.agent_files_config_saving = false;
        self.agent_files_config_error = None;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn block_agent_files_load_for_test(&mut self) {
        self.agent_files_load_blocked_for_test = true;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_files_loading_hook_for_test(&mut self, load: AgentFilesConfigLoadHook) {
        self.agent_files_load_for_test = Some(load);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_files_saving_for_test(&mut self, saving: bool) {
        self.agent_files_config_saving = saving;
    }

    /// 页级恢复默认：只复位当前 CLI 展示配置与它自己的内置根清单。
    pub(super) fn reset_agent_basic_page(
        &mut self,
        slug: &str,
        builtin_root: AgentRootId,
        cx: &mut Context<'_, Self>,
    ) {
        let mut candidate = self.agent_files_config.clone();
        candidate.reset_cli(slug);
        candidate.reset_runtime_names(builtin_root);
        self.commit_agent_files_config(candidate, cx);
    }
}

/// Agent 基础配置页：AgentHooks 状态区 + 按 CLI 的展示、名单、别名与运行时清单。
pub(super) fn render_agent_basic_page(
    view: &mut SettingsView,
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
) -> AnyElement {
    let basic = super::settings_agent_basic::render_agent_basic_config(view, window, cx);
    let hooks = render_agent_hook_controls(view, cx);
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(basic)
        .child(hooks)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 行开关按 catalog 派生顺序读取各自设置键，不依赖 AgentHook::ALL 下标。
    #[test]
    fn agent_row_states_follow_catalog_order_not_all_order() {
        let raw = slterm_settings::RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks_cursor":true}}"#,
        );
        let states = agent_row_states(&raw);
        let cursor = agents()
            .into_iter()
            .position(|agent| agent == AgentHook::Cursor)
            .expect("Cursor 必须有 hooks 适配器");
        assert!(states[cursor], "Cursor 行必须读取自己的设置键");
        // Claude/Codex 走全局兜底默认开启，Cursor 显式开启。
        assert_eq!(
            states.iter().filter(|enabled| **enabled).count(),
            3,
            "默认两行加显式开启一行"
        );
    }

    /// 用户别名经配置投影后参与与内置程序名同规则的进程识别。
    #[test]
    fn agent_file_aliases_project_to_process_resolution() {
        let mut config = AgentFilesConfig::default();
        let cli = slterm_settings::AgentCliConfig {
            aliases: vec!["my-claude".to_owned()],
            ..Default::default()
        };
        config.set_cli("claude", cli);
        apply_agent_file_aliases(&config);
        assert_eq!(
            crate::ai_agents::resolve_agent_kind(r"C:in\MY-CLAUDE.exe"),
            Some(crate::ai_agents::AgentKind::Claude)
        );
        assert_eq!(crate::ai_agents::resolve_agent_kind("unknown-agent"), None);
        crate::ai_agents::set_agent_aliases(Vec::new());
    }

    /// 设置域 Hooks 名单与 AgentCatalog 的适配器声明集合完全一致。
    #[test]
    fn catalog_hooks_match_the_settings_hook_enum() {
        let catalog = agents();
        let expected = crate::ai_agents::AgentKind::ALL
            .into_iter()
            .filter(|kind| kind.catalog().hooks_adapter.is_some())
            .count();
        assert_eq!(catalog.len(), expected);
        let mut catalog_slugs: Vec<_> = catalog.iter().map(|agent| agent.slug()).collect();
        let mut settings_slugs: Vec<_> = AgentHook::ALL.iter().map(|agent| agent.slug()).collect();
        catalog_slugs.sort_unstable();
        settings_slugs.sort_unstable();
        assert_eq!(catalog_slugs, settings_slugs);
    }
}
