//! 关闭决定面：脏 Document 与 Hooks 草稿的保存／丢弃／取消唯一交互入口。
//!
//! 决定只描述关闭范围；真正的保存、关闭意图、PTY 停止与清理仍由各作用域
//! 既有命令链执行，本模块不另建关闭通道。

use crate::app_shell::ui_scale as ui;
use std::collections::BTreeMap;

use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_document::DocumentId;
use slterm_workspace::{CloseDecision, PanelGroupId, PanelId, ProjectId, ViewKey};

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use super::modal_actions::{ActionFocus, ActionKey};
use crate::i18n::Message;

/// 用户对本次关闭的显式处置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseDecisionChoice {
    Save,
    Discard,
    Cancel,
}

/// 关闭范围：决定完成后原样回到同一作用域的既有命令链。
#[derive(Clone, Debug)]
pub(super) enum CloseDecisionScope {
    Application,
    Group {
        group_id: PanelGroupId,
        others_only: bool,
    },
    View {
        view: ViewKey,
    },
    Project {
        project_id: ProjectId,
    },
    /// 无项目设置浮层：脏 Hooks 草稿只允许丢弃或取消。
    SettingsOverlay,
    /// 根重定位：脏 Hooks 草稿只允许丢弃或取消，保存仍须在 Hooks 页完成。
    RelocateProject {
        project_id: ProjectId,
    },
}

pub(super) struct PendingCloseDecision {
    scope: CloseDecisionScope,
    dirty_documents: Vec<DocumentId>,
    /// 决定面打开时刻的正文代次；内容变化后旧决定必须重新取得。
    dirty_revisions: Vec<(DocumentId, u64)>,
    /// 决定面打开时刻的授权代次；授权变化后旧决定同样失配。
    authorization_generation: u64,
    hooks_dirty: bool,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
    /// 动作顺序：取消、丢弃、保存（Hooks 草稿脏时保存不可用）；默认取消。
    action_focus: ActionFocus,
}

/// 决定面文件名列表：项目相对路径，最多 10 个，其余计入额外数量。
impl AppRoot {
    /// 决定面展示期间该 Document 的保存必须被阻断，避免自动保存改写用户未决内容。
    pub(super) fn close_decision_blocks_document(&self, document_id: DocumentId) -> bool {
        self.close_decision
            .as_ref()
            .is_some_and(|host| host.dirty_documents.contains(&document_id))
    }
}

pub(super) fn close_decision_file_labels(
    snapshot: &slterm_workspace::ProjectSnapshot,
    registry: &slterm_document::DocumentRegistry,
    ids: &[DocumentId],
) -> (Vec<String>, usize) {
    let mut labels = Vec::new();
    for id in ids {
        let Some(session) = registry.session(*id) else {
            continue;
        };
        let path = session.location().canonical_path().as_path();
        let project_root = snapshot
            .registry()
            .projects()
            .iter()
            .filter(|project| path.starts_with(project.root().as_path()))
            .max_by_key(|project| project.root().as_path().components().count())
            .map(|project| project.root().as_path());
        let label = match project_root.and_then(|root| path.strip_prefix(root).ok()) {
            Some(relative) => relative.to_string_lossy().into_owned(),
            None => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        };
        labels.push(label);
    }
    let extra = labels.len().saturating_sub(10);
    labels.truncate(10);
    (labels, extra)
}

impl AppRoot {
    /// 打开决定面；已有决定面时只还焦，不叠加第二层模态。
    pub(super) fn open_close_decision(
        &mut self,
        scope: CloseDecisionScope,
        dirty_documents: Vec<DocumentId>,
        _hooks_panels: Vec<PanelId>,
        hooks_dirty: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.close_decision.is_some() {
            if let Some(host) = &self.close_decision {
                let token = host.registration.token();
                self.focus_manager.request_focus(token, window, cx)?;
            }
            return Ok(());
        }
        // 关闭决定优先于保存冲突与编码选择：先收合下层模态，避免争抢焦点。
        self.cancel_save_conflict(window, cx)?;
        self.cancel_encoding_prompt(window, cx)?;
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
        let dirty_revisions = dirty_documents
            .iter()
            .filter_map(|id| {
                self.documents
                    .session(*id)
                    .map(|session| (*id, session.mutation_generation()))
            })
            .collect();
        let authorization_generation = crate::app_shell::authorization::current_generation();
        self.close_decision = Some(PendingCloseDecision {
            scope,
            dirty_documents,
            dirty_revisions,
            authorization_generation,
            hooks_dirty,
            focus_handle,
            registration,
            action_focus: ActionFocus::new(if hooks_dirty { 2 } else { 3 }, 0),
        });
        cx.notify();
        Ok(())
    }

