//! Explorer 与 Agent Files 共享的文件树编排：待决定粘贴、回执结算、意图分派、
//! 菜单与过滤输入共用入口，以及模态决定面状态。

use gpui::{AppContext as _, Context, WeakEntity, Window};
use slterm_path::{CanonicalPath, PathGrant};

use super::super::AppRoot;
use super::super::agent_files::AgentFilesIntent;
use super::super::menu::{MenuAvailability, MenuEntry, MenuLabel};
use super::super::side_view::SideView;
use super::super::task_service::TaskId;
use super::ExplorerIntent;
use crate::app_shell::paste_service::{
    PasteConflictDecision, PasteItemOutcome, PasteReport, PreparedPaste,
};
use crate::i18n::Message;

/// 已预检、等待冲突决定的粘贴；Explorer 与 Agent Files 共用同一形态，取消时零修改。
pub(in crate::app_shell::app_root) struct PastePending {
    pub(in crate::app_shell::app_root) prepared: PreparedPaste,
    pub(in crate::app_shell::app_root) grants: Vec<PathGrant>,
    pub(in crate::app_shell::app_root) authorization_generation: u64,
    pub(in crate::app_shell::app_root) mode: slterm_sidebar::FileClipboardMode,
    pub(in crate::app_shell::app_root) target_dir: CanonicalPath,
    pub(in crate::app_shell::app_root) source_dirs: Vec<CanonicalPath>,
    pub(in crate::app_shell::app_root) rejections: usize,
    pub(in crate::app_shell::app_root) focus_handle: gpui::FocusHandle,
    pub(in crate::app_shell::app_root) action_focus: super::super::modal_actions::ActionFocus,
}

/// AppRoot 字段对外保留既有类型名，实际共享同一待决定粘贴事实。
pub(in crate::app_shell::app_root) type ExplorerPastePending = PastePending;

/// 文件树域：区分 Explorer 与 Agent Files 共享编排里的文案与任务身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app_shell::app_root) enum FileTreeDomain {
    Explorer,
    AgentFiles,
}

impl FileTreeDomain {
    pub(in crate::app_shell::app_root) const fn label(self) -> &'static str {
        match self {
            Self::Explorer => "Explorer",
            Self::AgentFiles => "Agent",
        }
    }

    pub(in crate::app_shell::app_root) const fn op_failed_message(self) -> Message {
        match self {
            Self::Explorer => Message::ExplorerOpFailed,
            Self::AgentFiles => Message::SidebarAgentOpFailed,
        }
    }

    pub(in crate::app_shell::app_root) const fn permission_failed_message(self) -> Message {
        match self {
            Self::Explorer => Message::ExplorerOpFailedPermission,
            Self::AgentFiles => Message::SidebarAgentOpFailedPermission,
        }
    }

    pub(in crate::app_shell::app_root) const fn partial_message(self) -> Message {
        match self {
            Self::Explorer => Message::ExplorerOpPartial,
            Self::AgentFiles => Message::SidebarAgentOpPartial,
        }
    }

    pub(in crate::app_shell::app_root) const fn clipboard_empty_message(self) -> Message {
        match self {
            Self::Explorer => Message::ExplorerClipboardEmpty,
            Self::AgentFiles => Message::SidebarAgentClipboardEmpty,
        }
    }

    const fn paste_prepare_task(self) -> TaskId {
        match self {
            Self::Explorer => TaskId::ExplorerPastePrepare,
            Self::AgentFiles => TaskId::AgentFilesPastePrepare,
        }
    }

    const fn paste_execute_task(self) -> TaskId {
        match self {
            Self::Explorer => TaskId::ExplorerPasteExecute,
            Self::AgentFiles => TaskId::AgentFilesPasteExecute,
        }
    }
}

