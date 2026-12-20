//! Document 授权占位与重新授权：显式重授权、撤销快照重开与占位替换。
//!
//! 前台只持有持久事实与后台回执；真实读盘、身份复核与队列结算全部经
//! 启动恢复器与同一 Document 打开链完成。

use std::io;

use gpui::{App, Context, Window};
use slterm_document::{DocumentId, DocumentOpenOutcome};
use slterm_path::PathGrant;
use slterm_workspace::{PanelId, ProjectId, ViewKey};

use super::AppRoot;
use super::commands::AppRootError;
use super::documents::DocumentOpenRequest;
use super::panel_host::PanelContent;
use super::task_service::{CancellationToken, TaskId};
use crate::app_shell::documents::OpenedDocument;

/// 一次显式重授权的目标事实；回执只作用于同一记录位置与 Document。
pub(super) struct DocumentReauthorization {
    project_id: ProjectId,
    view: ViewKey,
    document_id: DocumentId,
    grant: PathGrant,
}

impl AppRoot {
    /// 重开撤销快照：后台真实读盘，回前台经启动恢复器结算并复用同一面板。
    pub(super) fn start_reopen_reauthorization(
        &mut self,
        request: DocumentOpenRequest,
        document_id: DocumentId,
        location: slterm_path::ResolvedPath,
        grant: PathGrant,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let task_id = TaskId::DocumentReauthorize(document_id);
        if self.tasks.is_registered(task_id) {
            // 同文档已在重授权：本次打开按既有文档还焦，不并发读盘。
            let opened = OpenedDocument {
                id: document_id,
                outcome: DocumentOpenOutcome::Existing,
                body: None,
            };
            self.finish_document_open(request, Ok(opened), window, cx);
            return;
        }
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let grant_for_store = grant.clone();
        self.tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let reading = executor.spawn(async move {
                    crate::persistence::document_snapshot::recovery::read_reauthorized_document(
                        &location, grant,
                    )
                });
                cx.spawn(async move |this, cx| {
                    let result = reading.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_reopen_reauthorization(
                                request,
                                document_id,
                                grant_for_store,
                                result,
                                window,
                                cx,
                            );
                        });
                    });
                })
            })
            .expect("重开重授权任务必须按 DocumentId 唯一");
    }

    fn finish_reopen_reauthorization(
        &mut self,
        mut request: DocumentOpenRequest,
        document_id: DocumentId,
        grant: PathGrant,
        result: io::Result<crate::persistence::document_snapshot::recovery::ReauthorizedDocument>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks
            .complete(TaskId::DocumentReauthorize(document_id));
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            if let Some(completion) = request.take_completion() {
                completion(Err(AppRootError::Closing), window, cx);
            }
            self.document_open_active = false;
            self.pending_document_opens.clear();
            cx.notify();
            return;
        }
        let reauthorized = match result {
            Ok(prepared) => self
                .side_view_persistence
                .finish_document_reauthorization(&mut self.documents, document_id, prepared)
                .is_ok(),
            Err(error) => {
                log::warn!("Document 重开重授权读取失败: {}", error.kind());
                false
            }
        };
        if !reauthorized {
            super::events::notify_document_reauthorization_failed(cx);
            // 保留撤销会话与原正文；本次打开按既有文档结算，不伪造成功。
            let opened = OpenedDocument {
                id: document_id,
                outcome: DocumentOpenOutcome::Existing,
                body: None,
            };
            self.finish_document_open(request, Ok(opened), window, cx);
            return;
        }
        self.document_session_read_grants.insert(document_id, grant);
        self.apply_document_capability_read_only(document_id);
        self.reconcile_fs_watch();
        let opened = OpenedDocument {
            id: document_id,
            outcome: DocumentOpenOutcome::Existing,
            body: None,
        };
        self.finish_document_open(request, Ok(opened), window, cx);
    }

    fn authorization_placeholder(
        &self,
        project_id: ProjectId,
        panel_id: PanelId,
        cx: &App,
    ) -> Option<gpui::Entity<super::document_recovery::DocumentRecoveryView>> {
        let project = self.projects.get(&project_id)?.read(cx);
        let PanelContent::Recovery(view) = &project.panels.get(&panel_id)?.content else {
            return None;
        };
        (view.read(cx).kind() == super::document_recovery::DocumentRecoveryKind::Authorization)
            .then(|| view.clone())
    }

    /// 根外授权占位的唯一生产入口：前台只取记录与精确会话授权，真实读盘走后台。
    pub(super) fn start_document_reauthorization(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let task_id = TaskId::DocumentReauthorize(document_id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let Ok(panel_id) = self.panel_for_view(project_id, &view, cx) else {
            return;
        };
        if self
            .authorization_placeholder(project_id, panel_id, cx)
            .is_none()
        {
            return;
        }
        let Some((location, grant)) = self
            .side_view_persistence
            .prepare_document_reauthorization(document_id)
        else {
            // 正文已读入而占位替换曾失败：直接从现有会话重建全部相关面板，不重复读盘。
            self.replace_document_recovery_placeholders(
                document_id,
                Some((project_id, panel_id)),
                window,
                cx,
            );
            return;
        };
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let grant_for_finish = grant.clone();
        self.tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let reading = executor.spawn(async move {
                    crate::persistence::document_snapshot::recovery::read_reauthorized_document(
                        &location, grant,
                    )
                });
                cx.spawn(async move |this, cx| {
                    let result = reading.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_document_reauthorization(
                                DocumentReauthorization {
                                    project_id,
                                    view,
                                    document_id,
                                    grant: grant_for_finish,
                                },
                                result,
                                window,
                                cx,
                            );
                        });
                    });
                })
            })
            .expect("重授权任务必须按 DocumentId 唯一");
    }

    pub(super) fn finish_document_reauthorization(
        &mut self,
        target: DocumentReauthorization,
        result: io::Result<crate::persistence::document_snapshot::recovery::ReauthorizedDocument>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let DocumentReauthorization {
            project_id,
            view,
            document_id,
            grant,
        } = target;
        self.tasks
            .complete(TaskId::DocumentReauthorize(document_id));
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            return;
        }
        if !self.snapshot.documents().any(|(id, _)| id == document_id) {
            return;
        }
        let Ok(panel_id) = self.panel_for_view(project_id, &view, cx) else {
            return;
        };
        let Some(recovery) = self.authorization_placeholder(project_id, panel_id, cx) else {
            return;
        };
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                log::warn!("Document 重授权读取失败: {}", error.kind());
                recovery.update(cx, |view, cx| view.show_reauthorization_failed(cx));
                return;
            }
        };
        if let Err(error) = self.side_view_persistence.finish_document_reauthorization(
            &mut self.documents,
            document_id,
            prepared,
        ) {
            log::warn!("Document 重授权结算失败: {}", error.kind());
            recovery.update(cx, |view, cx| view.show_reauthorization_failed(cx));
            return;
        }
        // 单文件会话读授权保活，供 watcher 外部刷新与后续自动保存资格判定。
        self.document_session_read_grants.insert(document_id, grant);
        self.apply_document_capability_read_only(document_id);
        self.reconcile_fs_watch();
        self.replace_document_recovery_placeholders(
            document_id,
            Some((project_id, panel_id)),
            window,
            cx,
        );
    }

    /// 同一 Document 成功打开或重授权后，替换全部项目与视图中的恢复占位。
    /// 分页正文无 reader 时统一转专用占位；不可构造的 Diff 占位保留可重试状态。
    pub(super) fn replace_document_recovery_placeholders(
        &mut self,
        document_id: DocumentId,
        focus: Option<(ProjectId, PanelId)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.documents.session(document_id).is_none() {
            return;
        }
        let mut targets = Vec::new();
        for (project_id, project) in &self.projects {
            let project = project.read(cx);
            for panel in project.panels.values() {
                if super::documents::view_document_id(&panel.view_key) != Some(document_id) {
                    continue;
                }
                let PanelContent::Recovery(view) = &panel.content else {
                    continue;
                };
                targets.push((*project_id, panel.id, panel.view_key.clone(), view.clone()));
            }
        }
        if self
            .documents
            .session(document_id)
            .is_some_and(|session| session.paged().is_some())
        {
            for (_, _, _, view) in targets {
                view.update(cx, |view, cx| {
                    view.set_kind(super::document_recovery::DocumentRecoveryKind::Paged, cx);
                });
            }
        } else {
            for (project_id, panel_id, view_key, view) in targets {
                if let Err(error) =
                    self.replace_recovery_panel(project_id, panel_id, view_key, None, window, cx)
                {
                    log::warn!("恢复占位替换失败: {error}");
                    view.update(cx, |view, cx| view.show_reauthorization_failed(cx));
                }
            }
        }
        if let Some((project_id, panel_id)) = focus {
            self.focus_recovered_panel(project_id, panel_id, window, cx);
        }
    }

    fn focus_recovered_panel(
        &mut self,
        project_id: ProjectId,
        panel_id: PanelId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(token) = self
            .panel_focus
            .get(&panel_id)
            .map(super::focus_manager::FocusRegistration::token)
        else {
            return;
        };
        if let Err(error) = self.focus_panel_for_open(project_id, token, false, window, cx) {
            log::warn!("恢复面板送焦失败: {error}");
            return;
        }
        if let Some(project) = self.projects.get(&project_id) {
            project.update(cx, |project, _| project.focused_panel = Some(panel_id));
        }
    }
}
