//! 设置页清理：所有者候选预览、分类确认与逐项结果。
//!
//! 候选只来自日志、更新下载与陈旧快照三个所有者；当前日志、当前下载
//! 会话与布局引用的快照由所有者排除。执行在后台完成并只经审计留痕。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_document::DocumentId;
use slterm_workspace::ViewKey;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use super::task_service::TaskId;
use crate::cleanup::{
    CleanupCandidate, CleanupCategory, CleanupOutcome, CleanupRequest, CleanupService,
};
use crate::i18n::Message;

/// 清理候选预览上限：完整结果仍写审计。
const PREVIEW_LIMIT: usize = 12;

/// 将所有者给出的（路径，大小）条目转为有根约束的清理候选。
fn collect_cleanup_candidates(
    candidates: &mut Vec<CleanupCandidate>,
    category: CleanupCategory,
    source: &'static str,
    root: std::path::PathBuf,
    entries: Vec<(std::path::PathBuf, u64)>,
) {
    for (path, _) in entries {
        if let Some(candidate) =
            CleanupCandidate::from_owned_file(category, source, root.clone(), path, None)
        {
            candidates.push(candidate);
        }
    }
}

pub(super) struct CleanupDialog {
    generation: u64,
    caches: bool,
    audit_logs: bool,
    recovery_archives: bool,
    candidates: Vec<CleanupCandidate>,
    loaded: bool,
    busy: bool,
    error: Option<Message>,
    result: Option<(usize, usize, usize)>,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

impl AppRoot {
    fn cleanup_dialog_is_current(&self, generation: u64) -> bool {
        self.cleanup_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.generation == generation)
    }