/// 文件操作失败类别到用户文案；不展示底层错误文本。
pub(in crate::app_shell::app_root) fn operation_failure_message(
    failure: crate::app_shell::file_operation_service::FileOperationFailure,
    domain: FileTreeDomain,
) -> Message {
    use crate::app_shell::file_operation_service::FileOperationFailure as F;
    let pick = |explorer: Message, agent: Message| match domain {
        FileTreeDomain::Explorer => explorer,
        FileTreeDomain::AgentFiles => agent,
    };
    match failure {
        F::Unauthorized | F::PermissionDenied => pick(
            Message::ExplorerOpFailedPermission,
            Message::SidebarAgentOpFailedPermission,
        ),
        F::Changed => pick(
            Message::ExplorerOpFailedChanged,
            Message::SidebarAgentOpFailedChanged,
        ),
        F::Journal => pick(
            Message::ExplorerOpFailedJournal,
            Message::SidebarAgentOpFailedJournal,
        ),
        F::Unsupported => pick(
            Message::ExplorerOpFailedUnsupported,
            Message::SidebarAgentOpFailedUnsupported,
        ),
        F::RecycleBin => pick(
            Message::ExplorerOpFailedRecycleBin,
            Message::SidebarAgentOpFailedRecycleBin,
        ),
        F::Locked => pick(
            Message::ExplorerOpFailedLocked,
            Message::SidebarAgentOpFailedLocked,
        ),
        F::DiskFull => pick(
            Message::ExplorerOpFailedDiskFull,
            Message::SidebarAgentOpFailedDiskFull,
        ),
        F::PathMissing => pick(
            Message::ExplorerOpFailedNotFound,
            Message::SidebarAgentOpFailedNotFound,
        ),
        F::Other => pick(Message::ExplorerOpFailed, Message::SidebarAgentOpFailed),
    }
}

/// 提交预检后的粘贴回执摘要；取消时返回 None 且零修改。
pub(in crate::app_shell::app_root) struct PasteReportSummary {
    pub(in crate::app_shell::app_root) failures: usize,
    pub(in crate::app_shell::app_root) remaining: Vec<slterm_sidebar::FileClipboardItem>,
}

pub(in crate::app_shell::app_root) fn summarize_paste_report(
    report: &PasteReport,
    rejections: usize,
) -> Option<PasteReportSummary> {
    if report.cancelled {
        return None;
    }
    let mut failures = rejections;
    let mut remaining = Vec::new();
    for item in &report.items {
        match &item.outcome {
            PasteItemOutcome::Failed(_) | PasteItemOutcome::NeedsAttention => failures += 1,
            _ => {}
        }
        if !matches!(item.outcome, PasteItemOutcome::Moved) {
            // 未移动的剪切项保留剪切态，便于用户修正后重试。
            remaining.push(item.item.source.clone());
        }
    }
    remaining.extend(
        report
            .rejections
            .iter()
            .map(|rejection| rejection.source.clone()),
    );
    Some(PasteReportSummary {
        failures,
        remaining,
    })
}

/// 剪切粘贴结算：仅剩余未移动项保留剪切态；复制模式不改剪贴板。
pub(in crate::app_shell::app_root) fn apply_cut_clipboard(
    clipboard: &mut Option<slterm_sidebar::FileClipboard>,
    mode: slterm_sidebar::FileClipboardMode,
    remaining: Vec<slterm_sidebar::FileClipboardItem>,
) {
    if mode == slterm_sidebar::FileClipboardMode::Cut {
        *clipboard = if remaining.is_empty() {
            None
        } else {
            Some(slterm_sidebar::FileClipboard::new(
                slterm_sidebar::FileClipboardMode::Cut,
                remaining,
            ))
        };
    }
}

/// 粘贴执行后的刷新目录：源目录去重后再加入目标目录。
pub(in crate::app_shell::app_root) fn paste_refresh_directories(
    mut dirs: Vec<CanonicalPath>,
    target_dir: CanonicalPath,
) -> Vec<CanonicalPath> {
    push_unique_path(&mut dirs, target_dir);
    dirs
}

pub(in crate::app_shell::app_root) fn push_unique_path(
    dirs: &mut Vec<CanonicalPath>,
    path: CanonicalPath,
) {
    if !dirs.contains(&path) {
        dirs.push(path);
    }
}

