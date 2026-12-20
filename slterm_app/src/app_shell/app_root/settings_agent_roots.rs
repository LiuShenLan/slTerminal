//! 设置页 AgentRoot 管理：自定义根的增删、改名、换目录与能力开关。
//!
//! 候选根先经唯一 `AgentRootRegistry` 做真实目录查重，再经统一设置写
//! 通道路盘；只有写盘成功才采纳运行值与视图同步。所有路径选择与
//! 校验都在后台执行。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use slterm_settings::AgentRoot;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use super::task_service::{CancellationToken, TaskId};
use crate::i18n::Message;

/// 测试注入的自定义根保存端口；生产走统一设置写通道。
#[cfg(all(test, feature = "gpui-test-support"))]
pub(crate) type AgentRootsSaveHook =
    std::sync::Arc<dyn Fn(&[AgentRoot]) -> std::io::Result<()> + Send + Sync>;

/// 测试注入的内置根写能力保存端口。
#[cfg(all(test, feature = "gpui-test-support"))]
pub(crate) type BuiltinAgentRootWritesSaveHook = std::sync::Arc<
    dyn Fn(&std::collections::BTreeMap<slterm_settings::AgentRootId, bool>) -> std::io::Result<()>
        + Send
        + Sync,
>;

/// 目录选择后的目标：新增根或替换既有根路径。
#[derive(Clone, Copy, Debug)]
enum AgentRootPick {
    Add,
    Relocate(slterm_settings::AgentRootId),
}

/// 后台提交失败分类；前台只映射为封闭文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentRootsCommitError {
    Duplicate,
    DuplicateBuiltin,
    Invalid,
    Save,
}

/// 内置根写能力提交候选：身份、写能力、目录快照、自定义根与重建注册表。
type BuiltinAgentRootWriteCommit = (
    slterm_settings::AgentRootId,
    std::collections::BTreeMap<slterm_settings::AgentRootId, bool>,
    Vec<crate::agent_dirs::AgentGlobalDir>,
    Vec<AgentRoot>,
    crate::agent_root_service::ValidatedAgentRoots,
);

/// 删除确认快照：包含根身份、路径、能力与运行时清单。
#[derive(Clone)]
struct AgentRootDeleteConfirm {
    id: slterm_settings::AgentRootId,
    display_name: String,
    path: String,
    write: bool,
    terminal: bool,
    runtime_names: Vec<String>,
}

pub(super) struct AgentRootsDialog {
    /// 对话框实例代次：异步回执必须绑定打开它的实例。
    generation: u64,
    busy: bool,
    error: Option<Message>,
    delete_confirm: Option<AgentRootDeleteConfirm>,
    rename_target: Option<slterm_settings::AgentRootId>,
    rename: Entity<InputState>,
    /// 当前编辑运行时清单的自定义根；None = 未展开。
    runtime_target: Option<slterm_settings::AgentRootId>,
    runtime_input: Entity<InputState>,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

impl AppRoot {
    pub(super) fn open_agent_roots_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.ensure_not_closing().is_err() {
            return Ok(());
        }
        if self.agent_roots_dialog.is_some() {
            return Ok(());
        }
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
        self.ensure_agent_files_config_loading(cx);
        let generation = self.next_settings_dialog_generation();
        let rename = cx.new(|cx| InputState::new(window, cx));
        let runtime_input = cx.new(|cx| InputState::new(window, cx));
        self.agent_roots_dialog = Some(AgentRootsDialog {
            generation,
            busy: false,
            error: None,
            delete_confirm: None,
            rename_target: None,
            rename,
            runtime_target: None,
            runtime_input,
            focus_handle,
            registration,
        });
        self.ensure_agent_roots_loading(cx);
        cx.notify();
        Ok(())
    }

