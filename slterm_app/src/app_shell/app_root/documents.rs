//! AppRoot 的 Document 打开、同步编辑、保存与分页面板所有权。

#![allow(dead_code)] // 消费点 = 后续 Explorer 与真实 OpenFile 移交入口。
use std::collections::BTreeSet;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{App, AppContext as _, Context, EntityId, FocusHandle, Focusable as _, Window};
use slterm_document::{DocumentId, DocumentOpenOutcome, EditApplyOutcome, EditTransactionError};
use slterm_path::{CanonicalPath, PathGrant};
use slterm_workspace::{PanelGroupId, PanelId, ProjectId, ProjectRegistryError, ViewKey};

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusToken;
use super::panel_host::{EditorContent, MarkdownContent, PanelContent, PanelHost};
use super::task_service::{CancellationToken, TaskId};
use crate::app_shell::documents::{
    DocumentOpenError, OpenedDocument, OpenedDocumentBody, ResolvedDocument,
};
use crate::app_shell::markdown::{MarkdownView, MarkdownViewEvent};
use crate::app_shell::text_view::{
    DocumentEditRequest, DocumentEditResponse, DocumentSyntax, DocumentTextEvent,
    DocumentTextSnapshot, DocumentTextView, PagedTextView,
};

mod opening_placeholder;
mod recovery_content;

pub(super) type DocumentOpenCompletion =
    Box<dyn FnOnce(Result<(), AppRootError>, &mut Window, &mut Context<'_, AppRoot>) + Send>;

pub(super) struct DocumentOpenRequest {
    project_id: ProjectId,
    target_group: Option<PanelGroupId>,
    project_root: CanonicalPath,
    pub(super) path: CanonicalPath,
    activate_on_open: bool,
    completion: Option<DocumentOpenCompletion>,
    resolved: Option<ResolvedDocument>,
    markdown_fragment: Option<String>,
    session_read_grant: Option<PathGrant>,
    /// 打开方附加的只读来源（如 Agent 根能力）；打开与保存授权并集共用。
    pub(super) read_grants: Vec<PathGrant>,
    /// 用户显式选择的编码重开；None = BOM 与本地检测。
    encoding: Option<slterm_document::DocumentEncoding>,
    /// 交互式打开允许编码选择面；handover 必须无交互回执。
    pub(super) interactive: bool,
    /// 布局里已有同规范位置的占位 Document：重开必须复用其身份与面板。
    preferred_document_id: Option<DocumentId>,
}

impl DocumentOpenRequest {
    /// 进入编码选择面：清除上一次显式编码，保留路径、授权与落点事实。
    pub(super) fn prepare_for_encoding_prompt(&mut self) {
        self.encoding = None;
        self.completion = None;
    }

    /// 重开重授权收尾需要消费完成回调；其他调用点仍由 finish_document_open 统一结算。
    pub(super) fn take_completion(&mut self) -> Option<DocumentOpenCompletion> {
        self.completion.take()
    }

    /// 编码选择面选定的重开：同一请求换编码重新进读取链。
    pub(super) fn reopen_with_encoding(&mut self, encoding: slterm_document::DocumentEncoding) {
        self.encoding = Some(encoding);
        self.completion = None;
    }
}

/// 一次面板安装的落点与焦点语义，避免各视图拆开传递开关。
pub(super) struct DocumentPanelTarget {
    pub(super) project_id: ProjectId,
    pub(super) view: ViewKey,
    pub(super) focus: bool,
    pub(super) activate_project: bool,
}

/// 文本视图绑定的 Document；其他视图没有可保存内容。
pub(super) fn view_document_id(view: &slterm_workspace::ViewKey) -> Option<DocumentId> {
    match view {
        slterm_workspace::ViewKey::Editor { document_id, .. }
        | slterm_workspace::ViewKey::Markdown { document_id, .. }
        | slterm_workspace::ViewKey::Diff { document_id, .. } => Some(*document_id),
        _ => None,
    }
}

enum DocumentEditPanel {
    Editor(gpui::Entity<DocumentTextView>),
    Markdown(gpui::Entity<MarkdownView>),
    Diff(gpui::Entity<super::diff::DiffView>),
}

/// 可见转换时需要刷新或取消的共享正文派生视图。
enum DocumentDerivedEntity {
    Markdown(gpui::Entity<MarkdownView>),
    Diff(gpui::Entity<super::diff::DiffView>),
}

/// 显式保存路径：普通条件保存或用户在冲突决定面确认的覆盖保存。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DocumentSaveMode {
    Conditional,
    Overwrite,
}

fn document_open_io(error: io::Error) -> AppRootError {
    AppRootError::DocumentOpen(DocumentOpenError::Io(error))
}

/// 编码歧义（未知或所选编码不合法）可由用户显式选择；二进制与其他失败不可。
fn encoding_reopen_supported(error: &DocumentOpenError) -> bool {
    matches!(error, DocumentOpenError::Io(error) if error.kind() == io::ErrorKind::Unsupported)
}

impl AppRoot {
    pub(super) fn document_read_grants(&self, document_id: DocumentId) -> Vec<PathGrant> {
        let mut grants = self.document_grants(document_id);
        if let Some(grant) = self.document_session_read_grants.get(&document_id) {
            grants.push(grant.clone());
        }
        grants
    }

    /// 真实读盘串行移交后台；完成前不改变布局或面板。
    pub(crate) fn open_document(
        &mut self,
        project_id: ProjectId,
        target_group: PanelGroupId,
        path: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let request = self.prepare_document_open(project_id, Some(target_group), path, false)?;
        self.queue_document_open(request, None, window, cx);
        Ok(())
    }