/// 收集路径的规范父目录；重复父目录只保留一次。
pub(in crate::app_shell::app_root) fn push_parent_directory(
    dirs: &mut Vec<CanonicalPath>,
    path: &CanonicalPath,
) {
    if let Some(parent) = path
        .as_path()
        .parent()
        .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
    {
        push_unique_path(dirs, parent);
    }
}

/// 视图菜单条目：统一弱实体更新样板，动作失败不扩散。
pub(in crate::app_shell::app_root) fn weak_menu_entry(
    weak: &WeakEntity<SideView>,
    availability: MenuAvailability,
    label: impl Into<MenuLabel>,
    debug: &'static str,
    action: impl Fn(&mut SideView, &mut Window, &mut Context<'_, SideView>) + 'static,
) -> MenuEntry {
    let weak = weak.clone();
    MenuEntry::with_availability(availability, label, debug, move |window, cx| {
        let _ = weak.update(cx, |view, cx| action(view, window, cx));
    })
}

/// 过滤输入框创建：同一实体绑定与变更订阅协议，Explorer／Agent／Commit 共用。
pub(in crate::app_shell::app_root) fn create_side_view_filter_input(
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
    placeholder: Option<&str>,
    on_change: impl Fn(&mut SideView, &str, &mut Context<'_, SideView>) + 'static,
) -> (
    gpui::Entity<gpui_component::input::InputState>,
    gpui::Subscription,
) {
    let placeholder = placeholder.map(str::to_owned);
    let input = cx.new(|cx| {
        let state = gpui_component::input::InputState::new(window, cx);
        match placeholder {
            Some(placeholder) => state.placeholder(placeholder),
            None => state,
        }
    });
    let change = cx.subscribe_in(
        &input,
        window,
        move |view, input, event: &gpui_component::input::InputEvent, _, cx| {
            if matches!(event, gpui_component::input::InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                on_change(view, &text, cx);
            }
        },
    );
    (input, change)
}

/// 过滤输入复位：只经控件赋值通道清空，避免触发第二套查询状态。
pub(in crate::app_shell::app_root) fn reset_side_view_filter_input(
    input: Option<&gpui::Entity<gpui_component::input::InputState>>,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) {
    if let Some(input) = input {
        input.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
    }
}

impl SideView {
    /// 文件操作忙碌事实：菜单可用态与请求闸门共用同一 AppRoot 判定。
    pub(in crate::app_shell::app_root) fn sidebar_file_operations_busy(
        &self,
        cx: &gpui::App,
    ) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_operations_busy())
    }

    /// 应用会话剪贴板是否有可粘贴内容。
    pub(in crate::app_shell::app_root) fn sidebar_clipboard_ready(&self, cx: &gpui::App) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_clipboard.is_some())
    }

    /// 被可用态策略阻断的动作按同一原因投递应用内提示并返回 false。
    pub(in crate::app_shell::app_root) fn ensure_tree_action(
        &self,
        scope: super::super::file_tree_actions::FileTreeScope,
        action: super::super::file_tree_actions::FileTreeAction,
        facts: super::super::file_tree_actions::FileTreeActionFacts,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        match super::super::file_tree_actions::action_unavailable_reason(scope, action, facts) {
            None => true,
            Some(reason) => {
                self.notify_action_unavailable(reason, cx);
                false
            }
        }
    }

    /// 把条目模型交给 AppRoot：PopupMenu、焦点模态与收合都归同一入口。
    pub(in crate::app_shell::app_root) fn open_sidebar_menu_entries(
        &mut self,
        view: slterm_workspace::SideViewId,
        failure_label: &'static str,
        entries: Vec<MenuEntry>,
        position: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        let view_focus = self.focus_handle.clone();
        if let Err(error) = root.update(cx, |root, cx| {
            root.open_sidebar_menu(view, position, entries, view_focus, window, cx)
        }) {
            log::warn!("{failure_label}: {error}");
        }
    }
}