    pub(super) fn close_agent_roots_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self
            .agent_roots_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.busy)
        {
            // 在途任务绑定当前实例；忙时保持对话框并显示原因，避免旧回执改写新实例。
            cx.notify();
            return Ok(());
        }
        let Some(dialog) = self.agent_roots_dialog.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(dialog.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn agent_roots_dialog_is_current(&self, generation: u64) -> bool {
        self.agent_roots_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.generation == generation)
    }

    /// 新增或换目录：后台选目录，再走统一候选提交。
    pub(super) fn start_agent_root_pick(
        &mut self,
        relocate: Option<slterm_settings::AgentRootId>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = None;
        }
        let Some(dialog) = self.agent_roots_dialog.as_ref() else {
            return;
        };
        if dialog.busy || !self.agent_roots_loaded {
            return;
        }
        let generation = dialog.generation;
        let pick = relocate.map_or(AgentRootPick::Add, AgentRootPick::Relocate);
        let windows = self.windows.clone();
        let owner = crate::windowing::focus::window_hwnd(cx);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::AgentRootsSave;
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
        }
        cx.notify();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let picked = executor.spawn(async move {
                    let Some(path) = windows
                        .pick_folder(owner, None)
                        .map_err(|error| format!("选择 Agent 根目录失败: {error}"))?
                    else {
                        return Ok::<Option<String>, String>(None);
                    };
                    Ok(Some(path.to_string_lossy().into_owned()))
                });
                cx.spawn(async move |this, cx| {
                    let result = picked.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            if !root.agent_roots_dialog_is_current(generation) {
                                return;
                            }
                            root.tasks.complete(task);
                            match result {
                                Ok(Some(path)) => {
                                    root.apply_agent_root_pick(pick, path, window, cx);
                                }
                                Ok(None) => root.finish_agent_roots_cancel(cx),
                                Err(error) => {
                                    log::warn!("Agent 根目录选择失败: {error}");
                                    root.finish_agent_roots_cancel(cx);
                                }
                            }
                        });
                    });
                })
            });
        if registration.is_err()
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.busy = false;
        }
    }

    fn apply_agent_root_pick(
        &mut self,
        pick: AgentRootPick,
        path: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let mut roots = self.custom_agent_roots.clone();
        let mut error = None;
        match pick {
            AgentRootPick::Add => {
                let name = agent_root_default_name(&path);
                let id = slterm_settings::AgentRootId::from_bytes(*uuid::Uuid::now_v7().as_bytes())
                    .expect("UUIDv7 字节必须可构造 AgentRootId");
                match AgentRoot::custom(id, name, path) {
                    Ok(root) => roots.push(root),
                    Err(_) => error = Some(Message::SettingsAgentRootsInvalid),
                }
            }
            AgentRootPick::Relocate(id) => {
                if let Some(index) = roots.iter().position(|root| root.id() == id) {
                    match roots[index].with_path(id, path) {
                        Ok(root) => roots[index] = root,
                        Err(_) => error = Some(Message::SettingsAgentRootsInvalid),
                    }
                }
            }
        }
        if let Some(message) = error {
            if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                dialog.busy = false;
                dialog.error = Some(message);
            }
            cx.notify();
            return;
        }
        self.commit_agent_roots_candidate(roots, window, cx);
    }

    fn finish_agent_roots_cancel(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.busy = false;
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn begin_agent_root_rename(
        &mut self,
        id: slterm_settings::AgentRootId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .agent_roots_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.busy)
        {
            return;
        }
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = None;
        }
        let Some(root) = self
            .custom_agent_roots
            .iter()
            .find(|root| root.id() == id)
            .cloned()
        else {
            return;
        };
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.rename_target = Some(id);
            dialog.error = None;
            let name = root.display_name().to_owned();
            dialog
                .rename
                .update(cx, |state, cx| state.set_value(name, window, cx));
        }
        cx.notify();
    }

    pub(super) fn cancel_agent_root_rename(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.rename_target = None;
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn save_agent_root_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.agent_roots_dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let Some(id) = dialog.rename_target else {
            return;
        };
        let name = dialog.rename.read(cx).value().trim().to_owned();
        if name.is_empty() {
            if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                dialog.error = Some(Message::SettingsAgentRootsNameRequired);
            }
            cx.notify();
            return;
        }
        let mut roots = self.custom_agent_roots.clone();
        let Some(index) = roots.iter().position(|root| root.id() == id) else {
            return;
        };
        let renamed = AgentRoot::custom(id, name, roots[index].path().to_owned())
            .map(|root| root.with_capabilities(roots[index].capabilities()));
        match renamed {
            Ok(root) => roots[index] = root,
            Err(_) => {
                if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                    dialog.error = Some(Message::SettingsAgentRootsInvalid);
                }
                cx.notify();
                return;
            }
        }
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.rename_target = None;
        }
        self.commit_agent_roots_candidate(roots, window, cx);
    }

    /// 能力开关只改授权事实；提交成功后才推进运行值。
    pub(super) fn set_agent_root_capabilities(
        &mut self,
        id: slterm_settings::AgentRootId,
        write: bool,
        terminal: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.agent_roots_dialog.as_ref()
            && dialog.busy
        {
            return;
        }
        let mut roots = self.custom_agent_roots.clone();
        let Some(index) = roots.iter().position(|root| root.id() == id) else {
            return;
        };
        let capabilities = slterm_settings::AgentRootCapabilities { write, terminal };
        roots[index] = roots[index].clone().with_capabilities(capabilities);
        self.commit_agent_roots_candidate(roots, window, cx);
    }

    /// 内置根写开关：保存成功才采纳运行值、推进授权代次并写审计。
    pub(super) fn set_builtin_agent_root_write(
        &mut self,
        id: slterm_settings::AgentRootId,
        write: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.agent_roots_loaded {
            return;
        }
        let generation = match self.agent_roots_dialog.as_ref() {
            Some(dialog) if dialog.busy => return,
            Some(dialog) => Some(dialog.generation),
            None => None,
        };
        let mut writes = self.builtin_agent_root_writes.clone();
        if write {
            writes.insert(id, true);
        } else {
            writes.remove(&id);
        }
        if writes == self.builtin_agent_root_writes {
            return;
        }
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let dirs = self.agent_global_dirs.clone().unwrap_or_default();
        let roots = self.custom_agent_roots.clone();
        let task = TaskId::AgentRootsSave;
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
        }
        cx.notify();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let save_override = self.builtin_agent_root_writes_save_for_test.clone();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let saved = executor.spawn(async move {
                    let persisted = {
                        #[cfg(all(test, feature = "gpui-test-support"))]
                        {
                            if let Some(save) = save_override {
                                save(&writes)
                            } else {
                                crate::agent_root_service::save_builtin_agent_root_writes(&writes)
                            }
                        }
                        #[cfg(not(all(test, feature = "gpui-test-support")))]
                        {
                            crate::agent_root_service::save_builtin_agent_root_writes(&writes)
                        }
                    };
                    persisted.map_err(|error| {
                        log::warn!("内置 Agent 根写能力保存失败: {error}");
                        AgentRootsCommitError::Save
                    })?;
                    let (registry, unresolved, missing_roots) =
                        crate::agent_root_service::build_agent_root_registry_with_capabilities(
                            &dirs, &roots, &writes,
                        );
                    Ok((
                        id,
                        writes,
                        dirs,
                        roots,
                        crate::agent_root_service::ValidatedAgentRoots {
                            registry,
                            missing_roots,
                            unresolved_roots: unresolved,
                        },
                    ))
                });
                cx.spawn(async move |this, cx| {
                    let result = saved.await;
                    let _ = window_handle.update(cx, |_, _window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            if generation.is_some_and(|generation| {
                                !root.agent_roots_dialog_is_current(generation)
                            }) {
                                return;
                            }
                            root.tasks.complete(task);
                            root.finish_builtin_agent_root_write(result, cx);
                        });
                    });
                })
            });
        if registration.is_err()
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.busy = false;
        }
    }

    fn finish_builtin_agent_root_write(
        &mut self,
        result: Result<BuiltinAgentRootWriteCommit, AgentRootsCommitError>,
        cx: &mut Context<'_, Self>,
    ) {
        match result {
            Ok((_id, writes, dirs, roots, validated)) => {
                self.builtin_agent_root_writes = writes;
                self.apply_custom_agent_root_change(
                    dirs,
                    roots,
                    validated.registry,
                    validated.missing_roots,
                    validated.unresolved_roots,
                    cx,
                );
                if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.error = None;
                }
            }
            Err(error) => {
                crate::audit::record(crate::audit::AuditEvent::new(
                    "agent_root_capability",
                    "settings_agent_roots",
                    crate::audit::AuditResult::Error,
                ));
                if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.error = Some(match error {
                        AgentRootsCommitError::Save => Message::SettingsAgentRootsSaveFailed,
                        _ => Message::SettingsAgentRootsInvalid,
                    });
                }
            }
        }
        cx.notify();
    }

    /// 删除入口第一步：捕获根名、路径、能力与运行时清单并显示确认面。
    pub(super) fn request_delete_agent_root(
        &mut self,
        id: slterm_settings::AgentRootId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root) = self.custom_agent_roots.iter().find(|root| root.id() == id) else {
            return;
        };
        let confirm = AgentRootDeleteConfirm {
            id,
            display_name: root.display_name().to_owned(),
            path: root.path().to_owned(),
            write: root.capabilities().write,
            terminal: root.capabilities().terminal,
            runtime_names: self.agent_files_config.runtime_names(id).to_vec(),
        };
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = Some(confirm);
            dialog.error = None;
        }
        cx.notify();
    }

    /// 删除入口第二步：确认面显式确认后才提交候选。
    pub(super) fn delete_agent_root(
        &mut self,
        id: slterm_settings::AgentRootId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.agent_roots_dialog.as_ref() {
            if dialog.busy {
                return;
            }
            if dialog
                .delete_confirm
                .as_ref()
                .is_none_or(|confirm| confirm.id != id)
            {
                return;
            }
        } else {
            return;
        }
        let mut roots = self.custom_agent_roots.clone();
        roots.retain(|root| root.id() != id);
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = None;
            if dialog.rename_target == Some(id) {
                dialog.rename_target = None;
            }
        }
        self.commit_agent_roots_candidate(roots, window, cx);
    }

    fn cancel_delete_agent_root(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = None;
        }
        cx.notify();
    }

    /// 展开某个自定义根的运行时清单编辑面；清单按根身份保存。
    pub(super) fn begin_agent_root_runtime(
        &mut self,
        id: slterm_settings::AgentRootId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .agent_roots_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.busy)
        {
            return;
        }
        if !self.custom_agent_roots.iter().any(|root| root.id() == id) {
            return;
        }
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.delete_confirm = None;
        }
        let Some(dialog) = self.agent_roots_dialog.as_mut() else {
            return;
        };
        dialog.runtime_target = Some(id);
        dialog.error = None;
        dialog
            .runtime_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    pub(super) fn close_agent_root_runtime(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.runtime_target = None;
            dialog.error = None;
        }
        cx.notify();
    }

    /// 运行时清单编辑前统一 ready 门禁；未就绪时在对话框就近显示原因。
    fn reject_agent_root_runtime_edit(&mut self, cx: &mut Context<'_, Self>) -> Option<Message> {
        let reason = self.agent_files_config_block_reason()?;
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.error = Some(reason);
        }
        cx.notify();
        Some(reason)
    }

    /// 添加运行时清单项：与内置根共用同一形状/唯一性校验与写通道。
    pub(super) fn add_agent_root_runtime_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.reject_agent_root_runtime_edit(cx).is_some() {
            return;
        }
        let Some(dialog) = self.agent_roots_dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let Some(root_id) = dialog.runtime_target else {
            return;
        };
        let name = dialog.runtime_input.read(cx).value().trim().to_owned();
        if slterm_settings::validate_agent_name(&name).is_err() {
            if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                dialog.error = Some(Message::SettingsAgentFilesInvalidName);
            }
            cx.notify();
            return;
        }
        let mut candidate = self.agent_files_config.clone();
        let mut names = candidate.runtime_names(root_id).to_vec();
        names.push(name);
        if slterm_settings::validate_agent_name_list(&names).is_err() {
            if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                dialog.error = Some(Message::SettingsAgentFilesDuplicateName);
            }
            cx.notify();
            return;
        }
        candidate.set_runtime_names(root_id, names);
        if self.commit_agent_files_config(candidate, cx) {
            if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                dialog.error = None;
                dialog
                    .runtime_input
                    .update(cx, |state, cx| state.set_value("", window, cx));
            }
        } else if let Some(reason) = self.agent_files_config_block_reason()
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.error = Some(reason);
        }
        cx.notify();
    }

    /// 恢复当前自定义根的运行时清单默认；不清除其他根或 CLI 配置。
    pub(super) fn reset_agent_root_runtime(&mut self, cx: &mut Context<'_, Self>) {
        if self.reject_agent_root_runtime_edit(cx).is_some() {
            return;
        }
        let Some(root_id) = self
            .agent_roots_dialog
            .as_ref()
            .and_then(|dialog| dialog.runtime_target)
        else {
            return;
        };
        let mut candidate = self.agent_files_config.clone();
        candidate.reset_runtime_names(root_id);
        if self.commit_agent_files_config(candidate, cx)
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.error = None;
        }
        cx.notify();
    }

    pub(super) fn remove_agent_root_runtime_name(
        &mut self,
        name: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.reject_agent_root_runtime_edit(cx).is_some() {
            return;
        }
        let Some(root_id) = self
            .agent_roots_dialog
            .as_ref()
            .and_then(|dialog| dialog.runtime_target)
        else {
            return;
        };
        let mut candidate = self.agent_files_config.clone();
        let mut names = candidate.runtime_names(root_id).to_vec();
        names.retain(|candidate| candidate != &name);
        candidate.set_runtime_names(root_id, names);
        if self.commit_agent_files_config(candidate, cx)
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.error = None;
        }
        cx.notify();
    }

    /// 统一候选提交：后台真实目录查重 + 统一设置写通道，成功才采纳。
    fn commit_agent_roots_candidate(
        &mut self,
        roots: Vec<AgentRoot>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.agent_roots_dialog.as_ref() else {
            return;
        };
        let generation = dialog.generation;
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let known_dirs = self.agent_global_dirs.clone();
        let preserved_missing = self.missing_agent_roots.clone();
        let preserved_unresolved = self.unresolved_root_identities.clone();
        let preserved_raw = self
            .unresolved_agent_roots
            .iter()
            .filter(|entry| entry.has_raw_entry())
            .cloned()
            .collect::<Vec<_>>();
        let task = TaskId::AgentRootsSave;
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
        }
        cx.notify();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let save_override = self.agent_roots_save_for_test.clone();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let saved = executor.spawn(async move {
                    let dirs = known_dirs.unwrap_or_else(crate::agent_dirs::agent_global_dirs);
                    let validated = crate::agent_root_service::validate_agent_roots_tolerant(
                        &dirs,
                        &roots,
                        &preserved_missing,
                        &preserved_unresolved,
                    )
                    .map_err(|error| match error {
                        crate::agent_root_service::AgentRootsValidationError::Duplicate => {
                            AgentRootsCommitError::Duplicate
                        }
                        crate::agent_root_service::AgentRootsValidationError::DuplicateBuiltin => {
                            AgentRootsCommitError::DuplicateBuiltin
                        }
                        crate::agent_root_service::AgentRootsValidationError::Invalid => {
                            AgentRootsCommitError::Invalid
                        }
                    })?;
                    let persisted = {
                        #[cfg(all(test, feature = "gpui-test-support"))]
                        {
                            if let Some(save) = save_override {
                                save(&roots)
                            } else {
                                crate::agent_root_service::save_agent_roots_preserving(
                                    &roots,
                                    &preserved_raw,
                                )
                            }
                        }
                        #[cfg(not(all(test, feature = "gpui-test-support")))]
                        {
                            crate::agent_root_service::save_agent_roots_preserving(
                                &roots,
                                &preserved_raw,
                            )
                        }
                    };
                    persisted.map_err(|error| {
                        log::warn!("Agent 根保存失败: {error}");
                        AgentRootsCommitError::Save
                    })?;
                    Ok((dirs, roots, validated))
                });
                cx.spawn(async move |this, cx| {
                    let result = saved.await;
                    let _ = window_handle.update(cx, |_, _window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            if !root.agent_roots_dialog_is_current(generation) {
                                return;
                            }
                            root.tasks.complete(task);
                            root.finish_agent_roots_commit(result, cx);
                        });
                    });
                })
            });
        if registration.is_err()
            && let Some(dialog) = self.agent_roots_dialog.as_mut()
        {
            dialog.busy = false;
        }
    }

    fn finish_agent_roots_commit(
        &mut self,
        result: Result<
            (
                Vec<crate::agent_dirs::AgentGlobalDir>,
                Vec<AgentRoot>,
                crate::agent_root_service::ValidatedAgentRoots,
            ),
            AgentRootsCommitError,
        >,
        cx: &mut Context<'_, Self>,
    ) {
        match result {
            Ok((dirs, roots, validated)) => {
                let removed = self
                    .custom_agent_roots
                    .iter()
                    .filter(|root| !roots.iter().any(|next| next.id() == root.id()))
                    .map(|root| root.id())
                    .collect::<Vec<_>>();
                let unresolved_from_roots = validated.unresolved_roots.clone();
                let missing_roots = validated.missing_roots.clone();
                self.apply_custom_agent_root_change(
                    dirs,
                    roots,
                    validated.registry,
                    missing_roots,
                    unresolved_from_roots,
                    cx,
                );
                if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.error = None;
                    if dialog
                        .runtime_target
                        .is_some_and(|id| removed.contains(&id))
                    {
                        dialog.runtime_target = None;
                    }
                    if dialog.rename_target.is_some_and(|id| removed.contains(&id)) {
                        dialog.rename_target = None;
                    }
                }
                self.reconcile_fs_watch();
            }
            Err(error) => {
                crate::audit::record(crate::audit::AuditEvent::new(
                    "agent_root_capability",
                    "settings_agent_roots",
                    crate::audit::AuditResult::Error,
                ));
                if let Some(dialog) = self.agent_roots_dialog.as_mut() {
                    dialog.busy = false;
                    dialog.error = Some(match error {
                        AgentRootsCommitError::Duplicate => Message::SettingsAgentRootsDuplicate,
                        AgentRootsCommitError::DuplicateBuiltin => {
                            Message::SettingsAgentRootsDuplicateBuiltin
                        }
                        AgentRootsCommitError::Invalid => Message::SettingsAgentRootsInvalid,
                        AgentRootsCommitError::Save => Message::SettingsAgentRootsSaveFailed,
                    });
                }
            }
        }
        cx.notify();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_roots_dialog_busy_for_test(&mut self, busy: bool) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            dialog.busy = busy;
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn agent_roots_runtime_input_value_for_test(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        self.agent_roots_dialog
            .as_ref()
            .map(|dialog| dialog.runtime_input.read(cx).value().to_string())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn agent_roots_dialog_error_for_test(&self) -> Option<Message> {
        self.agent_roots_dialog
            .as_ref()
            .and_then(|dialog| dialog.error)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn agent_roots_dialog_generation_for_test(&self) -> Option<u64> {
        self.agent_roots_dialog
            .as_ref()
            .map(|dialog| dialog.generation)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_root_rename_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            let text = text.to_owned();
            dialog
                .rename
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_root_runtime_input_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.agent_roots_dialog.as_mut() {
            let text = text.to_owned();
            dialog
                .runtime_input
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    pub(super) fn render_agent_roots_dialog(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let dialog = self.agent_roots_dialog.as_ref()?;
        let locked = dialog.busy;
        let files_block = self.agent_files_config_block_reason();
        let files_ready = files_block.is_none();
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mut body = div().flex().flex_col().gap_3().child(
            div()
                .text_sm()
                .child(language.text(Message::SettingsAgentRootsTitle)),
        );
        if self.agent_roots_error.is_some() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .debug_selector(|| "agent-roots-load-error".to_owned())
                    .child(language.text(Message::SettingsAgentRootsLoadFailed)),
            );
        }
        if !self.unresolved_agent_roots.is_empty() {
            let mut unresolved = div()
                .flex()
                .flex_col()
                .gap_1()
                .debug_selector(|| "agent-roots-unresolved".to_owned());
            unresolved = unresolved.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(language.text(Message::SettingsAgentRootsUnresolved)),
            );
            for (index, root) in self.unresolved_agent_roots.iter().enumerate() {
                let label = root
                    .display_name()
                    .map(str::to_owned)
                    .or_else(|| root.path().map(str::to_owned))
                    .or_else(|| root.id().map(|id| id.to_string()))
                    .unwrap_or_default();
                unresolved = unresolved.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .debug_selector(move || format!("agent-roots-unresolved-{index}"))
                        .child(label),
                );
            }
            body = body.child(unresolved);
        }
        let builtin_rows = self
            .agent_roots_base
            .existing
            .iter()
            .filter(|root| root.cli_id.is_some())
            .cloned()
            .collect::<Vec<_>>();
        if !builtin_rows.is_empty() {
            let mut section = div().flex().flex_col().gap_1().child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsAgentRootsBuiltin)),
            );
            // 内置根可嵌套：祖先根的写能力覆盖嵌套子树，需在对话框明确提示。
            let builtin_nested = builtin_rows.iter().any(|outer| {
                builtin_rows.iter().any(|inner| {
                    outer.path != inner.path
                        && slterm_path::lexical_covers(outer.path.as_path(), inner.path.as_path())
                })
            });
            if builtin_nested {
                section = section.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .debug_selector(|| "agent-roots-builtin-nested-hint".to_owned())
                        .child(language.text(Message::SettingsAgentRootsBuiltinNestedHint)),
                );
            }
            for (index, view) in builtin_rows.iter().enumerate() {
                let id = view.root_id;
                // 开关反映该根自身的持久设置；祖先覆盖由上方提示说明。
                let write_enabled = self
                    .builtin_agent_root_writes
                    .get(&id)
                    .copied()
                    .unwrap_or(false);
                let path = view.path.as_path().to_string_lossy().into_owned();
                section = section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .py_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .debug_selector(move || format!("agent-root-builtin-row-{index}"))
                                .child(div().text_sm().child(view.display_name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(path),
                                ),
                        )
                        .child(agent_root_toggle(
                            cx,
                            format!("agent-root-builtin-write-{index}"),
                            language.text(Message::SettingsAgentRootsWrite),
                            write_enabled,
                            locked,
                            move |root, window, cx| {
                                root.set_builtin_agent_root_write(id, !write_enabled, window, cx);
                            },
                        )),
                );
            }
            body = body.child(section);
        }
        if self.custom_agent_roots.is_empty() && self.unresolved_agent_roots.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsAgentRootsEmpty)),
            );
        }
        let mut rows = div().flex().flex_col().gap_2();
        for (index, root) in self.custom_agent_roots.iter().enumerate() {
            let id = root.id();
            let capabilities = root.capabilities();
            let row = div()
                .flex()
                .flex_col()
                .gap_1()
                .py_1()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .debug_selector(move || format!("agent-root-row-{index}"))
                        .child(div().text_sm().child(root.display_name().to_owned()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(root.path().to_owned()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(agent_root_toggle(
                            cx,
                            format!("agent-root-write-{index}"),
                            language.text(Message::SettingsAgentRootsWrite),
                            capabilities.write,
                            locked,
                            move |root, window, cx| {
                                root.set_agent_root_capabilities(
                                    id,
                                    !capabilities.write,
                                    capabilities.terminal,
                                    window,
                                    cx,
                                );
                            },
                        ))
                        .child(agent_root_toggle(
                            cx,
                            format!("agent-root-terminal-{index}"),
                            language.text(Message::SettingsAgentRootsTerminal),
                            capabilities.terminal,
                            locked,
                            move |root, window, cx| {
                                root.set_agent_root_capabilities(
                                    id,
                                    capabilities.write,
                                    !capabilities.terminal,
                                    window,
                                    cx,
                                );
                            },
                        ))
                        .child(agent_root_action(
                            cx,
                            format!("agent-root-rename-{index}"),
                            language.text(Message::SettingsAgentRootsRename),
                            cx.theme().muted_foreground,
                            locked,
                            move |root, window, cx| {
                                root.begin_agent_root_rename(id, window, cx);
                            },
                        ))
                        .child(agent_root_action(
                            cx,
                            format!("agent-root-runtime-{index}"),
                            language.text(Message::SettingsAgentRootsRuntime),
                            cx.theme().muted_foreground,
                            locked,
                            move |root, window, cx| {
                                root.begin_agent_root_runtime(id, window, cx);
                            },
                        ))
                        .child(agent_root_action(
                            cx,
                            format!("agent-root-relocate-{index}"),
                            language.text(Message::SettingsAgentRootsChangePath),
                            cx.theme().muted_foreground,
                            locked,
                            move |root, window, cx| {
                                root.start_agent_root_pick(Some(id), window, cx);
                            },
                        ))
                        .child(agent_root_action(
                            cx,
                            format!("agent-root-delete-{index}"),
                            language.text(Message::SettingsAgentRootsDelete),
                            cx.theme().danger,
                            locked,
                            move |root, _window, cx| {
                                root.request_delete_agent_root(id, cx);
                            },
                        )),
                );
            rows = rows.child(row);
        }
        body = body.child(rows);
        if let Some(confirm) = &dialog.delete_confirm {
            let mut capabilities = Vec::new();
            if confirm.write {
                capabilities.push(
                    language
                        .text(Message::SettingsAgentRootsDeleteConfirmCapabilityWrite)
                        .to_owned(),
                );
            }
            if confirm.terminal {
                capabilities.push(
                    language
                        .text(Message::SettingsAgentRootsDeleteConfirmCapabilityTerminal)
                        .to_owned(),
                );
            }
            let capabilities = if capabilities.is_empty() {
                language
                    .text(Message::SettingsAgentRootsDeleteConfirmCapabilityNone)
                    .to_owned()
            } else {
                capabilities.join(", ")
            };
            let runtime = if confirm.runtime_names.is_empty() {
                language
                    .text(Message::SettingsAgentRootsDeleteConfirmRuntimeNone)
                    .to_owned()
            } else {
                confirm.runtime_names.join(", ")
            };
            let id = confirm.id;
            body = body.child(
                div()
                    .debug_selector(|| "agent-root-delete-confirm-panel".to_owned())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().danger.opacity(0.6))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(language.text(Message::SettingsAgentRootsDeleteConfirmTitle)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::SettingsAgentRootsDeleteConfirmBody)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agent-root-delete-detail-name".to_owned())
                            .text_xs()
                            .child(language.format(
                                Message::SettingsAgentRootsDeleteConfirmName,
                                &[("name", confirm.display_name.as_str())],
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agent-root-delete-detail-path".to_owned())
                            .text_xs()
                            .child(language.format(
                                Message::SettingsAgentRootsDeleteConfirmPath,
                                &[("path", confirm.path.as_str())],
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agent-root-delete-detail-capabilities".to_owned())
                            .text_xs()
                            .child(language.format(
                                Message::SettingsAgentRootsDeleteConfirmCapabilities,
                                &[("list", capabilities.as_str())],
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "agent-root-delete-detail-runtime".to_owned())
                            .text_xs()
                            .child(language.format(
                                Message::SettingsAgentRootsDeleteConfirmRuntime,
                                &[("list", runtime.as_str())],
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(agent_root_action(
                                cx,
                                "agent-root-delete-confirm".to_owned(),
                                language.text(Message::SettingsAgentRootsDeleteConfirmAccept),
                                cx.theme().danger,
                                locked,
                                move |root, window, cx| {
                                    root.delete_agent_root(id, window, cx);
                                },
                            ))
                            .child(agent_root_action(
                                cx,
                                "agent-root-delete-cancel".to_owned(),
                                language.text(Message::SettingsAgentRootsDeleteConfirmCancel),
                                cx.theme().foreground,
                                locked,
                                move |root, _window, cx| {
                                    root.cancel_delete_agent_root(cx);
                                },
                            )),
                    ),
            );
        }
        if let Some(root_id) = dialog.runtime_target {
            let names = self.agent_files_config.runtime_names(root_id).to_vec();
            let mut chips = div().flex().flex_wrap().gap_1();
            for (index, name) in names.iter().enumerate() {
                let name = name.clone();
                chips = chips.child(
                    div()
                        .id(gpui::ElementId::Name(
                            format!("agent-root-runtime-chip-{index}").into(),
                        ))
                        .debug_selector(move || format!("agent-root-runtime-chip-{index}"))
                        .px_2()
                        .h(ui::px(20.0))
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(name.clone())
                        .child(
                            div()
                                .id(gpui::ElementId::Name(
                                    format!("agent-root-runtime-remove-{index}").into(),
                                ))
                                .debug_selector(move || {
                                    format!("agent-root-runtime-remove-{index}")
                                })
                                .when(files_ready && !locked, |element| {
                                    element.cursor_pointer().on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |root, _, _, cx| {
                                            cx.stop_propagation();
                                            root.remove_agent_root_runtime_name(name.clone(), cx);
                                        }),
                                    )
                                })
                                .text_color(cx.theme().muted_foreground)
                                .child("×"),
                        ),
                );
            }
            if names.is_empty() {
                chips = chips.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.text(Message::SettingsAgentFilesEmpty)),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .debug_selector(|| "agent-root-runtime-editor".to_owned())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(Message::SettingsAgentFilesRuntimeHint)),
                            )
                            .child(
                                div()
                                    .id("agent-root-runtime-reset")
                                    .debug_selector(|| "agent-root-runtime-reset".to_owned())
                                    .px_1()
                                    .text_xs()
                                    .when(files_ready && !locked, |element| {
                                        element.cursor_pointer().on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|root, _, _, cx| {
                                                root.reset_agent_root_runtime(cx);
                                            }),
                                        )
                                    })
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(Message::SettingsAgentFilesResetRuntime)),
                            )
                            .child(
                                div()
                                    .id("agent-root-runtime-close")
                                    .debug_selector(|| "agent-root-runtime-close".to_owned())
                                    .px_1()
                                    .text_xs()
                                    .when(!locked, |element| {
                                        element.cursor_pointer().on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|root, _, _, cx| {
                                                root.close_agent_root_runtime(cx);
                                            }),
                                        )
                                    })
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(Message::SettingsAgentRootsRenameCancel)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(ui::px(200.0))
                                    .debug_selector(|| "agent-root-runtime-input".to_owned())
                                    .child(Input::new(&dialog.runtime_input)),
                            )
                            .child(agent_root_action(
                                cx,
                                "agent-root-runtime-add".to_owned(),
                                language.text(Message::SettingsAgentFilesAdd),
                                cx.theme().accent,
                                locked || !files_ready,
                                |root, window, cx| root.add_agent_root_runtime_name(window, cx),
                            )),
                    )
                    .when_some(files_block, |element, reason| {
                        element.child(
                            div()
                                .debug_selector(|| "agent-root-runtime-blocked".to_owned())
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(language.text(reason)),
                        )
                    })
                    .child(chips),
            );
        }
        if dialog.rename_target.is_some() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Input::new(&dialog.rename))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_3()
                            .child(agent_root_action(
                                cx,
                                "agent-root-rename-cancel".to_owned(),
                                language.text(Message::SettingsAgentRootsRenameCancel),
                                cx.theme().muted_foreground,
                                locked,
                                |root, _window, cx| root.cancel_agent_root_rename(cx),
                            ))
                            .child(agent_root_action(
                                cx,
                                "agent-root-rename-save".to_owned(),
                                language.text(Message::SettingsAgentRootsRenameSave),
                                cx.theme().accent,
                                locked,
                                |root, window, cx| root.save_agent_root_rename(window, cx),
                            )),
                    ),
            );
        }
        if let Some(message) = dialog.error {
            body = body.child(
                div()
                    .debug_selector(|| "agent-roots-error".to_owned())
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(language.text(message)),
            );
        }
        let mut actions = div().flex().flex_row().justify_end().items_center().gap_3();
        if dialog.busy || !self.agent_roots_loaded {
            actions = actions.child(
                div()
                    .debug_selector(|| "agent-roots-busy".to_owned())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsAgentRootsBusy)),
            );
        } else {
            actions = actions.child(agent_root_action(
                cx,
                "agent-root-add".to_owned(),
                language.text(Message::SettingsAgentRootsAdd),
                cx.theme().accent,
                false,
                |root, window, cx| root.start_agent_root_pick(None, window, cx),
            ));
        }
        actions = actions.child(agent_root_action(
            cx,
            "agent-roots-close".to_owned(),
            language.text(Message::EditorCancel),
            cx.theme().foreground,
            locked,
            |root, window, cx| {
                if let Err(error) = root.close_agent_roots_dialog(window, cx) {
                    log::warn!("Agent 根对话框关闭失败: {error:?}");
                }
            },
        ));
        body = body.child(actions);
        let dialog_element = div()
            .debug_selector(|| "agent-roots-dialog".to_owned())
            .track_focus(&dialog.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.close_agent_roots_dialog(window, cx)
                {
                    log::warn!("Agent 根对话框关闭失败: {error:?}");
                }
            }))
            .w(ui::px(620.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(body);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(90.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dialog_element),
                )
                .into_any_element(),
        )
    }
}