    /// 关闭集合中必须取得决定的最后引用脏 Document；集合外仍有引用不算。
    pub(super) fn dirty_documents_for_views(
        &self,
        views: &[ViewKey],
    ) -> Result<Vec<DocumentId>, slterm_workspace::DocumentCloseError> {
        slterm_workspace::last_reference_dirty_documents(&self.snapshot, &self.documents, views)
    }

    /// 给定面板中仍有未提交 Hooks 草稿的身份。
    pub(super) fn dirty_hooks_panels(
        &self,
        panels: impl IntoIterator<Item = PanelId>,
    ) -> Vec<PanelId> {
        panels
            .into_iter()
            .filter(|panel| {
                self.hook_drafts
                    .owner_has_dirty(crate::ai_hook::draft_host::HooksDraftOwner::Panel(*panel))
            })
            .collect()
    }

    /// 决定面打开后任一最后引用正文的代次变化即视为失配。
    fn close_decision_is_stale(&self, host: &PendingCloseDecision) -> bool {
        if crate::app_shell::authorization::current_generation() != host.authorization_generation {
            return true;
        }
        host.dirty_revisions.iter().any(|(id, revision)| {
            self.documents
                .session(*id)
                .is_some_and(|session| session.mutation_generation() != *revision)
        })
    }

    /// 取消：只收合决定面并恢复原焦点，不触碰任何关闭状态。
    pub(super) fn cancel_close_decision(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(host) = self.close_decision.take() else {
            return Ok(());
        };
        if matches!(host.scope, CloseDecisionScope::RelocateProject { .. }) {
            self.pending_project_relocation = None;
        }
        if matches!(host.scope, CloseDecisionScope::Application) {
            self.clear_restart_after_close();
        }
        if self.force_exit_after_decisions {
            self.cancel_force_exit();
        }
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(host.registration.token());
        cx.notify();
        close?;
        unregister?;
        // 更新安装等待正文决定：取消必须撤销预约并恢复提示。
        self.cancel_update_install_and_reopen(window, cx)?;
        Ok(())
    }

