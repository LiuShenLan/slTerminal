//! 默认 Shell 设置热应用：变更时后台解析真实探测链，成功才替换。
//!
//! 解析涉及进程创建，只在后台执行；新设置无效时保持当前 Shell。
//! 连续变更按目标代次合并，旧回执不得覆盖最新设置意图。

use gpui::Context;

use super::AppRoot;
use super::task_service::{CancellationToken, TaskId};

impl AppRoot {
    /// 默认 Shell 设置热应用：最新值驱动解析；在途期间只更新目标，完成后补投。
    pub(super) fn refresh_shell_from_settings(
        &mut self,
        settings: &crate::app_shell::config::Settings,
        cx: &mut Context<'_, Self>,
    ) {
        let desired = settings.shell.clone();
        if self.shell_resolve_desired.as_ref() != Some(&desired) {
            self.shell_resolve_desired = Some(desired);
            self.shell_resolve_generation = self.shell_resolve_generation.wrapping_add(1);
            self.shell_resolve_failed_generation = None;
        }
        self.resume_shell_resolve_if_needed(cx);
    }

    fn resume_shell_resolve_if_needed(&mut self, cx: &mut Context<'_, Self>) {
        let Some(desired) = self.shell_resolve_desired.clone() else {
            return;
        };
        if desired == self.resolved_shell_setting {
            return;
        }
        if self.shell_resolve_failed_generation == Some(self.shell_resolve_generation) {
            return;
        }
        if self.tasks.is_registered(TaskId::ShellResolve) {
            return;
        }
        let generation = self.shell_resolve_generation;
        self.start_shell_resolve(desired, generation, cx);
    }

    fn start_shell_resolve(
        &mut self,
        requested: Option<String>,
        generation: u64,
        cx: &mut Context<'_, Self>,
    ) {
        let requested_for_update = requested.clone();
        let executor = cx.background_executor().clone();
        let task = TaskId::ShellResolve;
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                cx.spawn(async move |this, cx| {
                    let resolved = executor
                        .spawn(async move {
                            slterm_terminal::tty::resolve_shell(requested.as_deref())
                                .map(|shell| shell.program().to_owned())
                                .map_err(|error| error.to_string())
                        })
                        .await;
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task);
                        if generation != root.shell_resolve_generation {
                            // 目标已被更新的设置取代：旧结果丢弃，只按最新意图补投。
                            root.resume_shell_resolve_if_needed(cx);
                            return;
                        }
                        let mut applied = false;
                        match resolved {
                            Ok(program) => {
                                if let Ok(path) = slterm_path::CanonicalPath::new(
                                    std::path::PathBuf::from(&program),
                                ) {
                                    root.shell = path;
                                    root.resolved_shell_setting = requested_for_update;
                                    root.shell_resolve_failed_generation = None;
                                    applied = true;
                                    cx.notify();
                                } else {
                                    log::warn!("设置中的 Shell 路径非法，保持原 Shell");
                                }
                            }
                            Err(error) => {
                                log::warn!("设置中的 Shell 不可用，保持原 Shell: {error}");
                            }
                        }
                        if !applied {
                            root.shell_resolve_failed_generation = Some(generation);
                        }
                        root.resume_shell_resolve_if_needed(cx);
                    });
                })
            });
        if registration.is_err() {
            // 登记失败不吞掉当前意图：仅当没有别的在途任务时视为暂不可重试，
            // 下一次设置变更会推进代次重新尝试。
            self.shell_resolve_failed_generation = Some(generation);
            log::debug!("Shell 解析任务未登记");
        }
    }
}