impl AppRoot {
    /// 任一侧栏文件操作在途时拒绝新请求并投递同一忙碌提示。
    pub(in crate::app_shell::app_root) fn ensure_file_operations_idle(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.file_operations_busy() {
            super::super::events::notify_file_operation_busy(cx);
            false
        } else {
            true
        }
    }

    fn notify_file_tree(
        &mut self,
        domain: FileTreeDomain,
        notice: Option<Message>,
        refresh: Vec<CanonicalPath>,
        cx: &mut Context<'_, Self>,
    ) {
        match domain {
            FileTreeDomain::Explorer => self.notify_explorer(notice, refresh, cx),
            FileTreeDomain::AgentFiles => self.notify_agent_files(notice, refresh, cx),
        }
    }

    fn store_paste_pending(&mut self, domain: FileTreeDomain, pending: PastePending) {
        match domain {
            FileTreeDomain::Explorer => self.explorer_paste = Some(pending),
            FileTreeDomain::AgentFiles => self.agent_files_paste = Some(pending),
        }
    }

    pub(in crate::app_shell::app_root) fn paste_pending(
        &self,
        domain: FileTreeDomain,
    ) -> Option<&PastePending> {
        match domain {
            FileTreeDomain::Explorer => self.explorer_paste.as_ref(),
            FileTreeDomain::AgentFiles => self.agent_files_paste.as_ref(),
        }
    }

    pub(in crate::app_shell::app_root) fn paste_pending_mut(
        &mut self,
        domain: FileTreeDomain,
    ) -> Option<&mut PastePending> {
        match domain {
            FileTreeDomain::Explorer => self.explorer_paste.as_mut(),
            FileTreeDomain::AgentFiles => self.agent_files_paste.as_mut(),
        }
    }

    pub(in crate::app_shell::app_root) fn file_tree_paste_cancel(
        &mut self,
        domain: FileTreeDomain,
        cx: &mut Context<'_, Self>,
    ) {
        match domain {
            FileTreeDomain::Explorer => self.explorer_paste = None,
            FileTreeDomain::AgentFiles => self.agent_files_paste = None,
        }
        cx.notify();
    }

    pub(in crate::app_shell::app_root) fn file_tree_paste_decide(
        &mut self,
        domain: FileTreeDomain,
        decision: PasteConflictDecision,
        cx: &mut Context<'_, Self>,
    ) {
        let pending = match domain {
            FileTreeDomain::Explorer => self.explorer_paste.take(),
            FileTreeDomain::AgentFiles => self.agent_files_paste.take(),
        };
        let Some(pending) = pending else {
            return;
        };
        self.start_paste_execute(domain, pending, decision, cx);
        cx.notify();
    }

    /// 删除确认取消：清除域内待确认事实，无待确认时不触发重绘。
    pub(in crate::app_shell::app_root) fn file_tree_delete_cancel(
        &mut self,
        domain: FileTreeDomain,
        cx: &mut Context<'_, Self>,
    ) {
        let cleared = match domain {
            FileTreeDomain::Explorer => self.explorer_delete_confirm.take().is_some(),
            FileTreeDomain::AgentFiles => self.agent_files_delete_confirm.take().is_some(),
        };
        if cleared {
            cx.notify();
        }
    }

    /// 删除确认提交：两树共用唯一确认面状态到领域意图的分派。
    pub(in crate::app_shell::app_root) fn file_tree_delete_decide(
        &mut self,
        domain: FileTreeDomain,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match domain {
            FileTreeDomain::Explorer => {
                let Some(confirm) = self.explorer_delete_confirm.take() else {
                    return;
                };
                self.explorer_pending_permanent_delete = None;
                self.handle_explorer_intent(
                    ExplorerIntent::DeleteEntries {
                        project_id: confirm.project_id,
                        root: confirm.root,
                        items: confirm.targets,
                        permanent: confirm.permanent,
                    },
                    window,
                    cx,
                );
                cx.notify();
            }
            FileTreeDomain::AgentFiles => {
                let Some(confirm) = self.agent_files_delete_confirm.take() else {
                    return;
                };
                let items = self
                    .side_views
                    .instance(slterm_workspace::SideViewId::AgentFiles)
                    .cloned()
                    .map(|view| view.read(cx).agent_files_delete_items(&confirm.targets))
                    .unwrap_or_default();
                if items.is_empty() {
                    cx.notify();
                    return;
                }
                self.handle_agent_files_intent(AgentFilesIntent::Delete { items }, window, cx);
                cx.notify();
            }
        }
    }