    /// 决定提交：先收合决定面，再按原作用域复用既有关闭命令。
    pub(super) fn resolve_close_decision(
        &mut self,
        choice: CloseDecisionChoice,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(host) = self.close_decision.as_ref() else {
            return Ok(());
        };
        if choice == CloseDecisionChoice::Save && host.hooks_dirty {
            // Hooks 草稿只能由用户在 Hooks 页显式保存，关闭不得代写配置。
            super::events::notify_hooks_draft_close_pending(cx);
            return Ok(());
        }
        let Some(host) = self.close_decision.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(host.registration.token());
        cx.notify();
        // 决定面必须真正收合；失败时保留关闭事实不动，让用户重试。
        close?;
        unregister?;

        if choice == CloseDecisionChoice::Cancel {
            if self.force_exit_after_decisions {
                self.cancel_force_exit();
            }
            // 更新安装等待正文决定：取消关闭必须撤销预约并恢复提示。
            self.cancel_update_install_and_reopen(window, cx)?;
            return Ok(());
        }
        if self.close_decision_is_stale(&host) {
            // 旧决定绑定旧正文：不得套用，重新走同一作用域取得新决定。
            super::events::notify_close_decision_stale(cx);
            match host.scope {
                CloseDecisionScope::Application => {
                    if self.force_exit_after_decisions {
                        // 强制退出同样绑定代次：重新取得强制退出决定，不转成普通关闭。
                        self.reopen_force_exit_decisions(window, cx);
                    } else {
                        let _ = self.start_application_close(window, cx);
                    }
                }
                CloseDecisionScope::Group {
                    group_id,
                    others_only,
                } => {
                    let mode = if others_only {
                        super::batch_close::GroupCloseMode::Others
                    } else {
                        super::batch_close::GroupCloseMode::All
                    };
                    let _ = self.close_group_from_request(
                        super::batch_close::GroupCloseTarget { group_id, mode },
                        BTreeMap::new(),
                        false,
                        window,
                        cx,
                    );
                }
                CloseDecisionScope::View { view } => {
                    if let Err(error) =
                        self.close_view_from_request(view, BTreeMap::new(), false, window, cx)
                    {
                        log::warn!("关闭决定失配后重新关闭失败: {error:?}");
                        self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                    }
                }
                CloseDecisionScope::Project { project_id } => {
                    if let Err(error) = self.remove_project_confirmed(project_id, window, cx) {
                        log::warn!("关闭决定失配后重新关闭失败: {error:?}");
                        self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                    }
                }
                CloseDecisionScope::SettingsOverlay => {
                    if self.settings_overlay.is_some()
                        && self
                            .hook_drafts
                            .owner_has_dirty(crate::ai_hook::draft_host::HooksDraftOwner::Overlay)
                    {
                        if self
                            .open_close_decision(
                                CloseDecisionScope::SettingsOverlay,
                                Vec::new(),
                                Vec::new(),
                                true,
                                window,
                                cx,
                            )
                            .is_err()
                        {
                            self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                        }
                    } else if self.settings_overlay.is_some()
                        && let Err(error) = self.close_settings_overlay(true, window, cx)
                    {
                        log::warn!("关闭浮层失配后重新关闭失败: {error:?}");
                        self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                    }
                }
                CloseDecisionScope::RelocateProject { project_id } => {
                    // 失配决定不得留下事务挂起：消费匹配的 pending，需重开决定时再放回。
                    let pending = match &self.pending_project_relocation {
                        Some((pending_id, _)) if *pending_id == project_id => {
                            self.pending_project_relocation.take()
                        }
                        _ => None,
                    };
                    if self.snapshot.registry().project(project_id).is_none() {
                        log::warn!("重定位项目已不存在，清理挂起事务");
                        self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                    } else if let Some((_, target)) = pending {
                        if self.hook_drafts.project_has_drafts(project_id) {
                            self.pending_project_relocation = Some((project_id, target.clone()));
                            if let Err(error) =
                                self.open_relocation_decision(project_id, window, cx)
                            {
                                self.pending_project_relocation = None;
                                log::warn!("重定位决定失配后重新打开失败: {error:?}");
                                self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                            }
                        } else if let Err(error) =
                            self.relocate_project_from_request(project_id, target, false, cx)
                        {
                            log::warn!("重定位决定失配后重新提交失败: {error:?}");
                            self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                        }
                    } else {
                        log::warn!("重定位请求缺失挂起目标");
                        self.notify_close_rejected(super::CloseRejectReason::Internal, cx);
                    }
                }
            }
            return Ok(());
        }
        let decisions = host
            .dirty_documents
            .iter()
            .map(|id| {
                let decision = match choice {
                    CloseDecisionChoice::Save => CloseDecision::Save,
                    CloseDecisionChoice::Discard => CloseDecision::Discard,
                    CloseDecisionChoice::Cancel => unreachable!(),
                };
                (*id, decision)
            })
            .collect::<BTreeMap<_, _>>();
        let discard_hooks = choice == CloseDecisionChoice::Discard;
        match host.scope {
            CloseDecisionScope::Application => {
                if self.force_exit_after_decisions {
                    // 草稿只在归档成功后清除；失败转紧急退出时保留。
                    self.force_exit_hooks_discard = discard_hooks;
                    self.continue_force_exit_with_decisions(decisions, window, cx);
                    return Ok(());
                }
                match self.start_application_close_with_decisions_and_hooks(
                    decisions,
                    true,
                    discard_hooks,
                    window,
                    cx,
                ) {
                    Ok(
                        super::application_close::ApplicationCloseStart::Completed
                        | super::application_close::ApplicationCloseStart::Started,
                    ) => {
                        self.update_install_resume = None;
                    }
                    Ok(super::application_close::ApplicationCloseStart::Deferred) => {}
                    Ok(super::application_close::ApplicationCloseStart::Rejected(reason)) => {
                        self.clear_restart_after_close();
                        self.notify_close_rejected(reason, cx);
                    }
                    Err(error) => {
                        self.clear_restart_after_close();
                        log::warn!("应用关闭仍缺少文档决定: {error}");
                        super::events::notify_application_close_decision_required(
                            host.dirty_documents.len(),
                            cx,
                        );
                    }
                }
            }
            CloseDecisionScope::Group {
                group_id,
                others_only,
            } => {
                let mode = if others_only {
                    super::batch_close::GroupCloseMode::Others
                } else {
                    super::batch_close::GroupCloseMode::All
                };
                self.close_group_from_request(
                    super::batch_close::GroupCloseTarget { group_id, mode },
                    decisions,
                    discard_hooks,
                    window,
                    cx,
                )?;
            }
            CloseDecisionScope::View { view } => {
                self.close_view_from_request(view, decisions, discard_hooks, window, cx)?;
            }
            CloseDecisionScope::Project { project_id } => {
                let allow_hooks_discard = discard_hooks;
                self.remove_project_with_decisions(
                    project_id,
                    decisions,
                    allow_hooks_discard,
                    window,
                    cx,
                )?;
            }
            CloseDecisionScope::SettingsOverlay => {
                self.close_settings_overlay(discard_hooks, window, cx)?;
                if discard_hooks {
                    self.discard_hooks_owner_for_close(
                        crate::ai_hook::draft_host::HooksDraftOwner::Overlay,
                        cx,
                    );
                }
            }
            CloseDecisionScope::RelocateProject { project_id } => {
                // 保存按钮在草稿存在时禁用；丢弃也只在此关闭被接受后清草稿。
                if let Some((pending_id, target)) = self.pending_project_relocation.take()
                    && pending_id == project_id
                {
                    self.relocate_project_from_request(project_id, target, discard_hooks, cx)?;
                }
            }
        }
        Ok(())
    }

