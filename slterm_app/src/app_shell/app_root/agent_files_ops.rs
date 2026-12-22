//! Agent 文件树操作：复用 `FileOperationService`、`PasteService`、授权代次与
//! AppRoot 意图链；所有阻塞 I/O 只在后台执行体运行。
//!
//! 树实体只产生已解析意图，菜单不构成授权；每次计划与执行都重新判定
//! Agent 根能力并读取最新授权代次。

use std::sync::Arc;

use gpui::{AnyElement, Context, Window};
use slterm_path::{CanonicalPath, PathGrant, PathOperation, PathPolicy, PathRequest};
use slterm_settings::AgentRootId;
use slterm_sidebar::{FileTreeRoot, PasteTarget};
use slterm_workspace::{NewTerminalSpec, PanelGroupId, SideViewId, TerminalId};

use super::AppRoot;
use super::agent_files::{AgentDeleteTarget, AgentFilesDeleteConfirm, AgentFilesIntent};
use super::explorer::{FileTreeDomain, operation_failure_message, push_parent_directory};
use super::task_service::TaskId;
use crate::app_shell::paste_service::PasteService;
use crate::i18n::Message;

/// 已预检、等待冲突决定的粘贴；与 Explorer 共用同一待决定事实。
pub(super) type AgentFilesPastePending = super::explorer::PastePending;