    /// 粘贴预检任务：零写入预检完成后无冲突直接执行，有冲突登记待决定。
    pub(in crate::app_shell::app_root) fn start_paste_prepare(
        &mut self,
        domain: FileTreeDomain,
        plan: slterm_sidebar::PastePlan,
        grants: Vec<PathGrant>,
        source_dirs: Vec<CanonicalPath>,
        directory: CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let mode = plan.mode;
        let rejections = plan.rejections.len();
        let Some(service) = self.file_paste_service() else {
            self.notify_file_tree(domain, Some(domain.op_failed_message()), Vec::new(), cx);
            return;
        };
        let generation = crate::app_shell::authorization::current_generation();
        let prepare_grants = grants.clone();
        let prepare_task = domain.paste_prepare_task();
        let task = cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { service.prepare(&plan, &prepare_grants) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(prepare_task);
                let pending = PastePending {
                    prepared,
                    grants,
                    authorization_generation: generation,
                    mode,
                    target_dir: directory,
                    source_dirs,
                    rejections,
                    focus_handle: cx.focus_handle(),
                    action_focus: super::super::modal_actions::ActionFocus::new(3, 0),
                };
                if pending.prepared.conflicts().is_empty() {
                    root.start_paste_execute(domain, pending, PasteConflictDecision::Skip, cx);
                } else {
                    root.store_paste_pending(domain, pending);
                    cx.notify();
                }
            });
        });
        if let Err(error) = self.tasks.register_new(prepare_task, task) {
            log::warn!("{} 粘贴预检任务注册失败: {error:?}", domain.label());
        }
    }

    /// 粘贴执行：逐项执行并按域回投刷新与提示；Agent 额外写审计。
    pub(in crate::app_shell::app_root) fn start_paste_execute(
        &mut self,
        domain: FileTreeDomain,
        pending: PastePending,
        decision: PasteConflictDecision,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.ensure_file_operations_idle(cx) {
            return;
        }
        let Some(service) = self.file_paste_service() else {
            self.notify_file_tree(domain, Some(domain.op_failed_message()), Vec::new(), cx);
            return;
        };
        let current_generation = crate::app_shell::authorization::current_generation();
        if current_generation != pending.authorization_generation {
            self.notify_file_tree(
                domain,
                Some(domain.permission_failed_message()),
                Vec::new(),
                cx,
            );
            return;
        }
        let PastePending {
            prepared,
            grants,
            mode,
            target_dir,
            source_dirs,
            rejections,
            ..
        } = pending;
        let refresh = paste_refresh_directories(source_dirs, target_dir);
        let execute_task = domain.paste_execute_task();
        let task = cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { service.execute(prepared, decision, &grants) })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(execute_task);
                let Some(summary) = summarize_paste_report(&report, rejections) else {
                    return;
                };
                if domain == FileTreeDomain::AgentFiles {
                    super::super::agent_files_ops::record_agent_paste_audit(&report);
                }
                apply_cut_clipboard(&mut root.file_clipboard, mode, summary.remaining);
                let notice = (summary.failures > 0).then_some(domain.partial_message());
                root.notify_file_tree(domain, notice, refresh, cx);
            });
        });
        if let Err(error) = self.tasks.register_new(execute_task, task) {
            log::warn!("{} 粘贴执行任务注册失败: {error:?}", domain.label());
        }
    }
}