    /// 决定面键盘激活：0 取消、1 丢弃、2 保存（Hooks 草稿脏时不可用）。
    fn activate_close_decision_action(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match index {
            0 => {
                if let Err(error) = self.cancel_close_decision(window, cx) {
                    log::warn!("关闭决定面取消失败: {error:?}");
                }
            }
            1 => {
                if let Err(error) =
                    self.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                {
                    log::warn!("丢弃并关闭失败: {error:?}");
                }
            }
            2 => {
                if let Err(error) =
                    self.resolve_close_decision(CloseDecisionChoice::Save, window, cx)
                {
                    log::warn!("保存并关闭失败: {error:?}");
                }
            }
            _ => {}
        }
    }

    /// 模态决定面：遮罩拦截背景命中，Escape 等同取消。
    pub(super) fn render_close_decision(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let host = self.close_decision.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let count = host.dirty_documents.len();
        let detail = (count > 0).then(|| {
            language.format(
                Message::EditorCloseWindowDetail,
                &[("count", &count.to_string())],
            )
        });
        let (file_labels, extra_files) =
            close_decision_file_labels(&self.snapshot, &self.documents, &host.dirty_documents);
        let relocation = matches!(host.scope, CloseDecisionScope::RelocateProject { .. });
        let hooks_note = host.hooks_dirty.then(|| {
            if relocation {
                language.text(Message::NavRelocateHooksPending).to_owned()
            } else {
                language
                    .text(Message::SettingsAgentsHooksClosePending)
                    .to_owned()
            }
        });
        let save_enabled = !host.hooks_dirty;
        let mut buttons = div().flex().flex_row().justify_end().gap_2();
        buttons = buttons.child(decision_button(
            "close-decision-cancel",
            language.text(Message::EditorCancel),
            host.action_focus.index() == 0,
            cx,
            cx.listener(|root, _, window, cx| {
                if let Err(error) = root.cancel_close_decision(window, cx) {
                    log::warn!("关闭决定面取消失败: {error:?}");
                }
            }),
        ));
        let discard_label = if relocation {
            language.text(Message::NavRelocateDiscard)
        } else {
            language.text(Message::EditorDiscard)
        };
        buttons = buttons.child(decision_button(
            "close-decision-discard",
            discard_label,
            host.action_focus.index() == 1,
            cx,
            cx.listener(|root, _, window, cx| {
                if let Err(error) =
                    root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                {
                    log::warn!("丢弃并关闭失败: {error:?}");
                }
            }),
        ));
        if save_enabled {
            buttons = buttons.child(decision_button(
                "close-decision-save",
                language.text(Message::EditorSave),
                host.action_focus.index() == 2,
                cx,
                cx.listener(|root, _, window, cx| {
                    if let Err(error) =
                        root.resolve_close_decision(CloseDecisionChoice::Save, window, cx)
                    {
                        log::warn!("保存并关闭失败: {error:?}");
                    }
                }),
            ));
        }
        let dialog = div()
            .debug_selector(|| "close-decision-dialog".to_owned())
            .track_focus(&host.focus_handle)
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if let Err(error) = root.cancel_close_decision(window, cx) {
                        log::warn!("关闭决定面取消失败: {error:?}");
                    }
                    return;
                }
                let key = root
                    .close_decision
                    .as_mut()
                    .map(|host| host.action_focus.handle_key(event));
                match key {
                    Some(ActionKey::Moved) => cx.notify(),
                    Some(ActionKey::Activate(index)) => {
                        root.activate_close_decision_action(index, window, cx);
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
            .child(div().text_sm().child(if relocation {
                language.text(Message::NavRelocatePendingTitle)
            } else {
                language.text(Message::EditorCloseWindowTitle)
            }))
            .children(detail.map(|detail| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail)
            }))
            .children(file_labels.into_iter().enumerate().map(|(index, label)| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(move || format!("close-decision-file-{index}"))
                    .child(label)
            }))
            .children((extra_files > 0).then(|| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(|| "close-decision-file-more".to_owned())
                    .child(language.format(
                        Message::EditorCloseMore,
                        &[("count", &extra_files.to_string())],
                    ))
            }))
            .children(
                hooks_note.map(|note| div().text_xs().text_color(cx.theme().danger).child(note)),
            )
            .child(buttons);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .child(dialog)
                .into_any_element(),
        )
    }
}

