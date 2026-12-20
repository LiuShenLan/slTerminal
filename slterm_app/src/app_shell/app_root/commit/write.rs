//! Commit 破坏性写的确认后执行体：脏正文守卫、后台写盘与失败反馈。

use super::*;

impl AppRoot {
    /// 已确认的 Git 写复用既有后台执行体；状态与授权在后台重新复核。
    pub(super) fn dispatch_commit_write(
        &mut self,
        action: CommitWriteAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            CommitWriteAction::Rollback {
                project_id,
                root,
                row,
                kind,
            } => self.start_commit_rollback(project_id, root, row, kind, window, cx),
            CommitWriteAction::Delete {
                project_id,
                root,
                row,
                permanent,
            } => self.start_commit_delete(project_id, root, row, permanent, window, cx),
        }
    }

    /// 删除先过脏 Document 守卫；staged added 先取消暂存，再回收站或永久删除。
    fn start_commit_delete(
        &mut self,
        project_id: ProjectId,
        root: CanonicalPath,
        row: CommitRow,
        permanent: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tasks.is_registered(TaskId::CommitDelete) {
            return;
        }
        if self.snapshot.registry().active() != Some(project_id) {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        }
        // 写能力只来自项目根；仓库根兄弟位置仅可读。
        let Some(project_root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().clone())
        else {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        };
        if !row.write_allowed || !row.path.as_path().starts_with(project_root.as_path()) {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        }
        // 删除/回滚已由确认面取得脏 Document 的显式处置，这里不再静默跳过。
        let service = std::sync::Arc::clone(&self.file_operations);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let repo_root = root.clone();
        let write_root = project_root.clone();
        let repo_relative = row.repo_relative.clone();
        let target_for_finish = row.path.clone();
        let kind = if row.index == 'A' {
            super::super::git_changes::DeleteChangeKind::StagedAdded
        } else {
            super::super::git_changes::DeleteChangeKind::Untracked
        };
        let authorization_generation = crate::app_shell::authorization::current_generation();
        self.tasks
            .register_with(TaskId::CommitDelete, CancellationToken::new(), move || {
                let deleting = executor.spawn(async move {
                    // 唯一执行体：写前重检、取消暂存与回收站/永久删除都在同一处。
                    super::super::git_changes::delete_change(
                        &crate::git::GitFacade::default(),
                        &repo_root,
                        &write_root,
                        project_id,
                        &service,
                        &repo_relative,
                        kind,
                        permanent,
                        "commit",
                        authorization_generation,
                    )
                });
                cx.spawn(async move |this, cx| {
                    let result = deleting.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.finish_commit_delete(
                                target_for_finish,
                                permanent,
                                result,
                                window,
                                cx,
                            )
                        });
                    });
                })
            })
            .expect("CommitDelete 单任务登记必须唯一");
    }

    fn finish_commit_delete(
        &mut self,
        path: CanonicalPath,
        permanent: bool,
        result: Result<(), super::super::git_changes::GitChangeError>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::CommitDelete);
        let retry_permanent = offers_permanent_retry(&result, permanent);
        if result.is_err() && !retry_permanent {
            super::super::events::notify_commit_action_failed(cx);
        }
        let target = self
            .side_views
            .instance(slterm_workspace::SideViewId::Commit)
            .cloned();
        if let Some(target) = target {
            target.update(cx, |view, cx| {
                view.commit_set_pending_permanent(retry_permanent.then(|| path.clone()), cx);
            });
        }
        // 无论成功或失败都刷新真实现状；失败保留原行以支持显式永久确认。
        if let Some(project) = self.snapshot.registry().active() {
            let root = self
                .snapshot
                .registry()
                .project(project)
                .map(|project| project.root().clone());
            if let Some(root) = root {
                let generation = self
                    .side_views
                    .instance(slterm_workspace::SideViewId::Commit)
                    .and_then(|instance| instance.read(cx).commit_generation_for_refresh());
                if let Some(generation) = generation {
                    let _ = window;
                    self.git.invalidate();
                    self.handle_commit_intent(
                        CommitIntent::LoadStatus {
                            project_id: project,
                            root,
                            generation,
                        },
                        window,
                        cx,
                    );
                }
            }
        }
    }

    /// 回滚前先过脏 Document 守卫，再后台重检状态并只从索引恢复工作区。
    fn start_commit_rollback(
        &mut self,
        project_id: ProjectId,
        root: CanonicalPath,
        row: CommitRow,
        kind: RollbackKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tasks.is_registered(TaskId::CommitRollback) {
            return;
        }
        if self.snapshot.registry().active() != Some(project_id) {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        }
        // 写能力只来自项目根；仓库根兄弟位置仅可读，不得借此扩大写授权。
        let Some(project_root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().clone())
        else {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        };
        if !row.write_allowed || !row.path.as_path().starts_with(project_root.as_path()) {
            super::super::events::notify_action_unavailable(
                crate::i18n::Message::CommitWriteOutsideProject,
                cx,
            );
            return;
        }
        // 删除/回滚已由确认面取得脏 Document 的显式处置，这里不再静默跳过。
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let repo_root = root.clone();
        let project_root = project_root.clone();
        let repo_relative = row.repo_relative.clone();
        let service = std::sync::Arc::clone(&self.file_operations);
        let kind = match kind {
            RollbackKind::Modified => super::super::git_changes::UnstagedChangeKind::Modified,
            RollbackKind::Deleted => super::super::git_changes::UnstagedChangeKind::Deleted,
        };
        let authorization_generation = crate::app_shell::authorization::current_generation();
        self.tasks
            .register_with(
                TaskId::CommitRollback,
                CancellationToken::new(),
                move || {
                    let rolling_back = executor.spawn(async move {
                        // 唯一执行体：写前重检、镜像清理与写盘都在同一处。
                        super::super::git_changes::rollback_unstaged(
                            &crate::git::GitFacade::default(),
                            &repo_root,
                            &project_root,
                            project_id,
                            &service,
                            &repo_relative,
                            kind,
                            "commit",
                            authorization_generation,
                        )
                    });
                    cx.spawn(async move |this, cx| {
                        let result = rolling_back.await;
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |root, cx| {
                                root.finish_commit_rollback(project_id, result, window, cx)
                            });
                        });
                    })
                },
            )
            .expect("CommitRollback 单任务登记必须唯一");
    }

    fn finish_commit_rollback(
        &mut self,
        project_id: ProjectId,
        result: Result<(), super::super::git_changes::GitChangeError>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::CommitRollback);
        let _ = project_id;
        if result.is_err() {
            super::super::events::notify_commit_action_failed(cx);
        }
        // 无论成功或失败都刷新真实现状；工作区重载由既有 watcher 外部变化链完成。
        if let Some(project) = self.snapshot.registry().active() {
            let root = self
                .snapshot
                .registry()
                .project(project)
                .map(|project| project.root().clone());
            if let Some(root) = root {
                let generation = self
                    .side_views
                    .instance(slterm_workspace::SideViewId::Commit)
                    .and_then(|instance| instance.read(cx).commit_generation_for_refresh());
                if let Some(generation) = generation {
                    let _ = window;
                    self.git.invalidate();
                    self.handle_commit_intent(
                        CommitIntent::LoadStatus {
                            project_id: project,
                            root,
                            generation,
                        },
                        window,
                        cx,
                    );
                }
            }
        }
    }
}