    pub(super) fn open_cleanup_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let already_open = self.cleanup_dialog.is_some();
        let Some(opened) = self.begin_settings_dialog(already_open, window, cx)? else {
            return Ok(());
        };
        self.cleanup_dialog = Some(CleanupDialog {
            generation: opened.generation,
            caches: true,
            audit_logs: true,
            recovery_archives: true,
            candidates: Vec::new(),
            loaded: false,
            busy: false,
            error: None,
            result: None,
            focus_handle: opened.focus_handle,
            registration: opened.registration,
        });
        cx.notify();
        self.start_load_cleanup_candidates(window, cx);
        Ok(())
    }

    pub(super) fn close_cleanup_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(dialog) = self.cleanup_dialog.take() else {
            return Ok(());
        };
        let token = dialog.registration.token();
        self.close_settings_dialog_scaffold(
            dialog,
            token,
            |root, dialog| root.cleanup_dialog = Some(dialog),
            window,
            cx,
        )?;
        self.tasks.cancel(TaskId::CleanupCandidates);
        self.tasks.cancel(TaskId::Cleanup);
        cx.notify();
        Ok(())
    }

    pub(super) fn toggle_cleanup_category(
        &mut self,
        category: CleanupCategory,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.cleanup_dialog.as_mut() else {
            return;
        };
        match category {
            CleanupCategory::AuditLogs => dialog.audit_logs = !dialog.audit_logs,
            CleanupCategory::RecoveryArchives => {
                dialog.recovery_archives = !dialog.recovery_archives
            }
            _ => dialog.caches = !dialog.caches,
        }
        dialog.result = None;
        cx.notify();
    }

    /// 布局引用的 Document 不进入陈旧快照候选。
    fn referenced_documents(&self) -> std::collections::BTreeSet<DocumentId> {
        self.snapshot
            .registry()
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .filter_map(|view| match view {
                ViewKey::Editor { document_id, .. }
                | ViewKey::Markdown { document_id, .. }
                | ViewKey::Diff { document_id, .. } => Some(document_id),
                _ => None,
            })
            .collect()
    }

    fn start_load_cleanup_candidates(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(generation) = self.cleanup_dialog.as_ref().map(|dialog| dialog.generation) else {
            return;
        };
        let referenced = self.referenced_documents();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::CleanupCandidates;
        let future = {
            let collected = executor.spawn(async move {
                let app_paths = crate::platform::dirs::app_paths();
                let local_root = app_paths.local_root().to_path_buf();
                let mut candidates = Vec::new();
                collect_cleanup_candidates(
                    &mut candidates,
                    CleanupCategory::AuditLogs,
                    "logging",
                    local_root.clone(),
                    crate::logging::cleanup_candidates(),
                );
                collect_cleanup_candidates(
                    &mut candidates,
                    CleanupCategory::FinishedUpdateDownloads,
                    "update_download",
                    local_root.join("updates"),
                    crate::update_download::cleanup_candidates(),
                );
                collect_cleanup_candidates(
                    &mut candidates,
                    CleanupCategory::RecoveryArchives,
                    "recovery_archive",
                    local_root.join("recovery-abandon"),
                    crate::cleanup::recovery_archive_candidates(app_paths),
                );
                let store =
                    crate::persistence::document_snapshot::store::DocumentSnapshotStore::new(
                        app_paths,
                    );
                let snapshot_root = store.root().to_path_buf();
                collect_cleanup_candidates(
                    &mut candidates,
                    CleanupCategory::StaleCrashSites,
                    "document_snapshot",
                    snapshot_root,
                    store.stale_candidates(&referenced, std::time::SystemTime::now()),
                );
                Ok::<_, String>(candidates)
            });
            cx.spawn(async move |this, cx| {
                let collected = collected.await;
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root.cleanup_dialog_is_current(generation) {
                            return;
                        }
                        root.tasks.complete(task);
                        if let Some(dialog) = root.cleanup_dialog.as_mut() {
                            dialog.loaded = true;
                            match collected {
                                Ok(candidates) => dialog.candidates = candidates,
                                Err(error) => {
                                    log::warn!("清理候选收集失败: {error}");
                                    dialog.error = Some(Message::CleanupFailed);
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
        };
        let registration = self.tasks.register_new(task, future);
        if registration.is_err() {
            log::debug!("清理候选任务未登记");
            if let Some(dialog) = self.cleanup_dialog.as_mut() {
                dialog.loaded = true;
                dialog.error = Some(Message::CleanupFailed);
                cx.notify();
            }
        }
    }

    /// 执行入口：后台按类别过滤并逐项执行，结果回前台汇总。
    pub(super) fn start_cleanup(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.cleanup_dialog.as_ref() else {
            return;
        };
        if dialog.busy || !dialog.loaded {
            return;
        }
        if self.ensure_not_closing().is_err() {
            return;
        }
        let generation = dialog.generation;
        let request = CleanupRequest {
            caches: dialog.caches,
            audit_logs: dialog.audit_logs,
            recovery_archives: dialog.recovery_archives,
        };
        let candidates = dialog.candidates.clone();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::Cleanup;
        if let Some(dialog) = self.cleanup_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
            dialog.result = None;
        }
        cx.notify();
        let future = {
            let executed = executor.spawn(async move {
                let planned = CleanupService::plan(candidates, request);
                let report = CleanupService::execute(
                    &planned,
                    &|_| crate::app_shell::authorization::current_generation(),
                    crate::platform::dirs::app_paths(),
                );
                let mut removed = 0usize;
                let mut skipped = 0usize;
                let mut failed = 0usize;
                for outcome in &report.outcomes {
                    match outcome {
                        CleanupOutcome::Removed { .. } => removed += 1,
                        CleanupOutcome::ExcludedActive { .. }
                        | CleanupOutcome::SkippedUnsafe { .. } => skipped += 1,
                        CleanupOutcome::Failed { .. } => failed += 1,
                    }
                }
                (removed, skipped, failed)
            });
            cx.spawn(async move |this, cx| {
                let result = executed.await;
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root.cleanup_dialog_is_current(generation) {
                            return;
                        }
                        root.tasks.complete(task);
                        if let Some(dialog) = root.cleanup_dialog.as_mut() {
                            dialog.busy = false;
                            dialog.result = Some(result);
                        }
                        cx.notify();
                    });
                });
            })
        };
        let registration = self.tasks.register_new(task, future);
        if registration.is_err() {
            log::debug!("清理任务未登记");
            if let Some(dialog) = self.cleanup_dialog.as_mut() {
                dialog.busy = false;
                dialog.error = Some(Message::CleanupFailed);
                cx.notify();
            }
        }
    }

    /// 清理面：分类候选、确认与结果。
    pub(super) fn render_cleanup_dialog(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let dialog = self.cleanup_dialog.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        use super::settings_overlay::widgets;
        let mut body =
            widgets::dialog_body().child(widgets::sm_text(language.text(Message::CleanupTitle)));
        for (category, label, checked) in [
            (
                CleanupCategory::FinishedUpdateDownloads,
                Message::CleanupCaches,
                dialog.caches,
            ),
            (
                CleanupCategory::AuditLogs,
                Message::CleanupAudit,
                dialog.audit_logs,
            ),
            (
                CleanupCategory::RecoveryArchives,
                Message::CleanupRecoveryArchives,
                dialog.recovery_archives,
            ),
        ] {
            let slug = match category {
                CleanupCategory::AuditLogs => "audit",
                CleanupCategory::RecoveryArchives => "recovery-archives",
                _ => "caches",
            };
            body = body.child(
                div()
                    .id(gpui::ElementId::Name(
                        format!("cleanup-category-{slug}").into(),
                    ))
                    .debug_selector(move || format!("cleanup-category-{slug}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |root, _, _, cx| {
                            root.toggle_cleanup_category(category, cx);
                        }),
                    )
                    .child(
                        div()
                            .w(ui::px(14.0))
                            .text_xs()
                            .text_color(if checked {
                                cx.theme().accent
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(if checked { "✓" } else { "–" }),
                    )
                    .child(widgets::sm_text(language.text(label))),
            );
        }
        if !dialog.loaded {
            body = body.child(widgets::muted_xs(
                cx,
                language.text(Message::CleanupLoading),
            ));
        } else if dialog.candidates.is_empty() {
            body = body.child(
                widgets::muted_xs(cx, language.text(Message::CleanupEmpty))
                    .debug_selector(|| "cleanup-empty".to_owned()),
            );
        } else {
            let mut list = div()
                .id("cleanup-candidates")
                .debug_selector(|| "cleanup-candidates".to_owned())
                .flex()
                .flex_col()
                .gap_1()
                .max_h(ui::px(220.0))
                .overflow_y_scroll()
                .text_xs()
                .text_color(cx.theme().muted_foreground);
            for candidate in dialog.candidates.iter().take(PREVIEW_LIMIT) {
                list = list.child(div().child(candidate.path.display().to_string()));
            }
            body = body.child(list);
        }
        if let Some((removed, skipped, failed)) = dialog.result {
            body = body.child(
                widgets::accent_xs(
                    cx,
                    language.format(
                        Message::CleanupExecuted,
                        &[
                            ("removed", &removed.to_string()),
                            ("skipped", &skipped.to_string()),
                            ("failed", &failed.to_string()),
                        ],
                    ),
                )
                .debug_selector(|| "cleanup-result".to_owned()),
            );
        }
        if let Some(error) = dialog.error {
            body = body.child(widgets::danger_xs(cx, language.text(error)));
        }
        let mut actions = widgets::dialog_actions().child(
            widgets::action_trigger(
                cx,
                "cleanup-cancel",
                language.text(Message::EditorCancel),
                |root, window, cx| {
                    if let Err(error) = root.close_cleanup_dialog(window, cx) {
                        log::warn!("清理对话框取消失败: {error:?}");
                    }
                },
            )
            .px_2()
            .text_xs()
            .into_any_element(),
        );
        if dialog.busy {
            actions = actions.child(widgets::muted_xs(
                cx,
                language.text(Message::CleanupRunning),
            ));
        } else {
            actions = actions.child(
                widgets::action_trigger(
                    cx,
                    "cleanup-execute",
                    language.text(Message::CleanupExecute),
                    |root, window, cx| root.start_cleanup(window, cx),
                )
                .px_2()
                .text_xs()
                .text_color(cx.theme().accent)
                .into_any_element(),
            );
        }
        body = body.child(actions);
        Some(widgets::app_dialog(
            cx,
            90.0,
            "cleanup-dialog",
            480.0,
            &dialog.focus_handle,
            |root, window, cx| {
                if let Err(error) = root.close_cleanup_dialog(window, cx) {
                    log::warn!("清理对话框关闭失败: {error:?}");
                }
            },
            body,
        ))
    }
}