    /// OpenFile 只选择覆盖目标的最深既有根；隐藏项目与打开候选一次提交。
    ///
    /// Agent 根覆盖的项目根外文件允许打开，但落在既有活跃项目内，不隐式建项目。
    pub(super) fn prepare_document_handover(
        &mut self,
        path: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<DocumentOpenRequest, AppRootError> {
        self.sync_focus(window, cx);
        let agent_grants = self.agent_root_grants_for_path(&path);
        let project_id = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .filter(|project| path.as_path().starts_with(project.root().as_path()))
            .max_by_key(|project| project.root().as_path().components().count())
            .map(|project| project.id())
            .or_else(|| {
                (!agent_grants.is_empty())
                    .then(|| self.snapshot.registry().active())
                    .flatten()
            })
            .ok_or(AppRootError::OpenFileTargetUnauthorized)?;
        let target_group = if self.snapshot.registry().active() == Some(project_id) {
            self.focused_group(project_id, cx)?
        } else {
            self.hidden_target_group(project_id, cx)?
        };
        let mut request = self.prepare_document_open(project_id, target_group, path, true)?;
        request.interactive = false;
        request.read_grants = self.agent_root_grants_for_path(&request.path);
        Ok(request)
    }

    pub(super) fn prepare_document_open(
        &mut self,
        project_id: ProjectId,
        target_group: Option<PanelGroupId>,
        path: CanonicalPath,
        activate_on_open: bool,
    ) -> Result<DocumentOpenRequest, AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.ensure_project_snapshot_recovery_allowed()?;
        if !activate_on_open && self.snapshot.registry().active() != Some(project_id) {
            return Err(AppRootError::ProjectNotActive);
        }
        let project_root = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?
            .root()
            .clone();
        let markdown = crate::app_shell::doc_tabs::markdown_viewable(path.as_path());
        if !markdown && !crate::app_shell::code_tab::viewable_file(path.as_path()) {
            return Err(document_open_io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "文件类型不支持应用内文本编辑",
            )));
        }
        Ok(DocumentOpenRequest {
            project_id,
            target_group,
            project_root,
            path,
            activate_on_open,
            completion: None,
            resolved: None,
            markdown_fragment: None,
            session_read_grant: None,
            read_grants: Vec::new(),
            encoding: None,
            interactive: true,
            preferred_document_id: None,
        })
    }

    /// 准备成功后才移交完成回调；入队本身不再产生领域失败。
    pub(super) fn queue_document_open(
        &mut self,
        mut request: DocumentOpenRequest,
        completion: Option<DocumentOpenCompletion>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        request.completion = completion;
        self.pending_document_opens.push_back(request);
        self.start_next_document_open(window, cx);
    }

    pub(super) fn queue_resolved_document_open(
        &mut self,
        mut request: DocumentOpenRequest,
        resolved: ResolvedDocument,
        markdown_fragment: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        request.session_read_grant = resolved.session_read_grant();
        request.resolved = Some(resolved);
        request.markdown_fragment = markdown_fragment;
        self.queue_document_open(request, None, window, cx);
    }

    fn start_next_document_open(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            self.pending_document_opens.clear();
            return;
        }
        if self.document_open_active || self.tasks.is_registered(TaskId::DocumentOpen) {
            return;
        }
        let Some(mut request) = self.pending_document_opens.pop_front() else {
            return;
        };
        self.document_open_active = true;
        if let Some(resolved) = request.resolved.take() {
            self.start_resolved_document_open(request, resolved, window, cx);
            return;
        }
        let service = self.document_open_service.clone();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        self.tasks
            .register_with(TaskId::DocumentOpen, CancellationToken::new(), move || {
                let resolving = executor.spawn(async move {
                    let result = service.resolve_with_grants(
                        &request.project_root,
                        &request.path,
                        &request.read_grants,
                    );
                    (request, result)
                });
                cx.spawn(async move |this, cx| {
                    let (request, result) = resolving.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_document_resolve(request, result, window, cx);
                        });
                    });
                })
            })
            .expect("DocumentOpen 单任务登记必须唯一");
    }

    pub(super) fn finish_document_resolve(
        &mut self,
        request: DocumentOpenRequest,
        result: Result<ResolvedDocument, DocumentOpenError>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let resolved = match result {
            Ok(resolved) => resolved,
            Err(error) => {
                self.finish_document_open(request, Err(error), window, cx);
                return;
            }
        };
        self.tasks.complete(TaskId::DocumentOpen);
        self.start_resolved_document_open(request, resolved, window, cx);
    }

    fn start_resolved_document_open(
        &mut self,
        mut request: DocumentOpenRequest,
        resolved: ResolvedDocument,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(id) = self.documents.existing(&resolved.location) {
            // 崩溃快照恢复的撤销会话不能被当作普通既有文档直接还焦：
            // 重开必须真实读盘重授权，保留快照正文并清除撤销状态。
            let revoked = self
                .documents
                .session(id)
                .is_some_and(|session| session.is_read_revoked());
            if revoked
                && let Some((recorded, grant)) = self
                    .side_view_persistence
                    .prepare_document_reauthorization(id)
                && recorded.canonical_path() == resolved.location().canonical_path()
            {
                self.start_reopen_reauthorization(request, id, recorded, grant, window, cx);
                return;
            }
            let needs_paged_body = self
                .documents
                .session(id)
                .is_some_and(|session| session.paged().is_some())
                && !self.paged_documents.contains_key(&id);
            if !needs_paged_body {
                self.finish_document_open(
                    request,
                    Ok(OpenedDocument {
                        id,
                        outcome: DocumentOpenOutcome::Existing,
                        body: None,
                    }),
                    window,
                    cx,
                );
                return;
            }
        } else {
            // 恢复占位没有聚合会话：按真实规范位置认领布局中的 Document 身份，
            // 重开才能替换占位而不是新建重复页签。
            request.preferred_document_id = self.snapshot.documents().find_map(|(id, recorded)| {
                (self.documents.session(id).is_none()
                    && recorded.canonical_path() == resolved.location().canonical_path())
                .then_some(id)
            });
        }
        self.start_document_read(request, resolved, window, cx);
    }

    fn start_document_read(
        &mut self,
        mut request: DocumentOpenRequest,
        resolved: ResolvedDocument,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            self.document_open_active = false;
            self.pending_document_opens.clear();
            self.reconcile_document_registry(cx);
            if let Some(completion) = request.completion.take() {
                completion(Err(AppRootError::Closing), window, cx);
            }
            cx.notify();
            return;
        }
        // 交互式打开先建页签/面板占位，读取完成后原位替换；失败时清理。
        if let Err(error) = self.install_opening_placeholder(&mut request, &resolved, window, cx) {
            log::debug!("打开占位创建失败，继续无占位读取: {error:?}");
        }
        #[cfg(all(test, feature = "gpui-test-support"))]
        if self.test_document_read_hold.as_ref() == Some(resolved.location().canonical_path()) {
            self.held_document_read = Some((request, resolved));
            self.tasks
                .register(
                    TaskId::DocumentOpen,
                    CancellationToken::new(),
                    cx.spawn(async move |_, _| {}),
                )
                .expect("读取闸门前 DocumentOpen 回执已结算");
            return;
        }
        let service = self.document_open_service.clone();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let requested_encoding = request.encoding;
        self.tasks
            .register_with(TaskId::DocumentOpen, CancellationToken::new(), move || {
                let reading = executor.spawn(async move {
                    let result = service.load(resolved, requested_encoding);
                    (request, result)
                });
                cx.spawn(async move |this, cx| {
                    let (request, result) = reading.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_document_read(request, result, window, cx);
                        });
                    });
                })
            })
            .expect("DocumentOpen 读取任务必须唯一");
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn release_held_document_read(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.test_document_read_hold = None;
        let Some((request, resolved)) = self.held_document_read.take() else {
            return;
        };
        self.tasks.complete(TaskId::DocumentOpen);
        self.document_open_active = true;
        self.start_document_read(request, resolved, window, cx);
    }

    fn finish_document_read(
        &mut self,
        request: DocumentOpenRequest,
        result: io::Result<crate::app_shell::documents::LoadedDocument>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let preferred = request.preferred_document_id;
        let result = result.and_then(|loaded| {
            crate::app_shell::documents::DocumentOpenService::register_with_preferred(
                &mut self.documents,
                loaded,
                preferred,
            )
        });
        self.finish_document_open(request, result.map_err(DocumentOpenError::Io), window, cx);
    }

    pub(super) fn finish_document_open(
        &mut self,
        mut request: DocumentOpenRequest,
        result: Result<OpenedDocument, DocumentOpenError>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::DocumentOpen);
        self.document_open_active = false;
        let opening = request.preferred_document_id.and_then(|id| {
            self.opening_placeholders
                .remove(&id)
                .map(|entry| (id, entry))
        });
        if self.close_in_progress || self.application_close.is_some() || self.close_completed {
            if let Ok(opened) = &result
                && opened.outcome == DocumentOpenOutcome::Opened
            {
                self.documents.remove(opened.id);
            }
            if let Some((_, (project_id, panel_id, view))) = opening {
                self.discard_opening_placeholder(project_id, panel_id, view, cx);
            }
            self.pending_document_opens.clear();
            self.reconcile_document_registry(cx);
            if let Some(completion) = request.completion.take() {
                completion(Err(AppRootError::Closing), window, cx);
            }
            cx.notify();
            return;
        }
        // 用户在读取期间关闭了占位页签：放弃本次打开，不让面板弹回。
        if let Some((document_id, (project_id, panel_id, view))) = &opening
            && !self
                .projects
                .get(project_id)
                .is_some_and(|project| project.read(cx).panels.contains_key(panel_id))
        {
            self.documents.remove(*document_id);
            if let Ok((candidate, _)) = self.snapshot.without_views(std::slice::from_ref(view)) {
                self.commit_project_snapshot(candidate, cx);
            }
            self.reconcile_document_registry(cx);
            self.start_next_document_open(window, cx);
            cx.notify();
            return;
        }
        let completion = request.completion.take();
        // 交互式打开才有编码选择面；handover 必须保留唯一回执。
        let promptable = request.interactive;
        let opened_path = request.path.clone();
        let markdown_fragment = request.markdown_fragment.take();
        let outcome = match result {
            Ok(opened) => {
                let session_read_grant = request.session_read_grant.take();
                let id = opened.id;
                let is_new = opened.outcome == DocumentOpenOutcome::Opened;
                let installed = self.install_opened_document(request, opened, window, cx);
                if installed.is_ok() {
                    if let Some(grant) = session_read_grant {
                        self.document_session_read_grants.insert(id, grant);
                    }
                    self.apply_document_capability_read_only(id);
                    self.replace_document_recovery_placeholders(id, None, window, cx);
                    self.broadcast_document_metadata(id, cx);
                    self.scroll_markdown_fragment(id, markdown_fragment.as_deref(), cx);
                }
                if installed.is_err() && is_new {
                    self.documents.remove(id);
                }
                installed
            }
            Err(error) => {
                // 编码重开保留 Markdown 锚点，重新打开后仍落到同一片段。
                request.markdown_fragment = markdown_fragment;
                if promptable
                    && encoding_reopen_supported(&error)
                    && let Err(open_error) = self.open_encoding_prompt(request, window, cx)
                {
                    log::warn!("编码选择面打开失败: {open_error}");
                }
                Err(AppRootError::DocumentOpen(error))
            }
        };
        // 读取失败或安装失败：占位面板与记录一并清理，不留死端。
        if let Some((_, (project_id, panel_id, view))) = opening {
            let replaced =
                outcome.is_ok()
                    && self.projects.get(&project_id).is_some_and(|project| {
                        project.read(cx).panels.get(&panel_id).is_some_and(|panel| {
                            !matches!(panel.content, PanelContent::Recovery(_))
                        })
                    });
            if !replaced {
                self.discard_opening_placeholder(project_id, panel_id, view, cx);
            }
        }
        // 在途期间的项目关闭提交也必须与返回后的聚合表对账。
        self.reconcile_document_registry(cx);
        if let Err(error) = &outcome {
            log::warn!("Document 打开未提交: {error}");
        }
        if outcome.is_ok() {
            self.flush_pending_commit_diff(&opened_path, window, cx);
        }
        if let Some(completion) = completion {
            completion(outcome, window, cx);
        }
        self.start_next_document_open(window, cx);
        cx.notify();
    }

    fn install_opened_document(
        &mut self,
        request: DocumentOpenRequest,
        opened: OpenedDocument,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        self.ensure_not_closing()?;
        self.ensure_project_snapshot_command_allowed()?;
        self.ensure_project_snapshot_recovery_allowed()?;
        if let Some(OpenedDocumentBody::Paged(document)) = &opened.body {
            self.paged_documents.insert(opened.id, document.clone());
        } else if self
            .documents
            .session(opened.id)
            .is_some_and(|session| session.paged().is_none())
            && self.paged_documents.remove(&opened.id).is_some()
        {
            self.page_cache.borrow_mut().remove_document(opened.id);
        }
        let project_id = request.project_id;
        let activate_project =
            request.activate_on_open && self.snapshot.registry().active() != Some(project_id);
        if !request.activate_on_open && self.snapshot.registry().active() != Some(project_id) {
            return Err(AppRootError::ProjectNotActive);
        }
        let project = self
            .snapshot
            .registry()
            .project(project_id)
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        if project.root() != &request.project_root {
            return Err(document_open_io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "项目根在打开期间已变化",
            )));
        }
        // 空项目的首组在请求完成时按最新布局解析，排队请求不得持有过期组 ID。
        let target_group = match request.target_group {
            Some(group) => group,
            None => {
                let existing = if self.snapshot.registry().active() == Some(project_id) {
                    self.focused_group(project_id, cx)?
                } else {
                    self.hidden_target_group(project_id, cx)?
                };
                existing.unwrap_or_else(|| {
                    PanelGroupId::from_uuid(uuid::Uuid::now_v7())
                        .expect("系统生成的 UUID 必须为 v7")
                })
            }
        };
        let location = self
            .documents
            .session(opened.id)
            .ok_or(AppRootError::MissingPanel)?
            .location()
            .clone();
        let mut candidate = self.snapshot.clone();
        if let Some(preferred) = request.preferred_document_id
            && candidate
                .document(preferred)
                .is_some_and(|recorded| recorded != &location)
        {
            // 占位记录的真实身份可能已过期（文件替换/重建）；先重绑位置再打开。
            candidate = candidate.with_relocated_document(preferred, location.clone())?;
        }
        if activate_project {
            candidate.edit_registry(|registry| registry.activate_project(project_id))?;
        }
        let (candidate, view) =
            candidate.with_opened_document(project_id, target_group, opened.id, location)?;
        if let Ok(panel_id) = self.panel_for_view(project_id, &view, cx) {
            let is_recovery_placeholder = self.projects.get(&project_id).is_some_and(|project| {
                project
                    .read(cx)
                    .panels
                    .get(&panel_id)
                    .is_some_and(|panel| matches!(panel.content, PanelContent::Recovery(_)))
            });
            let mut focused_replacement = false;
            if is_recovery_placeholder {
                // 重新打开同一文件时把恢复占位替换为真实视图，占位不是死端。
                let paged = match opened.body {
                    Some(OpenedDocumentBody::Paged(document)) => {
                        self.paged_documents.insert(opened.id, document.clone());
                        Some(document)
                    }
                    None => self.paged_documents.get(&opened.id).cloned(),
                    Some(OpenedDocumentBody::Editable(_)) => None,
                };
                let (content, focus) = self.build_recovery_content(
                    project_id,
                    view.clone(),
                    opened.id,
                    paged.as_ref(),
                    window,
                    cx,
                )?;
                let parent = self.project_focus_token(project_id, cx)?;
                let registration = self.focus_manager.register(
                    &focus,
                    parent,
                    Some(project_id),
                    self.snapshot.registry().active() == Some(project_id),
                )?;
                if let Err(error) = self.focus_panel_for_open(
                    project_id,
                    registration.token(),
                    activate_project,
                    window,
                    cx,
                ) {
                    let _ = self.focus_manager.unregister(registration.token());
                    return Err(error);
                }
                self.commit_recovery_content(project_id, panel_id, content, registration, cx)?;
                focused_replacement = true;
            }
            if !focused_replacement {
                let token = self
                    .panel_focus
                    .get(&panel_id)
                    .map(super::focus_manager::FocusRegistration::token)
                    .ok_or(AppRootError::MissingPanel)?;
                self.focus_panel_for_open(project_id, token, activate_project, window, cx)?;
            }
            self.projects
                .get(&project_id)
                .cloned()
                .ok_or(ProjectRegistryError::ProjectNotFound)?
                .update(cx, |project, _| project.focused_panel = Some(panel_id));
            self.commit_project_snapshot(candidate, cx);
            if activate_project {
                self.restore_project_panels(project_id, window, cx);
            }
            self.sync_project_visibility(cx);
            return Ok(());
        }

        let target = DocumentPanelTarget {
            project_id,
            view,
            focus: true,
            activate_project,
        };
        let panel_id = if self
            .documents
            .session(opened.id)
            .is_some_and(|session| session.paged().is_some())
        {
            let (reader, pending) = match opened.body {
                Some(OpenedDocumentBody::Paged(document)) => {
                    let reader = document.page_reader();
                    (reader, Some(document))
                }
                None => (
                    self.paged_documents
                        .get(&opened.id)
                        .ok_or(AppRootError::MissingPanel)?
                        .page_reader(),
                    None,
                ),
                Some(OpenedDocumentBody::Editable(_)) => {
                    return Err(document_open_io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "分页 Document 收到可编辑正文",
                    )));
                }
            };
            let panel = self.install_paged_panel(target, opened.id, reader, window, cx)?;
            if let Some(document) = pending {
                self.paged_documents.insert(opened.id, document);
            }
            panel
        } else if matches!(&target.view, ViewKey::Markdown { .. }) {
            self.install_markdown_panel(target, opened.id, window, cx)?
        } else {
            if matches!(opened.body, Some(OpenedDocumentBody::Paged(_))) {
                return Err(document_open_io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "可编辑 Document 收到分页正文",
                )));
            }
            self.install_source_panel(target, opened.id, window, cx)?
        };
        self.projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?
            .update(cx, |project, _| project.focused_panel = Some(panel_id));
        self.commit_project_snapshot(candidate, cx);
        if activate_project {
            self.restore_project_panels(project_id, window, cx);
        }
        self.sync_project_visibility(cx);
        Ok(())
    }

    /// 语法缓存按 Document 与语言隔离；单视图覆盖不改写其他视图的 worker。
    pub(super) fn document_syntax(
        &mut self,
        document_id: DocumentId,
        language: slterm_document::LanguageId,
    ) -> Result<Option<Rc<std::cell::RefCell<DocumentSyntax>>>, AppRootError> {
        if language == slterm_document::LanguageId::PlainText {
            return Ok(None);
        }
        let key = (document_id, language);
        if let Some(syntax) = self.document_syntax.get(&key) {
            return Ok(Some(syntax.clone()));
        }
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        let syntax = DocumentSyntax::new(&session, language)
            .map(|syntax| Rc::new(std::cell::RefCell::new(syntax)));
        if let Some(syntax) = &syntax {
            self.document_syntax.insert(key, syntax.clone());
        }
        Ok(syntax)
    }

    pub(super) fn build_source_content(
        &mut self,
        target: &DocumentPanelTarget,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .filter(|session| session.text().is_some())
            .ok_or(AppRootError::MissingPanel)?;
        let automatic_language = slterm_document::LanguageRegistry::new()
            .for_path(session.location().canonical_path().as_path())
            .unwrap_or(slterm_document::LanguageId::PlainText);
        let project_id = target.project_id;
        let view_key = target.view.clone();
        let view_states = self.side_view_persistence.editor_view_states();
        let language = view_states
            .state(&view_key)
            .language_override()
            .unwrap_or(automatic_language);
        let syntax = self.document_syntax(document_id, language)?;
        let root = cx.entity().downgrade();
        let build = move |window: &mut Window, cx: &mut Context<'_, Self>| {
            let edit_root = root.clone();
            let selector_key = view_key.clone();
            let editor = cx.new(|cx| {
                DocumentTextView::new(
                    &session,
                    Box::new(move |request, origin, app| {
                        let root = edit_root
                            .upgrade()
                            .ok_or(EditTransactionError::DocumentNotFound(document_id))?;
                        root.update(app, |root, cx| {
                            root.apply_document_edit(document_id, origin, request, cx)
                        })
                    }),
                    automatic_language,
                    syntax,
                    view_key,
                    view_states,
                    cx,
                )
            });
            let save_subscription = cx.subscribe_in(
                &editor,
                window,
                move |root, editor, event: &DocumentTextEvent, window, cx| match event {
                    DocumentTextEvent::Save => root.save_document_explicit(document_id, window, cx),
                    DocumentTextEvent::SaveAs => {
                        root.start_save_document_as(document_id, window, cx)
                    }
                    DocumentTextEvent::OpenInSystem => {
                        root.open_document_in_system(document_id, cx)
                    }
                    DocumentTextEvent::OpenGitDiff { line, side } => {
                        if let Err(error) = root.open_editor_git_diff(
                            project_id,
                            document_id,
                            *side,
                            *line,
                            window,
                            cx,
                        ) {
                            log::warn!("打开 Editor Git Diff 失败: {error}");
                        }
                    }
                    DocumentTextEvent::ToggleLineEnding => {
                        root.toggle_document_line_ending(document_id, cx);
                    }
                    DocumentTextEvent::ToggleManualReadOnly => {
                        root.toggle_document_manual_read_only(document_id, cx);
                    }
                    // 滚动同步由 Diff 复合视图消费；普通 Editor 无订阅者。
                    DocumentTextEvent::Scrolled(_) => {}
                    DocumentTextEvent::OpenLanguageSelector { position } => {
                        if let Err(error) = root.open_language_selector(
                            project_id,
                            selector_key.clone(),
                            editor.clone(),
                            *position,
                            window,
                            cx,
                        ) {
                            log::warn!("打开 Editor 语言选择器失败: {error}");
                        }
                    }
                },
            );
            let focus_handle = editor.read(cx).focus_handle(cx);
            (
                PanelContent::Editor(EditorContent::new(editor, save_subscription)),
                focus_handle,
            )
        };
        Ok(build(window, cx))
    }

    fn install_source_panel(
        &mut self,
        target: DocumentPanelTarget,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let built = self.build_source_content(&target, document_id, window, cx)?;
        self.install_panel(target, window, cx, move |_, _| built)
    }

    /// Diff 复合视图：工作区侧复用来源 Editor 与专属 ViewState 租约，固定 HEAD 由后台刷新。
    pub(super) fn build_diff_content(
        &mut self,
        target: &DocumentPanelTarget,
        document_id: DocumentId,
        target_line: Option<(crate::app_shell::text_view::DiffLineSide, usize)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        let view_key = target.view.clone();
        let cache = self.page_cache.clone();
        let right = if session.paged().is_some() {
            // 超限工作区按真实分页只读展示；差异不可用时仍保留正文。
            let paged = self
                .paged_documents
                .get(&document_id)
                .cloned()
                .ok_or(AppRootError::MissingPanel)?;
            let reader = paged.page_reader();
            let request = self
                .documents
                .text_request(document_id, 9)
                .map_err(|_| AppRootError::MissingPanel)?;
            let view_states = self.side_view_persistence.editor_view_states();
            let view = cx.new(|cx| {
                PagedTextView::new(
                    &session,
                    cache.clone(),
                    reader,
                    request,
                    view_key.clone(),
                    view_states.clone(),
                    cx,
                )
            });
            super::diff::DiffRightContent::Paged {
                view,
                view_states,
                view_key,
            }
        } else {
            let (right, _) = self.build_source_content(target, document_id, window, cx)?;
            let PanelContent::Editor(right) = right else {
                return Err(AppRootError::MissingPanel);
            };
            super::diff::DiffRightContent::Editor(right)
        };
        let root = cx.entity().downgrade();
        let view = cx
            .new(|cx| super::diff::DiffView::new(root, document_id, right, cache, target_line, cx));
        let focus = view.read(cx).focus_handle(cx);
        Ok((PanelContent::Diff(view), focus))
    }

    pub(super) fn build_markdown_content(
        &mut self,
        target: &DocumentPanelTarget,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .filter(|session| session.text().is_some())
            .ok_or(AppRootError::MissingPanel)?;
        let syntax = self.document_syntax(document_id, slterm_document::LanguageId::Markdown)?;
        let view_key = target.view.clone();
        let view_states = self.side_view_persistence.editor_view_states();
        let render_services = self.markdown_render_services.clone();
        let resource_grants = self.document_grants(document_id);
        let root = cx.entity().downgrade();
        let editor = cx.new(|cx| {
            MarkdownView::new(
                &session,
                Box::new(move |request, origin, app| {
                    let root = root
                        .upgrade()
                        .ok_or(EditTransactionError::DocumentNotFound(document_id))?;
                    root.update(app, |root, cx| {
                        root.apply_document_edit(document_id, origin, request, cx)
                    })
                }),
                syntax,
                render_services,
                resource_grants,
                crate::app_shell::text_view::DocumentViewStateBinding::new(view_key, view_states),
                cx,
            )
        });
        let link_project = target.project_id;
        let save_subscription = cx.subscribe_in(
            &editor,
            window,
            move |root, _, event: &MarkdownViewEvent, window, cx| match event {
                MarkdownViewEvent::Save => root.save_document_explicit(document_id, window, cx),
                MarkdownViewEvent::SaveAs => root.start_save_document_as(document_id, window, cx),
                MarkdownViewEvent::OpenLink(link) => {
                    root.open_markdown_link(document_id, link_project, link.clone(), window, cx);
                }
            },
        );
        let focus_handle = editor.read(cx).focus_handle(cx);
        Ok((
            PanelContent::Markdown(MarkdownContent::new(editor, save_subscription)),
            focus_handle,
        ))
    }

    fn install_markdown_panel(
        &mut self,
        target: DocumentPanelTarget,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let built = self.build_markdown_content(&target, document_id, window, cx)?;
        self.install_panel(target, window, cx, move |_, _| built)
    }

    pub(super) fn build_paged_content(
        &mut self,
        target: &DocumentPanelTarget,
        document_id: slterm_document::DocumentId,
        reader: crate::app_shell::paged_document::BoundPageReader,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .ok_or(AppRootError::MissingPanel)?;
        let request = self
            .documents
            .text_request(document_id, 9)
            .map_err(|_| AppRootError::MissingPanel)?;
        let cache = self.page_cache.clone();
        let view_key = target.view.clone();
        let view_states = self.side_view_persistence.editor_view_states();
        let build = move |_: &mut Window, cx: &mut Context<'_, Self>| {
            let paged = cx.new(|cx| {
                PagedTextView::new(&session, cache, reader, request, view_key, view_states, cx)
            });
            let focus_handle = paged.read(cx).focus_handle(cx);
            (PanelContent::Paged(paged), focus_handle)
        };
        Ok(build(window, cx))
    }

    fn install_paged_panel(
        &mut self,
        target: DocumentPanelTarget,
        document_id: slterm_document::DocumentId,
        reader: crate::app_shell::paged_document::BoundPageReader,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let built = self.build_paged_content(&target, document_id, reader, window, cx)?;
        self.install_panel(target, window, cx, move |_, _| built)
    }

    /// 外部重载的正文形态变化复用同一内容构造器，不新建布局或 Panel 身份。
    pub(super) fn build_external_content(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: DocumentId,
        paged: Option<&Arc<crate::app_shell::paged_document::PagedDocument>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(PanelContent, FocusHandle), AppRootError> {
        let target = DocumentPanelTarget {
            project_id,
            view,
            focus: false,
            activate_project: false,
        };
        if matches!(target.view, ViewKey::Diff { .. }) {
            self.build_diff_content(&target, document_id, None, window, cx)
        } else if self
            .documents
            .session(document_id)
            .is_some_and(|session| session.paged().is_some())
        {
            let reader = paged.ok_or(AppRootError::MissingPanel)?.page_reader();
            self.build_paged_content(&target, document_id, reader, window, cx)
        } else if matches!(target.view, ViewKey::Markdown { .. }) {
            self.build_markdown_content(&target, document_id, window, cx)
        } else {
            self.build_source_content(&target, document_id, window, cx)
        }
    }

    /// 用真实正文视图替换恢复占位：复用同一 PanelId／ViewKey 与内容构造器。
    pub(super) fn replace_recovery_panel(
        &mut self,
        project_id: ProjectId,
        panel_id: PanelId,
        view: ViewKey,
        paged: Option<std::sync::Arc<crate::app_shell::paged_document::PagedDocument>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let document_id = view_document_id(&view).ok_or(AppRootError::MissingPanel)?;
        let (content, focus) =
            self.build_recovery_content(project_id, view, document_id, paged.as_ref(), window, cx)?;
        let parent = self.project_focus_token(project_id, cx)?;
        let registration = self.focus_manager.register(
            &focus,
            parent,
            Some(project_id),
            self.snapshot.registry().active() == Some(project_id),
        )?;
        self.commit_recovery_content(project_id, panel_id, content, registration, cx)
    }

    pub(super) fn focus_panel_for_open(
        &mut self,
        project_id: ProjectId,
        focus_token: FocusToken,
        activate_project: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if !activate_project {
            self.focus_manager.request_focus(focus_token, window, cx)?;
            return Ok(());
        }
        self.focus_manager
            .ensure_project_activation_allowed(project_id, focus_token)?;
        let previous_active = self.snapshot.registry().active();
        let previous_focus = window.focused(cx);
        self.sync_focus_visibility(Some(project_id), cx);
        let focused = self
            .focus_manager
            .present_nonmodal(focus_token)
            .and_then(|_| {
                self.focus_manager
                    .activate_project(project_id, focus_token, window, cx)
            })
            .and_then(|_| self.focus_manager.request_focus(focus_token, window, cx));
        if let Err(error) = focused {
            self.restore_focus_after_failed_activation(previous_active, previous_focus, window, cx);
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn install_panel(
        &mut self,
        target: DocumentPanelTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        build: impl FnOnce(&mut Window, &mut Context<'_, Self>) -> (PanelContent, FocusHandle),
    ) -> Result<PanelId, AppRootError> {
        let DocumentPanelTarget {
            project_id,
            view,
            focus,
            activate_project,
        } = target;
        let project = self
            .projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let panel_id = self.panel_ids.allocate()?;
        let parent = self.project_focus_token(project_id, cx)?;
        let (content, focus_handle) = build(window, cx);
        let visible = !activate_project && self.snapshot.registry().active() == Some(project_id);
        let focus_registration =
            self.focus_manager
                .register(&focus_handle, parent, Some(project_id), visible)?;
        if focus
            && let Err(error) = self.focus_panel_for_open(
                project_id,
                focus_registration.token(),
                activate_project,
                window,
                cx,
            )
        {
            let _ = self.focus_manager.unregister(focus_registration.token());
            return Err(error);
        }
        let is_editor = matches!(&view, ViewKey::Editor { .. });
        project.update(cx, |project, _| {
            project.panels.insert(
                panel_id,
                PanelHost {
                    id: panel_id,
                    view_key: view,
                    content,
                },
            );
        });
        self.panel_focus.insert(panel_id, focus_registration);
        if is_editor {
            self.schedule_editor_git(panel_id, true, cx);
        }
        Ok(panel_id)
    }

    fn apply_document_edit(
        &mut self,
        document_id: DocumentId,
        origin: EntityId,
        request: DocumentEditRequest,
        cx: &mut Context<'_, Self>,
    ) -> Result<DocumentEditResponse, EditTransactionError> {
        // 强制退出进行中冻结普通编辑；正常关闭保存期的新编辑由代次复核触发重收集。
        if self.force_exit_prompt != super::close_failure::ForceExitPrompt::Normal
            || self.document_edit_frozen_by_close(document_id)
        {
            return Err(EditTransactionError::ReadOnly);
        }
        let before = self
            .documents
            .session(document_id)
            .and_then(|session| session.text().cloned());
        let outcome = match &request {
            DocumentEditRequest::Edit(transaction, state) => {
                self.documents
                    .apply(transaction.clone(), *state, Instant::now())?
            }
            DocumentEditRequest::Travel { redo } => {
                if *redo {
                    self.documents.redo(document_id)?
                } else {
                    self.documents.undo(document_id)?
                }
            }
        };
        let session = self
            .documents
            .session(document_id)
            .cloned()
            .ok_or(EditTransactionError::DocumentNotFound(document_id))?;
        let response = DocumentEditResponse {
            snapshot: DocumentTextSnapshot::from_session(&session),
            outcome,
        };
        if outcome == EditApplyOutcome::Applied {
            self.document_autosave.on_edit(document_id, Instant::now());
            // 非当前语言的缓存同样跟进正文，切回时不得发布旧 revision。
            let after = session.text().expect("普通编辑只接受 Rope").clone();
            let revision = session.text_revision();
            for ((actual, _), syntax) in &self.document_syntax {
                if *actual != document_id {
                    continue;
                }
                match &request {
                    DocumentEditRequest::Edit(transaction, _) => {
                        if let Some(before) = &before {
                            syntax
                                .borrow_mut()
                                .edit(before, after.clone(), revision, transaction);
                        }
                    }
                    DocumentEditRequest::Travel { .. } => {
                        syntax.borrow_mut().rebuild(after.clone(), revision);
                    }
                }
            }
            let visible_derived = self.visible_document_derived_views.clone();
            let views = self
                .projects
                .values()
                .flat_map(|project| {
                    project
                        .read(cx)
                        .panels
                        .values()
                        .filter_map(|panel| {
                            let matches_document = matches!(&panel.view_key, ViewKey::Editor { document_id: actual, .. } | ViewKey::Markdown { document_id: actual, .. } | ViewKey::Diff { document_id: actual, .. } if *actual == document_id);
                            if !matches_document {
                                return None;
                            }
                            match &panel.content {
                                PanelContent::Editor(editor)
                                    if editor.view.entity_id() != origin =>
                                {
                                    Some(DocumentEditPanel::Editor(editor.view.clone()))
                                }
                                // 隐藏的 Markdown／Diff 不消费共享编辑；可见转换时统一刷新。
                                PanelContent::Markdown(markdown)
                                    if visible_derived.contains(&panel.view_key) =>
                                {
                                    Some(DocumentEditPanel::Markdown(markdown.view.clone()))
                                }
                                PanelContent::Diff(diff)
                                    if visible_derived.contains(&panel.view_key) =>
                                {
                                    Some(DocumentEditPanel::Diff(diff.clone()))
                                }
                                _ => None,
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            for view in views {
                match view {
                    DocumentEditPanel::Editor(view) => {
                        view.update(cx, |view, cx| match &request {
                            DocumentEditRequest::Edit(transaction, _) => {
                                view.apply_edit_snapshot(&session, transaction, cx);
                            }
                            DocumentEditRequest::Travel { .. } => view.apply_snapshot(&session, cx),
                        });
                    }
                    DocumentEditPanel::Markdown(view) => {
                        view.update(cx, |view, cx| match &request {
                            DocumentEditRequest::Edit(transaction, _) => {
                                view.apply_edit_snapshot(&session, transaction, origin, cx);
                            }
                            DocumentEditRequest::Travel { .. } => view.apply_snapshot(&session, cx),
                        });
                    }
                    DocumentEditPanel::Diff(view) => {
                        view.update(cx, |view, cx| match &request {
                            DocumentEditRequest::Edit(transaction, _) => {
                                view.apply_shared_edit(&session, transaction, origin, cx);
                            }
                            DocumentEditRequest::Travel { .. } => {
                                view.apply_shared_snapshot(&session, origin, cx)
                            }
                        });
                    }
                }
            }
        }
        if outcome == EditApplyOutcome::Applied {
            // 脏正文进入崩溃快照队列；撤销回干净基线会排入删除。
            self.sync_document_snapshot(&session);
        }
        self.refresh_editor_git_for_document(document_id, false, cx);
        Ok(response)
    }

    /// 当前可见的 Markdown／Diff 派生视图：活跃项目内每个组的 active 视图。
    fn visible_document_derived_view_keys(&self) -> Vec<ViewKey> {
        Self::visible_document_derived_view_keys_in(&self.snapshot)
    }

    /// 快照内的可见派生视图键；构造期与运行期共用同一判定。
    pub(super) fn visible_document_derived_view_keys_in(
        snapshot: &slterm_workspace::ProjectSnapshot,
    ) -> Vec<ViewKey> {
        let mut keys = Vec::new();
        let Some(active) = snapshot.registry().active() else {
            return keys;
        };
        let Some(project) = snapshot.registry().project(active) else {
            return keys;
        };
        let layout = project.layout();
        for group_id in layout.group_ids() {
            let Some(view_key) = layout
                .group(group_id)
                .map(slterm_workspace::PanelGroup::active)
            else {
                continue;
            };
            if matches!(view_key, ViewKey::Markdown { .. } | ViewKey::Diff { .. })
                && !keys.contains(view_key)
            {
                keys.push(view_key.clone());
            }
        }
        keys
    }

    fn document_derived_entity(&self, key: &ViewKey, cx: &App) -> Option<DocumentDerivedEntity> {
        for project in self.projects.values() {
            let project = project.read(cx);
            for panel in project.panels.values() {
                if &panel.view_key != key {
                    continue;
                }
                match &panel.content {
                    PanelContent::Markdown(markdown) => {
                        return Some(DocumentDerivedEntity::Markdown(markdown.view.clone()));
                    }
                    PanelContent::Diff(diff) => {
                        return Some(DocumentDerivedEntity::Diff(diff.clone()));
                    }
                    _ => return None,
                }
            }
        }
        None
    }

    /// 可见性转换：隐藏时取消在途重算，重新可见只投递一次最新正文。
    pub(super) fn reconcile_document_derived_views(&mut self, cx: &mut App) {
        let desired = self.visible_document_derived_view_keys();
        let shown = desired
            .iter()
            .filter(|key| !self.visible_document_derived_views.contains(key))
            .cloned()
            .collect::<Vec<_>>();
        let hidden = self
            .visible_document_derived_views
            .iter()
            .filter(|key| !desired.contains(key))
            .cloned()
            .collect::<Vec<_>>();
        self.visible_document_derived_views = desired;
        for key in hidden {
            if let Some(entity) = self.document_derived_entity(&key, cx) {
                match entity {
                    DocumentDerivedEntity::Markdown(view) => {
                        view.update(cx, |view, _| view.cancel_pending());
                    }
                    DocumentDerivedEntity::Diff(view) => {
                        view.update(cx, |view, _| view.cancel_pending());
                    }
                }
            }
        }
        for key in shown {
            let Some(document_id) = super::documents::view_document_id(&key) else {
                continue;
            };
            let Some(session) = self.documents.session(document_id).cloned() else {
                continue;
            };
            if let Some(entity) = self.document_derived_entity(&key, cx) {
                match entity {
                    DocumentDerivedEntity::Markdown(view) => {
                        view.update(cx, |view, cx| view.apply_snapshot(&session, cx));
                    }
                    DocumentDerivedEntity::Diff(view) => {
                        view.update(cx, |view, cx| view.refresh_shared(&session, cx));
                    }
                }
            }
        }
    }

    /// 共享编辑只向可见派生视图广播；隐藏面板由可见转换统一刷新。
    fn document_derived_view_visible(&self, key: &ViewKey) -> bool {
        self.visible_document_derived_views.contains(key)
    }

    /// HTML 系统打开只读取当前磁盘位置，不触发保存；平台调用留在后台任务。
    fn open_document_in_system(&mut self, document_id: DocumentId, cx: &mut Context<'_, Self>) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(path) = self
            .documents
            .session(document_id)
            .map(|session| session.location().canonical_path().clone())
        else {
            return;
        };
        let task_id = TaskId::DocumentSystemOpen(document_id);
        if self.tasks.is_registered(task_id) {
            return;
        }
        let opener = self.system_open.clone();
        let executor = cx.background_executor().clone();
        let registration = self
            .tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let open = executor.spawn(async move { opener(path) });
                cx.spawn(async move |this, cx| {
                    open.await;
                    let _ = this.update(cx, |root, _| root.tasks.complete(task_id));
                })
            });
        if registration.is_err() {
            log::debug!("document system open already scheduled");
        }
    }

    pub(super) fn poll_document_autosave(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_document_autosave_enabled(cx);
        let ready = self.document_autosave.tick(&self.documents, Instant::now());
        for document_id in ready {
            if self.document_autosave_blocked(document_id) {
                continue;
            }
            self.save_document(document_id, cx);
        }
    }

    pub(super) fn sync_document_autosave_enabled(&mut self, cx: &App) {
        if let Some(settings) = cx.try_global::<crate::app_shell::config::Settings>() {
            self.document_autosave
                .set_enabled(settings.document_autosave);
        }
    }

    /// AgentRoot 覆盖路径的保存写审计；事件只含 operation/path/source/result。
    pub(super) fn audit_agent_root_document_save_at(
        &self,
        location: &CanonicalPath,
        result: crate::audit::AuditResult,
    ) {
        if self.agent_root_grants_for_path(location).is_empty() {
            return;
        }
        crate::audit::record(
            crate::audit::AuditEvent::new("agent_root_document_save", "document_save", result)
                .with_path(location.as_path()),
        );
    }

    /// AgentRoot 覆盖文档的保存写审计；路径取当前绑定位置。
    fn audit_agent_root_document_save(
        &self,
        document_id: DocumentId,
        result: crate::audit::AuditResult,
    ) {
        let Some(location) = self
            .documents
            .session(document_id)
            .map(|session| session.location().canonical_path().clone())
        else {
            return;
        };
        self.audit_agent_root_document_save_at(&location, result);
    }

    pub(super) fn save_document(&mut self, document_id: DocumentId, cx: &mut Context<'_, Self>) {
        if self.document_autosave_blocked(document_id) {
            return;
        }
        self.save_document_with_mode(document_id, DocumentSaveMode::Conditional, None, cx);
    }

    /// 用户显式保存（Ctrl+S）：磁盘冲突时打开唯一决定面，而不是只提示失败。
    pub(super) fn save_document_explicit(
        &mut self,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let window_handle = window.window_handle();
        self.save_document_with_mode(
            document_id,
            DocumentSaveMode::Conditional,
            Some(window_handle),
            cx,
        );
    }

    pub(super) fn save_document_with_mode(
        &mut self,
        document_id: DocumentId,
        mode: DocumentSaveMode,
        conflict_window: Option<gpui::AnyWindowHandle>,
        cx: &mut Context<'_, Self>,
    ) {
        let force_exit_saving =
            self.force_exit_prompt == super::close_failure::ForceExitPrompt::Saving;
        if self.close_completed
            || (!force_exit_saving && (self.close_in_progress || self.application_close.is_some()))
        {
            self.continue_commit_write_after_save(document_id, false, cx);
            return;
        }
        let task_id = TaskId::DocumentSave(document_id);
        if self.tasks.is_registered(task_id)
            || self
                .tasks
                .is_registered(TaskId::DocumentExternal(document_id))
            || self.pending_document_relocations.contains_key(&document_id)
        {
            // 排队重试沿用本次模式与冲突决定面窗口。
            if mode == DocumentSaveMode::Conditional {
                self.pending_document_saves.insert(document_id);
            }
            return;
        }
        self.pending_document_saves.remove(&document_id);
        if self
            .documents
            .session(document_id)
            .is_none_or(|session| !session.is_dirty())
        {
            self.continue_commit_write_after_save(document_id, true, cx);
            return;
        }
        let grants = self.document_grants(document_id);
        let current_generation = self.current_authorization_generation();
        let request = match self.documents.begin_save(document_id, current_generation) {
            Ok(request) => request,
            Err(error) => {
                log::warn!("Document 保存请求未建立: {error}");
                super::events::notify_document_save_state(error, cx);
                self.continue_commit_write_after_save(document_id, false, cx);
                return;
            }
        };
        let save_generation = request.save_generation();
        let attempted_revision = request.mutation_generation();
        let executor = cx.background_executor().clone();
        let explicit = conflict_window.is_some();
        if let Err(error) = self
            .tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let background = executor.spawn(async move {
                    let current = crate::app_shell::authorization::current_generation();
                    let service = crate::app_shell::documents::DocumentSaveService::default();
                    match mode {
                        DocumentSaveMode::Conditional => service.save(request, &grants, current),
                        DocumentSaveMode::Overwrite => {
                            service.save_overwrite(request, &grants, current)
                        }
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = background.await;
                    let mut conflict_required = false;
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task_id);
                        match result {
                            Ok(receipt) => {
                                if let Err(error) = root.documents.complete_save(receipt) {
                                    root.audit_agent_root_document_save(
                                        document_id,
                                        crate::audit::AuditResult::Error,
                                    );
                                    log::warn!("Document 保存回执未采纳: {error}");
                                    let _ = root.documents.fail_save(document_id, save_generation);
                                    root.document_autosave.save_failed(
                                        &root.documents,
                                        document_id,
                                        attempted_revision,
                                    );
                                    super::events::notify_document_save_state(error, cx);
                                    root.continue_commit_write_after_save(document_id, false, cx);
                                } else {
                                    root.audit_agent_root_document_save(
                                        document_id,
                                        crate::audit::AuditResult::Ok,
                                    );
                                    // 保存清脏后冗余快照排入删除；失败路径保留现场。
                                    root.reconcile_saved_document(document_id);
                                    if !root.pending_document_saves.contains(&document_id) {
                                        // 仍有排队保存时不提前回执，由后续保存尝试落定。
                                        root.continue_commit_write_after_save(
                                            document_id,
                                            true,
                                            cx,
                                        );
                                    }
                                }
                            }
                            Err(error) => {
                                root.audit_agent_root_document_save(
                                    document_id,
                                    crate::audit::AuditResult::Error,
                                );
                                if let Err(error) =
                                    root.documents.fail_save(document_id, save_generation)
                                {
                                    log::warn!("Document 保存失败闸门未释放: {error}");
                                }
                                root.document_autosave.save_failed(
                                    &root.documents,
                                    document_id,
                                    attempted_revision,
                                );
                                log::warn!("Document 保存失败: {error}");
                                super::events::notify_document_save_error(&error, cx);
                                conflict_required = explicit
                                    && mode == DocumentSaveMode::Conditional
                                    && matches!(error, crate::text_document::SaveError::Changed);
                                root.continue_commit_write_after_save(document_id, false, cx);
                            }
                        }
                        if root.pending_document_saves.remove(&document_id) {
                            root.save_document_with_mode(document_id, mode, conflict_window, cx);
                        }
                        root.resume_blocked_batch_saves(cx);
                        root.resume_pending_application_close(cx);
                        cx.notify();
                    });
                    if conflict_required && let Some(window_handle) = conflict_window {
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |root, cx| {
                                if let Err(error) = root.open_save_conflict(document_id, window, cx)
                                {
                                    log::warn!("保存冲突决定面打开失败: {error:?}");
                                }
                            });
                        });
                    }
                })
            })
        {
            let _ = self.documents.fail_save(document_id, save_generation);
            self.document_autosave
                .save_failed(&self.documents, document_id, attempted_revision);
            log::warn!("Document 保存任务未登记: {error:?}");
            // 任务未登记时没有后续回执，直接取消等待中的 Git 写。
            self.abort_commit_write_after_save(document_id);
        }
    }

    /// 行尾切换写入共享 Document；保存时统一为所选行尾。
    pub(super) fn toggle_document_line_ending(
        &mut self,
        document_id: DocumentId,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() || self.document_edit_frozen_by_close(document_id) {
            return;
        }
        let Some(next) = self.documents.session(document_id).map(|session| {
            match session.encoding().line_ending {
                slterm_document::LineEnding::Lf => slterm_document::LineEnding::Crlf,
                slterm_document::LineEnding::Crlf => slterm_document::LineEnding::Lf,
            }
        }) else {
            return;
        };
        if let Err(error) = self.documents.set_line_ending(document_id, next) {
            log::warn!("行尾切换未生效: {error}");
            return;
        }
        self.document_autosave.on_edit(document_id, Instant::now());
        if let Some(session) = self.documents.session(document_id) {
            self.sync_document_snapshot(session);
        }
        self.broadcast_document_metadata(document_id, cx);
    }

    /// 手动只读是瞬态；开启只允许干净可编辑正文。
    pub(super) fn toggle_document_manual_read_only(
        &mut self,
        document_id: DocumentId,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(enable) = self
            .documents
            .session(document_id)
            .map(|session| !session.is_manually_read_only())
        else {
            return;
        };
        if let Err(error) = self.documents.set_manual_read_only(document_id, enable) {
            log::warn!("手动只读切换未生效: {error}");
            return;
        }
        self.broadcast_document_metadata(document_id, cx);
    }

    /// 元数据变更广播到全部引用视图，不重建正文或 Document。
    pub(super) fn broadcast_document_metadata(
        &mut self,
        document_id: DocumentId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(session) = self.documents.session(document_id).cloned() else {
            return;
        };
        let mut editors = Vec::new();
        let mut markdowns = Vec::new();
        let mut diffs = Vec::new();
        for project in self.projects.values() {
            for panel in project.read(cx).panels.values() {
                let matches_document = matches!(
                    &panel.view_key,
                    ViewKey::Editor { document_id: actual, .. }
                        | ViewKey::Markdown { document_id: actual, .. }
                        | ViewKey::Diff { document_id: actual, .. }
                        if *actual == document_id
                );
                if !matches_document {
                    continue;
                }
                match &panel.content {
                    PanelContent::Editor(editor) => editors.push(editor.view.clone()),
                    PanelContent::Markdown(markdown) => markdowns.push(markdown.view.clone()),
                    PanelContent::Diff(diff) => diffs.push(diff.clone()),
                    _ => {}
                }
            }
        }
        for editor in editors {
            editor.update(cx, |view, cx| view.apply_document_metadata(&session, cx));
        }
        for markdown in markdowns {
            markdown.update(cx, |view, cx| view.apply_document_metadata(&session, cx));
        }
        for diff in diffs {
            diff.update(cx, |view, cx| view.apply_document_metadata(&session, cx));
        }
        cx.notify();
    }

    pub(super) fn restore_document_panel(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: slterm_document::DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        self.apply_document_capability_read_only(document_id);
        let target = DocumentPanelTarget {
            project_id,
            view,
            focus: false,
            activate_project: false,
        };
        if matches!(&target.view, ViewKey::Markdown { .. }) {
            self.install_markdown_panel(target, document_id, window, cx)
        } else {
            self.install_source_panel(target, document_id, window, cx)
        }
    }

    pub(super) fn restore_recovery_panel(
        &mut self,
        project_id: ProjectId,
        view: ViewKey,
        document_id: DocumentId,
        kind: super::document_recovery::DocumentRecoveryKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<PanelId, AppRootError> {
        let project = self
            .projects
            .get(&project_id)
            .cloned()
            .ok_or(ProjectRegistryError::ProjectNotFound)?;
        let panel_id = self.panel_ids.allocate()?;
        let parent = self.project_focus_token(project_id, cx)?;
        let recovery = cx.new(|cx| super::document_recovery::DocumentRecoveryView::new(kind, cx));
        let event_view = view.clone();
        let subscription = cx.subscribe_in(&recovery, window, move |root, _, event, window, cx| {
            if matches!(
                event,
                super::document_recovery::DocumentRecoveryEvent::Reauthorize
            ) {
                root.start_document_reauthorization(
                    project_id,
                    event_view.clone(),
                    document_id,
                    window,
                    cx,
                );
            }
        });
        let visible = self.snapshot.registry().active() == Some(project_id);
        let focus = self.focus_manager.register(
            &recovery.read(cx).focus_handle,
            parent,
            Some(project_id),
            visible,
        )?;
        project.update(cx, |project, _| {
            project.panels.insert(
                panel_id,
                PanelHost {
                    id: panel_id,
                    view_key: view,
                    content: PanelContent::Recovery(recovery),
                },
            );
        });
        self.panel_focus.insert(panel_id, focus);
        self.panel_subscriptions.insert(panel_id, subscription);
        Ok(panel_id)
    }

    /// 另存为成功：同步重绑唯一快照位置、登记精确单文件运行期写授权并更新视图。
    pub(super) fn finish_save_as_location(
        &mut self,
        document_id: DocumentId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(location) = self
            .documents
            .session(document_id)
            .map(|session| session.location().clone())
        else {
            return;
        };
        let candidate = match self
            .snapshot
            .with_relocated_document(document_id, location.clone())
        {
            Ok(candidate) => Some(candidate),
            Err(error) => {
                log::warn!("另存为后的项目快照重绑失败: {error}");
                None
            }
        };
        self.document_runtime_write_grants.insert(
            document_id,
            PathGrant::save_as_target(location.canonical_path().clone()),
        );
        self.apply_document_capability_read_only(document_id);
        if let Err(error) = self.apply_document_location_to_views(
            document_id,
            slterm_document::ExternalApplyOutcome::Relocated,
            None,
            window,
            cx,
        ) {
            log::warn!("另存为后的视图位置同步失败: {error:?}");
        }
        if let Some(candidate) = candidate {
            self.commit_project_snapshot(candidate, cx);
        } else {
            self.reconcile_fs_watch();
        }
    }

    pub(super) fn reconcile_document_registry(&mut self, cx: &mut App) {
        let referenced = self
            .snapshot
            .documents()
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>();
        for project in self.projects.values() {
            project.update(cx, |project, cx| {
                for panel in project.panels.values() {
                    let document_id = match &panel.view_key {
                        ViewKey::Editor { document_id, .. }
                        | ViewKey::Markdown { document_id, .. }
                        | ViewKey::Diff { document_id, .. } => *document_id,
                        _ => continue,
                    };
                    if !referenced.contains(&document_id)
                        && let PanelContent::Paged(view) = &panel.content
                    {
                        view.update(cx, |view, _| view.close());
                    }
                }
            });
        }
        self.documents.retain(|id| referenced.contains(&id));
        self.document_session_read_grants
            .retain(|id, _| referenced.contains(id));
        self.document_runtime_write_grants
            .retain(|id, _| referenced.contains(id));
        self.paged_documents.retain(|id, _| {
            if referenced.contains(id) {
                true
            } else {
                self.page_cache.borrow_mut().remove_document(*id);
                false
            }
        });
        self.document_syntax
            .retain(|(id, _), _| referenced.contains(id));
        self.pending_document_saves
            .retain(|id| referenced.contains(id));
        self.pending_document_relocations
            .retain(|id, _| referenced.contains(id));
        self.pending_document_refreshes
            .retain(|id| referenced.contains(id));
        let cancelled = self
            .active_document_relocations
            .keys()
            .copied()
            .filter(|id| !referenced.contains(id))
            .collect::<Vec<_>>();
        for id in cancelled {
            self.tasks.cancel(TaskId::DocumentExternal(id));
        }
        self.active_document_relocations
            .retain(|id, _| referenced.contains(id));
        self.last_document_relocation_targets
            .retain(|id, _| referenced.contains(id));
        self.document_relocation_aliases
            .retain(|_, id| referenced.contains(id));
        self.reconcile_fs_watch();
    }
}