impl AppRoot {
    /// 唯一删除确认入口：只登记目标快照，授权与副作用在确认后重检。
    pub(super) fn request_agent_files_delete(
        &mut self,
        targets: Vec<AgentDeleteTarget>,
        cx: &mut Context<'_, Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        self.agent_files_delete_confirm = Some(AgentFilesDeleteConfirm {
            targets,
            focus_handle: cx.focus_handle(),
        });
        cx.notify();
    }

    /// Agent 树意图统一入口：菜单已做展示裁量，这里重新判定真实能力。
    pub(super) fn handle_agent_files_intent(
        &mut self,
        intent: AgentFilesIntent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match intent {
            AgentFilesIntent::CreateFile {
                root_id,
                directory,
                name,
            } => self.start_agent_files_create(root_id, directory, name, false, cx),
            AgentFilesIntent::CreateFolder {
                root_id,
                directory,
                name,
            } => self.start_agent_files_create(root_id, directory, name, true, cx),
            AgentFilesIntent::Rename { root_id, from, to } => {
                self.start_agent_files_rename(root_id, from, to, cx)
            }
            AgentFilesIntent::Delete { items } => self.start_agent_files_delete(items, cx),
            AgentFilesIntent::Paste { root_id, directory } => {
                self.start_agent_files_paste(root_id, directory, cx)
            }
            AgentFilesIntent::OpenTerminal { root_id, cwd } => {
                self.start_agent_files_terminal(root_id, cwd, window, cx)
            }
        }
    }

    /// 目标与父目录同时纳入授权：新建只要求目标根的 Write。
    fn agent_operation_grants(&self, paths: &[&CanonicalPath]) -> Vec<PathGrant> {
        let mut grants = Vec::new();
        for path in paths {
            for grant in self.agent_root_grants_for_path(path) {
                if !grants.contains(&grant) {
                    grants.push(grant);
                }
            }
        }
        grants
    }

    fn start_agent_files_create(
        &mut self,
        root_id: AgentRootId,
        directory: CanonicalPath,
        name: String,
        directory_entry: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let target = match CanonicalPath::new(directory.as_path().join(&name)) {
            Ok(target) => target,
            Err(_) => {
                self.notify_agent_files(Some(Message::SidebarAgentInvalidName), Vec::new(), cx);
                return;
            }
        };
        let grants = self.agent_operation_grants(&[&directory, &target]);
        if grants.is_empty() {
            self.notify_agent_files(Some(Message::SidebarAgentMenuWriteDenied), Vec::new(), cx);
            return;
        }
        let service = Arc::clone(&self.file_operations);
        let refresh = vec![directory.clone(), target.clone()];
        let audit_path = target.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let plan = if directory_entry {
                        service.plan_create_directory(
                            FileTreeRoot::Agent(root_id),
                            &target,
                            &grants,
                        )?
                    } else {
                        service.plan_create_file(FileTreeRoot::Agent(root_id), &target, &grants)?
                    };
                    service.execute(&plan, &grants)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(TaskId::AgentFilesOperation);
                record_agent_root_audit(
                    "agent_root_create",
                    if result.is_ok() {
                        crate::audit::AuditResult::Ok
                    } else {
                        crate::audit::AuditResult::Error
                    },
                    &audit_path,
                );
                let notice = result.err().map(|error| {
                    operation_failure_message(
                        crate::app_shell::file_operation_service::classify_operation_error(&error),
                        FileTreeDomain::AgentFiles,
                    )
                });
                root.notify_agent_files(notice, refresh, cx);
            });
        });
        if let Err(error) = self.tasks.register_new(TaskId::AgentFilesOperation, task) {
            log::warn!("Agent 文件操作任务注册失败: {error:?}");
        }
    }

    fn start_agent_files_rename(
        &mut self,
        root_id: AgentRootId,
        from: CanonicalPath,
        to: CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let grants = self.agent_operation_grants(&[&from, &to]);
        if grants.is_empty() {
            self.notify_agent_files(Some(Message::SidebarAgentMenuWriteDenied), Vec::new(), cx);
            return;
        }
        let service = Arc::clone(&self.file_operations);
        let mut refresh = vec![to.clone()];
        let audit_path = to.clone();
        for path in [&from, &to] {
            push_parent_directory(&mut refresh, path);
        }
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let plan =
                        service.plan_rename(FileTreeRoot::Agent(root_id), &from, &to, &grants)?;
                    service.execute(&plan, &grants)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(TaskId::AgentFilesOperation);
                record_agent_root_audit(
                    "agent_root_rename",
                    if result.is_ok() {
                        crate::audit::AuditResult::Ok
                    } else {
                        crate::audit::AuditResult::Error
                    },
                    &audit_path,
                );
                let notice = result.err().map(|error| {
                    operation_failure_message(
                        crate::app_shell::file_operation_service::classify_operation_error(&error),
                        FileTreeDomain::AgentFiles,
                    )
                });
                root.notify_agent_files(notice, refresh, cx);
            });
        });
        if let Err(error) = self.tasks.register_new(TaskId::AgentFilesOperation, task) {
            log::warn!("Agent 文件操作任务注册失败: {error:?}");
        }
    }

    /// 批量删除逐项串行；成功项不回滚，失败项汇总但保留现场。
    fn start_agent_files_delete(
        &mut self,
        items: Vec<(AgentRootId, CanonicalPath)>,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let generation = crate::app_shell::authorization::current_generation();
        let service = Arc::clone(&self.file_operations);
        let mut refresh = Vec::new();
        let mut plans = Vec::new();
        let mut rejected = Vec::new();
        for (root_id, path) in items {
            let grants = self.agent_operation_grants(&[&path]);
            if grants.is_empty() {
                // 多选跨根时逐项判定；无权项计入部分失败，不静默当作成功。
                rejected.push(path);
                continue;
            }
            plans.push((root_id, path.clone(), grants));
            push_parent_directory(&mut refresh, &path);
        }
        if plans.is_empty() {
            for path in &rejected {
                record_agent_root_audit(
                    "agent_root_delete",
                    crate::audit::AuditResult::Error,
                    path,
                );
            }
            self.notify_agent_files(Some(Message::SidebarAgentMenuWriteDenied), refresh, cx);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut outcomes = rejected
                        .into_iter()
                        .map(|path| (path, false))
                        .collect::<Vec<_>>();
                    for (root_id, path, grants) in plans {
                        if crate::app_shell::authorization::current_generation() != generation {
                            outcomes.push((path, false));
                            continue;
                        }
                        let plan =
                            match service.plan_delete(FileTreeRoot::Agent(root_id), &path, &grants)
                            {
                                Ok(plan) => plan,
                                Err(_) => {
                                    outcomes.push((path, false));
                                    continue;
                                }
                            };
                        let succeeded = service.execute(&plan, &grants).is_ok();
                        outcomes.push((path, succeeded));
                    }
                    outcomes
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(TaskId::AgentFilesOperation);
                let failures = result.iter().filter(|(_, succeeded)| !succeeded).count();
                for (path, succeeded) in &result {
                    record_agent_root_audit(
                        "agent_root_delete",
                        if *succeeded {
                            crate::audit::AuditResult::Ok
                        } else {
                            crate::audit::AuditResult::Error
                        },
                        path,
                    );
                }
                let notice = (failures > 0).then_some(Message::SidebarAgentOpPartial);
                root.notify_agent_files(notice, refresh, cx);
            });
        });
        if let Err(error) = self.tasks.register_new(TaskId::AgentFilesOperation, task) {
            log::warn!("Agent 文件操作任务注册失败: {error:?}");
        }
    }

    /// 粘贴先做零写入预检；有冲突时等待用户决定，取消零修改。
    fn start_agent_files_paste(
        &mut self,
        root_id: AgentRootId,
        directory: CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        // 粘贴预检、待决冲突与执行共享同一闸门，保证多次粘贴串行。
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let Some(clipboard) = self.file_clipboard.clone() else {
            self.notify_agent_files(
                Some(FileTreeDomain::AgentFiles.clipboard_empty_message()),
                Vec::new(),
                cx,
            );
            return;
        };
        let target = PasteTarget {
            root: FileTreeRoot::Agent(root_id),
            directory: directory.clone(),
        };
        let plan = clipboard.plan_paste(target);
        if plan.items.is_empty() {
            for rejection in &plan.rejections {
                record_agent_root_audit(
                    "agent_root_paste",
                    crate::audit::AuditResult::Error,
                    &rejection.source.path,
                );
            }
            self.notify_agent_files(
                Some(FileTreeDomain::AgentFiles.op_failed_message()),
                Vec::new(),
                cx,
            );
            return;
        }
        let mut source_dirs = Vec::new();
        let mut paths: Vec<&CanonicalPath> = Vec::new();
        for item in &plan.items {
            paths.push(&item.source.path);
            paths.push(&item.target);
            push_parent_directory(&mut source_dirs, &item.source.path);
        }
        let grants = self.agent_operation_grants(&paths);
        self.start_paste_prepare(
            FileTreeDomain::AgentFiles,
            plan,
            grants,
            source_dirs,
            directory,
            cx,
        );
    }

    /// Explorer 与 Agent 文件树共用的粘贴执行体；Journal 只在有 writer 时启用。
    pub(super) fn file_paste_service(&self) -> Option<PasteService> {
        let operations = (*self.file_operations).clone();
        match (&self.project_writer, &self.store_epoch) {
            (Some(writer), Some(epoch)) if !epoch.is_empty() => {
                let journal: Arc<dyn crate::app_shell::paste_journal::PasteJournal> =
                    Arc::new(writer.clone());
                Some(PasteService::new(operations, journal, epoch.clone()))
            }
            _ => {
                #[cfg(test)]
                {
                    Some(PasteService::without_journal(operations))
                }
                #[cfg(not(test))]
                {
                    let _ = operations;
                    None
                }
            }
        }
    }

    /// 覆盖该 cwd 且显式允许终端的自定义根真实目录。
    fn agent_terminal_grant_root(&self, cwd: &CanonicalPath) -> Option<CanonicalPath> {
        let registry = self.agent_root_registry.as_ref()?;
        registry
            .custom_roots_with_real()
            .find(|(root, real)| {
                root.capabilities().allows_terminal() && cwd.as_path().starts_with(real.as_path())
            })
            .map(|(_, real)| real.clone())
    }

    fn start_agent_files_terminal(
        &mut self,
        _root_id: AgentRootId,
        cwd: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let Some(grant_root) = self.agent_terminal_grant_root(&cwd) else {
            self.notify_agent_files(
                Some(Message::SidebarAgentMenuTerminalDenied),
                Vec::new(),
                cx,
            );
            return;
        };
        let generation = crate::app_shell::authorization::current_generation();
        let grants = self.agent_root_grants_for_path(&cwd);
        let resolver = Arc::clone(&self.path_resolver);
        let window_handle = window.window_handle();
        let verify_cwd = cwd.clone();
        let registration =
            self.tasks
                .register_with_new(TaskId::AgentFilesTerminalCwd, move || {
                    let verifying = cx.background_executor().spawn(async move {
                        let resolved = resolver.resolve(&verify_cwd).map_err(|_| ())?;
                        let request = PathRequest {
                            operation: PathOperation::TerminalCwd,
                            lexical_path: verify_cwd.as_path().to_path_buf(),
                            root_hints: Vec::new(),
                            session_grant: None,
                            expected_authorization_generation: generation,
                        };
                        PathPolicy::authorize(
                            &request,
                            &resolved,
                            &grants,
                            crate::app_shell::authorization::current_generation(),
                        )
                        .map_err(|_| ())?;
                        Ok::<CanonicalPath, ()>(resolved.canonical_path().clone())
                    });
                    cx.spawn(async move |this, cx| {
                        let result = verifying.await;
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |root, cx| {
                                root.tasks.complete(TaskId::AgentFilesTerminalCwd);
                                match result {
                                    Ok(real) => root
                                        .finish_agent_files_terminal(grant_root, real, window, cx),
                                    Err(()) => root.notify_agent_files(
                                        Some(Message::SidebarAgentMenuTerminalDenied),
                                        Vec::new(),
                                        cx,
                                    ),
                                }
                            });
                        });
                    })
                });
        if let Err(error) = registration {
            log::warn!("Agent 终端 cwd 任务注册失败: {error:?}");
        }
    }

    fn finish_agent_files_terminal(
        &mut self,
        grant_root: CanonicalPath,
        cwd: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        // 复核终端能力与真实根仍在；失权时不回退项目根。
        if self.agent_terminal_grant_root(&cwd).as_ref() != Some(&grant_root) {
            self.notify_agent_files(
                Some(Message::SidebarAgentMenuTerminalDenied),
                Vec::new(),
                cx,
            );
            return;
        }
        let Ok(project_id) = self.active_project() else {
            self.notify_agent_files(Some(Message::SidebarAgentNoProject), Vec::new(), cx);
            return;
        };
        let target_group = match self.focused_group(project_id, cx) {
            Ok(Some(group)) => group,
            Ok(None) => {
                PanelGroupId::from_uuid(uuid::Uuid::now_v7()).expect("系统生成的 UUID 必须为 v7")
            }
            Err(_) => return,
        };
        let terminal_id =
            TerminalId::from_uuid(uuid::Uuid::now_v7()).expect("系统生成的 UUID 必须为 v7");
        let spec = NewTerminalSpec {
            project_id,
            terminal_id,
            target_group,
            shell: self.shell.clone(),
            cwd: Some(cwd),
            cwd_root_grant: Some(grant_root),
            custom_title: None,
        };
        let notice = self
            .new_terminal_with_identity(spec, window, cx)
            .err()
            .map(|_| Message::SidebarAgentOpFailed);
        self.notify_agent_files(notice, Vec::new(), cx);
    }

    /// 统一回投：刷新受影响目录并显示封闭提示；视图不存在时无副作用。
    pub(super) fn notify_agent_files(
        &mut self,
        notice: Option<Message>,
        refresh: Vec<CanonicalPath>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() else {
            return;
        };
        view.update(cx, |view, cx| {
            if !refresh.is_empty() {
                view.agent_files_refresh_paths(&refresh, cx);
            }
            view.agent_files_set_notice(notice, cx);
        });
    }
}

