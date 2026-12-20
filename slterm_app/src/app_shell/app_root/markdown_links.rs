//! Markdown 点击链接的后台分派与统一打开落点。

use gpui::{App, Context, Window};
use slterm_document::{DocumentId, MarkdownLink};

use super::AppRoot;
use super::events::notify_markdown_link_failure;
use super::panel_host::PanelContent;
use super::task_service::{CancellationToken, TaskId};
use crate::app_shell::markdown::link::{
    MarkdownLinkDispatcher, MarkdownLinkFailure, MarkdownLinkOutcome,
};

/// 链接来源面板的稳定身份；回执只按捕获的项目与目标组落点。
pub(super) struct MarkdownLinkSource {
    pub(super) document_id: DocumentId,
    pub(super) project_id: slterm_workspace::ProjectId,
    pub(super) target_group: Option<slterm_workspace::PanelGroupId>,
}

impl AppRoot {
    pub(super) fn open_markdown_link(
        &mut self,
        document_id: DocumentId,
        source_project_id: slterm_workspace::ProjectId,
        link: MarkdownLink,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(session) = self.documents.session(document_id) else {
            return;
        };
        let location = session.location().clone();
        let revision = session.text_revision();
        let grants = self.document_read_grants(document_id);
        let source_view = slterm_workspace::ViewKey::Markdown {
            project_id: source_project_id,
            document_id,
        };
        let target_group = self
            .snapshot
            .registry()
            .project(source_project_id)
            .and_then(|project| {
                project.layout().group_ids().into_iter().find(|group_id| {
                    project
                        .layout()
                        .group(*group_id)
                        .is_some_and(|group| group.views().contains(&source_view))
                })
            });
        let authorization_generation = crate::app_shell::authorization::current_generation();
        let task_id = TaskId::MarkdownLink(uuid::Uuid::now_v7());
        let dispatcher = MarkdownLinkDispatcher::default();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let registration = self
            .tasks
            .register_with(task_id, CancellationToken::new(), move || {
                let dispatch = executor.spawn(async move {
                    dispatcher.dispatch(&location, &link, &grants, authorization_generation)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = dispatch.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.tasks.complete(task_id);
                            match outcome {
                                Ok(MarkdownLinkOutcome::Anchor(target)) => {
                                    root.scroll_markdown_anchor(document_id, target, revision, cx);
                                }
                                Ok(MarkdownLinkOutcome::Local {
                                    document: resolved,
                                    fragment,
                                }) => {
                                    root.open_markdown_resolved(
                                        MarkdownLinkSource {
                                            document_id,
                                            project_id: source_project_id,
                                            target_group,
                                        },
                                        resolved,
                                        fragment,
                                        window,
                                        cx,
                                    );
                                }
                                Ok(MarkdownLinkOutcome::System) => {}
                                Ok(MarkdownLinkOutcome::Rejected(failure)) => {
                                    notify_markdown_link_failure(failure, cx);
                                }
                                Err(error) => {
                                    log::warn!("Markdown 链接分派失败: {error:?}");
                                    notify_markdown_link_failure(
                                        MarkdownLinkFailure::UnreadableTarget,
                                        cx,
                                    );
                                }
                            }
                        });
                    });
                })
            });
        if let Err(error) = registration {
            log::warn!("Markdown 链接任务未登记: {error:?}");
        }
    }

    fn markdown_views(
        &self,
        document_id: DocumentId,
        cx: &App,
    ) -> Vec<gpui::Entity<crate::app_shell::markdown::MarkdownView>> {
        self.projects
            .values()
            .flat_map(|project| {
                project
                    .read(cx)
                    .panels
                    .values()
                    .filter_map(|panel| match &panel.content {
                        PanelContent::Markdown(markdown)
                            if matches!(&panel.view_key, slterm_workspace::ViewKey::Markdown { document_id: id, .. } if *id == document_id) =>
                        {
                            Some(markdown.view.clone())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn scroll_markdown_anchor(
        &mut self,
        document_id: DocumentId,
        target: Option<slterm_document::BlockId>,
        revision: u64,
        cx: &mut Context<'_, Self>,
    ) {
        for view in self.markdown_views(document_id, cx) {
            view.update(cx, |view, cx| view.scroll_to_anchor(target, revision, cx));
        }
    }

    pub(super) fn scroll_markdown_fragment(
        &mut self,
        document_id: DocumentId,
        fragment: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(fragment) = fragment else {
            return;
        };
        let Some(revision) = self
            .documents
            .session(document_id)
            .map(|session| session.text_revision())
        else {
            return;
        };
        for view in self.markdown_views(document_id, cx) {
            view.update(cx, |view, cx| {
                view.scroll_to_fragment(fragment, revision, cx)
            });
        }
    }

    fn open_markdown_resolved(
        &mut self,
        source: MarkdownLinkSource,
        resolved: crate::app_shell::documents::ResolvedDocument,
        fragment: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let MarkdownLinkSource {
            document_id: source_document,
            project_id: source_project_id,
            target_group: captured_group,
        } = source;
        let Some(project) = self.snapshot.registry().project(source_project_id) else {
            notify_markdown_link_failure(MarkdownLinkFailure::UnreadableTarget, cx);
            return;
        };
        let target = captured_group
            .filter(|group_id| project.layout().group(*group_id).is_some())
            .or_else(|| self.focused_group(source_project_id, cx).ok().flatten());
        let activate_on_open = self.snapshot.registry().active() != Some(source_project_id);
        let path = resolved.location().canonical_path().clone();
        let request =
            match self.prepare_document_open(source_project_id, target, path, activate_on_open) {
                Ok(request) => request,
                Err(error) => {
                    log::warn!("Markdown 本地链接落点无效: {error:?} source={source_document:?}");
                    notify_markdown_link_failure(MarkdownLinkFailure::UnreadableTarget, cx);
                    return;
                }
            };
        self.queue_resolved_document_open(request, resolved, fragment, window, cx);
    }
}