fn agent_root_toggle(
    cx: &Context<'_, AppRoot>,
    id: String,
    label: &'static str,
    enabled: bool,
    disabled: bool,
    action: impl Fn(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) + 'static,
) -> AnyElement {
    let element = div()
        .id(gpui::ElementId::Name(id.clone().into()))
        .debug_selector(move || id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .text_xs()
        .text_color(if disabled {
            cx.theme().muted_foreground
        } else if enabled {
            cx.theme().accent
        } else {
            cx.theme().muted_foreground
        })
        .child(if enabled { "✓" } else { "–" })
        .child(label);
    if disabled {
        element.into_any_element()
    } else {
        element
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    action(root, window, cx);
                }),
            )
            .into_any_element()
    }
}

fn agent_root_action(
    cx: &Context<'_, AppRoot>,
    id: String,
    label: &'static str,
    color: gpui::Hsla,
    disabled: bool,
    action: impl Fn(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) + 'static,
) -> AnyElement {
    let element = div()
        .id(gpui::ElementId::Name(id.clone().into()))
        .debug_selector(move || id)
        .px_1()
        .text_xs()
        .text_color(if disabled {
            cx.theme().muted_foreground
        } else {
            color
        })
        .child(label);
    if disabled {
        element.into_any_element()
    } else {
        element
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    action(root, window, cx);
                }),
            )
            .into_any_element()
    }
}

fn agent_root_default_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(64).collect())
        .unwrap_or_else(|| "Custom root".to_owned())
}