/// Agent 根写操作逐项审计：只记封闭操作、来源与结果，不带底层错误。
fn record_agent_root_audit(
    operation: &'static str,
    result: crate::audit::AuditResult,
    path: &CanonicalPath,
) {
    crate::audit::record(
        crate::audit::AuditEvent::new(operation, "agent_files", result).with_path(path.as_path()),
    );
}

/// 粘贴回执逐项写 Agent 根审计：成功复制/移动记 Ok，失败与待关注记 Error，跳过不记。
pub(super) fn record_agent_paste_audit(report: &crate::app_shell::paste_service::PasteReport) {
    use crate::app_shell::paste_service::PasteItemOutcome;
    for item in &report.items {
        let result = match &item.outcome {
            PasteItemOutcome::Copied | PasteItemOutcome::Moved => {
                Some(crate::audit::AuditResult::Ok)
            }
            PasteItemOutcome::Failed(_) | PasteItemOutcome::NeedsAttention => {
                Some(crate::audit::AuditResult::Error)
            }
            PasteItemOutcome::Skipped => None,
        };
        if let Some(result) = result {
            record_agent_root_audit("agent_root_paste", result, &item.item.target);
        }
    }
    for rejection in &report.rejections {
        record_agent_root_audit(
            "agent_root_paste",
            crate::audit::AuditResult::Error,
            &rejection.source.path,
        );
    }
}

/// 粘贴冲突决定面；只有存在冲突预检结果时出现。
pub(super) fn render_agent_files_paste_dialog(
    root: &AppRoot,
    window: &mut gpui::Window,
    cx: &mut Context<'_, AppRoot>,
) -> Option<AnyElement> {
    super::explorer::render_agent_files_paste_dialog(root, window, cx)
}