pub(super) fn decision_button(
    debug_id: &'static str,
    label: &'static str,
    focused: bool,
    cx: &Context<'_, AppRoot>,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(debug_id)
        .debug_selector(move || debug_id.to_owned())
        .px_3()
        .py_1()
        .border_1()
        .border_color(if focused {
            cx.theme().accent
        } else {
            cx.theme().border
        })
        .text_sm()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod close_decision_label_tests {
    use std::str::FromStr;

    use ropey::Rope;
    use slterm_document::{DocumentId, DocumentMetadata, DocumentRegistry, TextStateId};
    use slterm_path::{CanonicalPath, ResolvedPath};
    use slterm_workspace::{ProjectId, ProjectRegistry, ProjectSnapshot};

    use super::close_decision_file_labels;

    fn fixture(count: usize) -> (ProjectSnapshot, DocumentRegistry, Vec<DocumentId>) {
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
        let mut projects = ProjectRegistry::new();
        projects
            .add_project(project, CanonicalPath::new("D:/work".to_owned()).unwrap())
            .unwrap();
        let mut snapshot = ProjectSnapshot::restore(projects, Vec::new()).unwrap();
        let group = snapshot
            .registry()
            .project(project)
            .unwrap()
            .layout()
            .group_ids()
            .first()
            .copied();
        assert!(group.is_none(), "空项目不应有组");
        let group =
            slterm_workspace::PanelGroupId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a")
                .unwrap();
        let mut registry = DocumentRegistry::new();
        let mut ids = Vec::new();
        for index in 0..count {
            let id = DocumentId::from_str(&format!(
                "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e{:02x}",
                index + 1
            ))
            .unwrap();
            let relative = if index == 1 {
                format!("sub/file{index}.txt")
            } else {
                format!("file{index}.txt")
            };
            let location = ResolvedPath::new(
                CanonicalPath::new(format!("D:/work/{relative}")).unwrap(),
                None,
            );
            registry
                .open(
                    id,
                    location.clone(),
                    Rope::from_str("text"),
                    TextStateId::from_str(&format!(
                        "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f{:02x}",
                        index + 1
                    ))
                    .unwrap(),
                    std::sync::Arc::from(b"text".as_slice()),
                    DocumentMetadata::default(),
                )
                .unwrap();
            snapshot = snapshot
                .with_opened_document(project, group, id, location)
                .unwrap()
                .0;
            ids.push(id);
        }
        (snapshot, registry, ids)
    }

    /// 文件名列表按项目相对路径展示，最多 10 个，其余计数。
    #[test]
    fn labels_are_project_relative_and_capped_at_ten() {
        let (snapshot, registry, ids) = fixture(12);
        let (labels, extra) = close_decision_file_labels(&snapshot, &registry, &ids);
        assert_eq!(labels.len(), 10, "最多展示 10 个文件");
        assert_eq!(extra, 2, "其余文件计入等 N 个");
        assert_eq!(labels[0], "file0.txt");
        assert!(
            labels[1].ends_with("file1.txt") && labels[1].contains("sub"),
            "子目录文件必须保留相对路径: {}",
            labels[1]
        );
    }
}
