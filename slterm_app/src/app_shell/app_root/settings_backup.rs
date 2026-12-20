//! 设置页加密备份：导出（类别、口令、后台原子写）与恢复登记。
//!
//! 设置取运行态白名单投影，工作区经唯一写线程收集持久事实；恢复只做
//! 选择、解密预览与维护请求登记，实际替换在启动维护期执行。口令只在
//! 本次任务内存中存在，失败与成功都不进入日志或通知正文。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use super::task_service::{CancellationToken, TaskId};
use crate::encrypted_backup::workspace::{
    WorkspaceCapture, WorkspaceGeometryBackup, WorkspaceViewStateBackup, capture_workspace,
};
use crate::encrypted_backup::{
    BackupArchive, BackupCategory, BackupSelection, MIN_PASSPHRASE_CHARS,
};
use crate::i18n::Message;

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn hooks_layer_file_name(layer: crate::ai_hook::draft_host::HooksDraftLayer) -> String {
    use crate::ai_hook::draft_host::HooksDraftLayer;
    match layer {
        HooksDraftLayer::User => "settings.json".to_owned(),
        HooksDraftLayer::Project(_) => ".claude/settings.json".to_owned(),
        HooksDraftLayer::Local(_) => ".claude/settings.local.json".to_owned(),
    }
}

/// 恢复文件读取上限：与归档明文上限一致。
const MAX_BACKUP_BYTES: u64 = 64 * 1024 * 1024;

enum RestorePhase {
    None,
    Picking,
    Passphrase(Vec<u8>),
    Opening,
    Preview(BackupArchive),
    Staging,
    Staged { request_id: String },
}

pub(super) struct BackupDialog {
    /// 对话框实例代次；旧实例的异步回执必须丢弃。
    generation: u64,
    selection: BackupSelection,
    /// 脏正文预检的逐文件说明；错误标题之外的可见原因。
    dirty_detail: Option<String>,
    /// 恢复预览中的类别选择；只允许归档实际包含的类别。
    restore_selection: BackupSelection,
    passphrase: Entity<InputState>,
    phase: RestorePhase,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
    busy: bool,
    error: Option<Message>,
    /// 可撤回恢复点身份；只显示已应用且未撤回的材料。
    recovery_points: Vec<String>,
    /// 恢复点列表加载状态；失败必须显形，不能伪装成「无」。
    recovery_points_state: RecoveryPointsState,
    undo_message: Option<Message>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RecoveryPointsState {
    #[default]
    Loading,
    Loaded,
    Failed,
}

impl AppRoot {
    pub(super) fn open_backup_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.ensure_not_closing().is_err() {
            return Ok(());
        }
        if self.backup_dialog.is_some() {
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
        let passphrase = cx.new(|cx| InputState::new(window, cx));
        let generation = self.next_settings_dialog_generation();
        self.backup_dialog = Some(BackupDialog {
            generation,
            selection: BackupSelection::default(),
            dirty_detail: None,
            restore_selection: BackupSelection::from_categories([]),
            passphrase,
            phase: RestorePhase::None,
            focus_handle,
            registration,
            busy: false,
            error: None,
            recovery_points: Vec::new(),
            recovery_points_state: RecoveryPointsState::Loading,
            undo_message: None,
        });
        cx.notify();
        self.start_load_recovery_points(window, cx);
        Ok(())
    }

    /// 打开对话框即后台列出可撤回恢复点；无 writer 时明确失败。
    fn start_load_recovery_points(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(writer) = self.project_writer.clone() else {
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.recovery_points_state = RecoveryPointsState::Failed;
            }
            cx.notify();
            return;
        };
        if self.tasks.is_registered(TaskId::BackupUndo) {
            return;
        }
        let Some(generation) = self.backup_dialog.as_ref().map(|dialog| dialog.generation) else {
            return;
        };
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.recovery_points_state = RecoveryPointsState::Loading;
        }
        cx.notify();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupUndo;
        let future = {
            let listed = executor.spawn(async move {
                writer
                    .list_recovery_points()
                    .map_err(|error| format!("列出恢复点失败: {error}"))?
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .map_err(|_| "列出恢复点超时".to_owned())?
            });
            cx.spawn(async move |this, cx| {
                let listed = listed.await;
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        if let Some(dialog) = root.backup_dialog.as_mut() {
                            match listed {
                                Ok(points) => {
                                    dialog.recovery_points = points;
                                    dialog.recovery_points_state = RecoveryPointsState::Loaded;
                                }
                                Err(error) => {
                                    log::warn!("恢复点列表加载失败: {error}");
                                    dialog.recovery_points_state = RecoveryPointsState::Failed;
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err()
            && let Some(dialog) = self.backup_dialog.as_mut()
        {
            dialog.recovery_points_state = RecoveryPointsState::Failed;
            cx.notify();
        }
    }

    /// 撤回入口：后台登记维护请求，成功即从可撤回列表移除。
    pub(super) fn start_backup_undo(
        &mut self,
        point_id: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(writer) = self.project_writer.clone() else {
            self.set_backup_error(Message::BackupUnavailable, cx);
            return;
        };
        let Some(generation) = self.backup_dialog.as_ref().map(|dialog| dialog.generation) else {
            return;
        };
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupUndo;
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.error = None;
            dialog.undo_message = None;
        }
        cx.notify();
        let point_id_for_retain = point_id.clone();
        let future = {
            let staged = executor.spawn(async move {
                writer
                    .stage_backup_undo(&point_id)
                    .map_err(|error| format!("登记撤回失败: {error}"))?
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .map_err(|_| "登记撤回超时".to_owned())?
            });
            cx.spawn(async move |this, cx| {
                let staged = staged.await;
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        let removed = match staged {
                            Ok(_) => true,
                            Err(error) => {
                                log::warn!("撤回登记失败: {error}");
                                false
                            }
                        };
                        if let Some(dialog) = root.backup_dialog.as_mut() {
                            if removed {
                                dialog
                                    .recovery_points
                                    .retain(|id| id != &point_id_for_retain);
                                dialog.undo_message = Some(Message::BackupUndoStaged);
                            } else {
                                dialog.error = Some(Message::BackupRestoreFailed);
                            }
                        }
                        cx.notify();
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("撤回任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.error = Some(Message::BackupRestoreFailed);
                cx.notify();
            }
        }
    }

    pub(super) fn close_backup_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(dialog) = self.backup_dialog.take() else {
            return Ok(());
        };
        if let Err(error) = self.focus_manager.close_modal(window, cx) {
            self.backup_dialog = Some(dialog);
            cx.notify();
            return Err(error.into());
        }
        if let Err(error) = self.focus_manager.unregister(dialog.registration.token()) {
            let token = dialog.registration.token();
            let _ = self.focus_manager.open_modal(
                self.focus_manager.workspace_token(),
                self.focus_manager.workspace_token(),
                token,
                window,
                cx,
            );
            self.backup_dialog = Some(dialog);
            cx.notify();
            return Err(error.into());
        }
        for task in [
            TaskId::BackupUndo,
            TaskId::BackupExport,
            TaskId::BackupRestore,
            TaskId::BackupDiscardStaged,
        ] {
            self.tasks.cancel(task);
        }
        cx.notify();
        Ok(())
    }

    /// 类别切换保持至少一个选中；恢复预览时改恢复选择集。
    pub(super) fn toggle_backup_category(
        &mut self,
        category: BackupCategory,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        let in_preview = matches!(dialog.phase, RestorePhase::Preview(_));
        if in_preview {
            let allowed = match &dialog.phase {
                RestorePhase::Preview(archive) => archive.manifest.categories.contains(&category),
                _ => false,
            };
            if !allowed {
                return;
            }
        }
        let current = if in_preview {
            dialog.restore_selection
        } else {
            dialog.selection
        };
        let mut candidate = current;
        candidate.set(category, !current.get(category));
        if candidate.is_empty() {
            return;
        }
        if in_preview {
            dialog.restore_selection = candidate;
        } else {
            dialog.selection = candidate;
        }
        dialog.error = None;
        cx.notify();
    }

    fn set_backup_error(&mut self, message: Message, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.busy = false;
            dialog.error = Some(message);
            dialog.dirty_detail = None;
        }
        cx.notify();
    }

    fn set_backup_blocked_error(
        &mut self,
        message: Message,
        detail: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.busy = false;
            dialog.error = Some(message);
            dialog.dirty_detail = Some(detail);
        }
        cx.notify();
    }

    /// 导出入口：任务在后台完成收集、密封、目标选择与原子写。
    pub(super) fn start_backup_export(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.backup_dialog.as_ref() else {
            return;
        };
        if dialog.busy || !matches!(dialog.phase, RestorePhase::None) {
            return;
        }
        if self.ensure_not_closing().is_err() {
            return;
        }
        let generation = dialog.generation;
        let passphrase_input = dialog.passphrase.clone();
        let selection = dialog.selection;
        let passphrase = passphrase_input.read(cx).value().to_string();
        if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
            self.set_backup_error(Message::BackupPassphraseShort, cx);
            return;
        }
        let Some(writer) = self.project_writer.clone() else {
            self.set_backup_error(Message::BackupUnavailable, cx);
            return;
        };
        let settings = crate::settings_transfer::export_json(
            &crate::settings_transfer::export_settings(self.settings.values()),
        );
        let machine_key = self.machine_key.clone();
        let windows = self.windows.clone();
        let owner = crate::windowing::focus::window_hwnd(cx);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupExport;
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
        }
        cx.notify();
        let future = {
            let written = executor.spawn(async move {
                let parts = writer
                    .collect_workspace_parts(&machine_key)
                    .map_err(|error| format!("收集工作区失败: {error}"))?
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .map_err(|_| "收集工作区超时".to_owned())??;
                let workspace = capture_workspace(WorkspaceCapture {
                    snapshot: &parts.snapshot,
                    view_states: parts
                        .view_states
                        .into_iter()
                        .map(|(view_key, state)| WorkspaceViewStateBackup { view_key, state })
                        .collect(),
                    sidebar: parts.sidebar,
                    geometry: parts
                        .window_geometry
                        .map(|geometry| WorkspaceGeometryBackup {
                            machine_key: machine_key.clone(),
                            geometry,
                        }),
                    source_machine: &machine_key,
                })?;
                let archive = crate::encrypted_backup::collect(
                    selection,
                    Some(settings.as_bytes()),
                    Some(&workspace),
                )?;
                let packet = crate::encrypted_backup::seal(&archive, &passphrase)?;
                let Some(target) = windows
                    .pick_save_target(owner, std::path::Path::new("slterm-backup.sltmbk"))
                    .map_err(|error| format!("选择备份目标失败: {error}"))?
                else {
                    return Ok::<bool, String>(false);
                };
                crate::atomic_file::write(&target, &packet)
                    .map_err(|error| format!("写入备份文件失败: {error}"))?;
                Ok(true)
            });
            cx.spawn(async move |this, cx| {
                let result = written.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        root.finish_backup_export(generation, result, window, cx);
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("加密备份导出任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.busy = false;
                dialog.error = Some(Message::BackupExportFailed);
                cx.notify();
            }
        }
    }

    fn finish_backup_export(
        &mut self,
        generation: u64,
        result: Result<bool, String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        dialog.busy = false;
        match result {
            Ok(true) => {
                let close = self.close_backup_dialog(window, cx);
                super::events::notify_backup_exported(cx);
                if let Err(error) = close {
                    log::warn!("备份对话框关闭失败: {error:?}");
                }
            }
            Ok(false) => cx.notify(),
            Err(error) => {
                log::warn!("加密备份导出失败: {error}");
                dialog.error = Some(Message::BackupExportFailed);
                cx.notify();
            }
        }
    }

    /// 恢复第一步：后台选择并读取备份文件，口令稍后单独输入。
    pub(super) fn start_restore_pick(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.backup_dialog.as_ref() else {
            return;
        };
        if dialog.busy || !matches!(dialog.phase, RestorePhase::None) {
            return;
        }
        if self.ensure_not_closing().is_err() {
            return;
        }
        let generation = dialog.generation;
        let windows = self.windows.clone();
        let owner = crate::windowing::focus::window_hwnd(cx);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupRestore;
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.phase = RestorePhase::Picking;
            dialog.error = None;
        }
        cx.notify();
        let future = {
            let loaded = executor.spawn(async move {
                let Some(path) = windows
                    .pick_open_file(owner, None)
                    .map_err(|error| format!("选择备份文件失败: {error}"))?
                else {
                    return Ok(None);
                };
                let metadata = std::fs::metadata(&path)
                    .map_err(|error| format!("读取备份文件元数据失败: {error}"))?;
                if metadata.len() > MAX_BACKUP_BYTES {
                    return Err("备份文件超过大小上限".to_owned());
                }
                std::fs::read(&path)
                    .map(Some)
                    .map_err(|error| format!("读取备份文件失败: {error}"))
            });
            cx.spawn(async move |this, cx| {
                let loaded = loaded.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        root.finish_restore_pick(generation, loaded, window, cx);
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("备份恢复选择任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.phase = RestorePhase::None;
                dialog.error = Some(Message::BackupRestoreReadFailed);
                cx.notify();
            }
        }
    }

    fn finish_restore_pick(
        &mut self,
        generation: u64,
        loaded: Result<Option<Vec<u8>>, String>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        match loaded {
            Ok(Some(bytes)) => {
                dialog.phase = RestorePhase::Passphrase(bytes);
                dialog.error = None;
            }
            Ok(None) => dialog.phase = RestorePhase::None,
            Err(error) => {
                log::warn!("备份文件读取失败: {error}");
                dialog.phase = RestorePhase::None;
                dialog.error = Some(Message::BackupRestoreReadFailed);
            }
        }
        cx.notify();
    }

    /// 恢复第二步：后台用口令解密并全量校验，成功后进入预览。
    pub(super) fn start_restore_open(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.backup_dialog.as_ref() else {
            return;
        };
        let RestorePhase::Passphrase(bytes) = &dialog.phase else {
            return;
        };
        let generation = dialog.generation;
        let bytes = bytes.clone();
        let passphrase = dialog.passphrase.read(cx).value().to_string();
        if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
            self.set_backup_error(Message::BackupPassphraseShort, cx);
            return;
        }
        if self.ensure_not_closing().is_err() {
            return;
        }
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupRestore;
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.phase = RestorePhase::Opening;
            dialog.error = None;
        }
        cx.notify();
        let future = {
            let opened =
                executor.spawn(async move { crate::encrypted_backup::open(&bytes, &passphrase) });
            cx.spawn(async move |this, cx| {
                let opened = opened.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        root.finish_restore_open(generation, opened, window, cx);
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("备份恢复解密任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.phase = RestorePhase::None;
                dialog.error = Some(Message::BackupRestoreFailed);
                cx.notify();
            }
        }
    }

    fn finish_restore_open(
        &mut self,
        generation: u64,
        opened: Result<BackupArchive, String>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        match opened {
            Ok(archive) => {
                dialog.restore_selection =
                    BackupSelection::from_categories(archive.manifest.categories.iter().copied());
                dialog.phase = RestorePhase::Preview(archive);
                dialog.error = None;
            }
            Err(error) => {
                log::warn!("备份解密或校验失败: {error}");
                dialog.phase = RestorePhase::None;
                dialog.error = Some(backup_open_failure_message(&error));
            }
        }
        cx.notify();
    }

    /// 恢复第三步：关闭预检通过后经唯一写线程登记维护请求。
    pub(super) fn confirm_restore_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.backup_dialog.as_ref() else {
            return;
        };
        let RestorePhase::Preview(archive) = &dialog.phase else {
            return;
        };
        let generation = dialog.generation;
        let archive = archive.clone();
        let selection = dialog.restore_selection;
        if selection.is_empty() {
            self.set_backup_error(Message::BackupRestoreFailed, cx);
            return;
        }
        if self.ensure_not_closing().is_err() {
            return;
        }
        // 关闭预检：存在未保存正文或 Hooks 草稿时拒绝登记，先让用户处理。
        let views = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .flat_map(|project| project.layout().view_keys())
            .collect::<Vec<_>>();
        let dirty_documents = match self.dirty_documents_for_views(&views) {
            Ok(documents) => documents,
            Err(error) => {
                log::warn!("备份恢复脏正文预检失败: {error:?}");
                self.set_backup_error(Message::BackupPrecheckFailed, cx);
                return;
            }
        };
        let dirty_hooks = self
            .hook_drafts
            .dirty_drafts()
            .map(|(key, _)| hooks_layer_file_name(key.layer))
            .collect::<std::collections::BTreeSet<_>>();
        if !dirty_documents.is_empty() || !dirty_hooks.is_empty() {
            let language = cx.global::<crate::app_shell::config::Settings>().language;
            let (labels, extra) = super::close_decision::close_decision_file_labels(
                &self.snapshot,
                &self.documents,
                &dirty_documents,
            );
            let mut parts = Vec::new();
            if !labels.is_empty() {
                let mut files = labels.join(", ");
                if extra > 0 {
                    files.push_str(&format!(" … +{extra}"));
                }
                parts.push(
                    language.format(Message::BackupDirtyDetail, &[("files", files.as_str())]),
                );
            }
            if !dirty_hooks.is_empty() {
                let layers = dirty_hooks.into_iter().collect::<Vec<_>>().join(", ");
                parts.push(
                    language.format(Message::BackupDirtyHooks, &[("layers", layers.as_str())]),
                );
            }
            self.set_backup_blocked_error(Message::EditorCloseTitle, parts.join("\n"), cx);
            return;
        }
        let Some(writer) = self.project_writer.clone() else {
            self.set_backup_error(Message::BackupUnavailable, cx);
            return;
        };
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::BackupRestore;
        let archive_for_rollback = archive.clone();
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.phase = RestorePhase::Staging;
            dialog.error = None;
        }
        cx.notify();
        let future = {
            let staged = executor.spawn(async move {
                writer
                    .stage_backup_restore(&archive, selection)
                    .map_err(|error| format!("登记维护请求失败: {error}"))?
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .map_err(|_| "登记维护请求超时".to_owned())?
            });
            cx.spawn(async move |this, cx| {
                let staged = staged.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        if !root
                            .backup_dialog
                            .as_ref()
                            .is_some_and(|dialog| dialog.generation == generation)
                        {
                            return;
                        }
                        root.tasks.complete(task);
                        root.finish_restore_stage(generation, staged, window, cx);
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("备份恢复登记任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.phase = RestorePhase::Preview(archive_for_rollback);
                dialog.error = Some(Message::BackupRestoreFailed);
                cx.notify();
            }
        }
    }

    /// 撤销尚未应用的暂存恢复：只删除暂存请求与材料，备份文件保留。
    pub(super) fn undo_staged_backup_restore(&mut self, cx: &mut Context<'_, Self>) {
        let Some(dialog) = self.backup_dialog.as_ref() else {
            return;
        };
        let RestorePhase::Staged { request_id } = &dialog.phase else {
            return;
        };
        let request_id = request_id.clone();
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(writer) = self.project_writer.clone() else {
            self.set_backup_error(Message::BackupUnavailable, cx);
            return;
        };
        let task = TaskId::BackupDiscardStaged;
        if self.tasks.is_registered(task) {
            return;
        }
        let Some(generation) = self.backup_dialog.as_ref().map(|dialog| dialog.generation) else {
            return;
        };
        if let Some(dialog) = self.backup_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
            dialog.undo_message = None;
        }
        cx.notify();
        let executor = cx.background_executor().clone();
        let future = {
            let discarded = executor.spawn(async move {
                writer
                    .discard_prepared_maintenance_request(&request_id)
                    .map_err(|error| format!("登记撤销请求失败: {error}"))?
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .map_err(|_| "撤销请求回执超时".to_owned())?
            });
            cx.spawn(async move |this, cx| {
                let discarded = discarded.await;
                let _ = this.update(cx, |root, cx| {
                    if !root
                        .backup_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.generation == generation)
                    {
                        return;
                    }
                    root.tasks.complete(task);
                    root.finish_discard_staged_restore(generation, discarded, cx);
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err() {
            log::debug!("撤销暂存恢复任务未登记");
            if let Some(dialog) = self.backup_dialog.as_mut() {
                dialog.busy = false;
                dialog.undo_message = Some(Message::BackupDiscardStagedFailed);
                cx.notify();
            }
        }
    }

    fn finish_discard_staged_restore(
        &mut self,
        generation: u64,
        discarded: Result<(), String>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        dialog.busy = false;
        match discarded {
            Ok(()) => {
                dialog.phase = RestorePhase::None;
                dialog.error = None;
                dialog.undo_message = Some(Message::BackupDiscardStagedDone);
            }
            Err(error) => {
                log::warn!("撤销暂存恢复失败: {error}");
                dialog.undo_message = Some(Message::BackupDiscardStagedFailed);
            }
        }
        cx.notify();
    }

    /// 暂存后立即重启：复用统一关闭链；关闭被拒绝时撤回重启意图。
    pub(super) fn restart_after_backup_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        self.restart_after_close = true;
        if matches!(
            self.request_close(window, cx),
            super::CloseRequestResult::Rejected(_)
        ) {
            self.clear_restart_after_close();
        }
    }

    fn finish_restore_stage(
        &mut self,
        generation: u64,
        staged: Result<crate::persistence::maintenance_request::MaintenanceRequest, String>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let Some(dialog) = self.backup_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        match staged {
            Ok(request) => {
                dialog.phase = RestorePhase::Staged {
                    request_id: request.request_id,
                };
                dialog.error = None;
                dialog.dirty_detail = None;
            }
            Err(error) => {
                log::warn!("备份恢复登记失败: {error}");
                dialog.phase = RestorePhase::None;
                dialog.error = Some(Message::BackupRestoreFailed);
            }
        }
        cx.notify();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn backup_dialog_generation_for_test(&self) -> Option<u64> {
        self.backup_dialog.as_ref().map(|dialog| dialog.generation)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn finish_restore_pick_for_test(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.finish_restore_pick(generation, Ok(Some(vec![1])), window, cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn backup_dialog_has_passphrase_phase_for_test(&self) -> bool {
        self.backup_dialog
            .as_ref()
            .is_some_and(|dialog| matches!(dialog.phase, RestorePhase::Passphrase(_)))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn set_backup_passphrase_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.backup_dialog.as_ref() {
            dialog
                .passphrase
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    /// 备份面：类别、固定排除说明、口令，以及导出或恢复动作。
    pub(super) fn render_backup_dialog(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let dialog = self.backup_dialog.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let in_preview = matches!(dialog.phase, RestorePhase::Preview(_));
        let mut categories = div().flex().flex_col().gap_2();
        for (category, label) in [
            (BackupCategory::Settings, Message::BackupCategorySettings),
            (BackupCategory::Workspace, Message::BackupCategoryWorkspace),
        ] {
            let selected = if in_preview {
                dialog.restore_selection.get(category)
            } else {
                dialog.selection.get(category)
            };
            let slug = match category {
                BackupCategory::Settings => "settings",
                BackupCategory::Workspace => "workspace",
            };
            categories = categories.child(
                div()
                    .id(gpui::ElementId::Name(
                        format!("backup-category-{slug}").into(),
                    ))
                    .debug_selector(move || format!("backup-category-{slug}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |root, _, _, cx| {
                            root.toggle_backup_category(category, cx);
                        }),
                    )
                    .child(
                        div()
                            .w(ui::px(14.0))
                            .text_xs()
                            .text_color(if selected {
                                cx.theme().accent
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(if selected { "✓" } else { "–" }),
                    )
                    .child(div().text_sm().child(language.text(label))),
            );
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().child(language.text(Message::BackupTitle)))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::BackupInclude)),
            )
            .child(categories)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::BackupExcluded)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::BackupRecoveryPoints)),
                    )
                    .children(match dialog.recovery_points_state {
                        RecoveryPointsState::Loading => vec![
                            div()
                                .debug_selector(|| "backup-recovery-loading".to_owned())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(language.text(Message::BackupRecoveryPointsLoading))
                                .into_any_element(),
                        ],
                        RecoveryPointsState::Failed => vec![
                            div()
                                .debug_selector(|| "backup-recovery-failed".to_owned())
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(language.text(Message::BackupRecoveryPointsFailed))
                                .into_any_element(),
                            div()
                                .id("backup-recovery-retry")
                                .debug_selector(|| "backup-recovery-retry".to_owned())
                                .cursor_pointer()
                                .text_xs()
                                .text_color(cx.theme().accent)
                                .child(language.text(Message::BackupRecoveryPointsRetry))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|root, _, window, cx| {
                                        root.start_load_recovery_points(window, cx);
                                    }),
                                )
                                .into_any_element(),
                        ],
                        RecoveryPointsState::Loaded if dialog.recovery_points.is_empty() => vec![
                            div()
                                .debug_selector(|| "backup-no-recovery-points".to_owned())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(language.text(Message::BackupNoRecoveryPoints))
                                .into_any_element(),
                        ],
                        RecoveryPointsState::Loaded => dialog
                            .recovery_points
                            .iter()
                            .enumerate()
                            .map(|(index, point_id)| {
                                let point_id = point_id.clone();
                                div()
                                    .id(gpui::ElementId::Name(
                                        format!("backup-recovery-point-{index}").into(),
                                    ))
                                    .debug_selector(move || {
                                        format!("backup-recovery-point-{index}")
                                    })
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(point_id[..8.min(point_id.len())].to_owned()),
                                    )
                                    .child(
                                        div()
                                            .id(gpui::ElementId::Name(
                                                format!("backup-undo-{index}").into(),
                                            ))
                                            .debug_selector(move || format!("backup-undo-{index}"))
                                            .cursor_pointer()
                                            .px_2()
                                            .text_xs()
                                            .text_color(cx.theme().accent)
                                            .child(language.text(Message::BackupUndo))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |root, _, window, cx| {
                                                    root.start_backup_undo(
                                                        point_id.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                    )
                                    .into_any_element()
                            })
                            .collect(),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::BackupPassphrase)),
                    )
                    .child(Input::new(&dialog.passphrase))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::BackupPassphraseHint)),
                    ),
            );
        let busy = dialog.busy
            || matches!(
                dialog.phase,
                RestorePhase::Picking | RestorePhase::Opening | RestorePhase::Staging
            );
        match &dialog.phase {
            RestorePhase::Preview(archive) => {
                body = body.child(
                    div()
                        .debug_selector(|| "backup-restore-preview".to_owned())
                        .text_xs()
                        .text_color(cx.theme().accent)
                        .child(language.text(Message::BackupRestorePreview)),
                );
                for summary in archive
                    .summary()
                    .into_iter()
                    .filter(|summary| dialog.restore_selection.get(summary.category))
                {
                    let category = match summary.category {
                        BackupCategory::Settings => Message::BackupCategorySettings,
                        BackupCategory::Workspace => Message::BackupCategoryWorkspace,
                    };
                    body = body.child(
                        div()
                            .debug_selector(|| "backup-restore-summary".to_owned())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.format(
                                Message::BackupSummaryLine,
                                &[
                                    ("category", language.text(category)),
                                    ("files", &summary.files.to_string()),
                                    ("size", &format_bytes(summary.bytes)),
                                ],
                            )),
                    );
                }
            }
            RestorePhase::Staged { .. } => {
                body = body
                    .child(
                        div()
                            .debug_selector(|| "backup-restore-staged".to_owned())
                            .text_xs()
                            .text_color(cx.theme().accent)
                            .child(language.text(Message::BackupRestoreStaged)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "backup-restore-staged-explain".to_owned())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(language.text(Message::BackupRestoreStagedExplain)),
                    );
            }
            _ => {}
        }
        if let Some(message) = dialog.undo_message {
            body = body.child(
                div()
                    .debug_selector(|| "backup-undo-staged".to_owned())
                    .text_xs()
                    .text_color(cx.theme().accent)
                    .child(language.text(message)),
            );
        }
        if let Some(error) = dialog.error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(language.text(error)),
            );
        }
        if let Some(detail) = &dialog.dirty_detail {
            body = body.child(
                div()
                    .debug_selector(|| "backup-dirty-detail".to_owned())
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(detail.clone()),
            );
        }
        let staged = matches!(dialog.phase, RestorePhase::Staged { .. });
        let mut actions = div()
            .flex()
            .flex_row()
            .justify_end()
            .items_center()
            .gap_3()
            .when(!staged, |element| {
                element.child(
                    div()
                        .id("backup-cancel")
                        .debug_selector(|| "backup-cancel".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .text_xs()
                        .child(language.text(Message::EditorCancel))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, window, cx| {
                                if let Err(error) = root.close_backup_dialog(window, cx) {
                                    log::warn!("备份对话框取消失败: {error:?}");
                                }
                            }),
                        ),
                )
            });
        if busy {
            actions = actions.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::BackupExporting)),
            );
        } else if staged {
            actions = actions
                .child(
                    div()
                        .id("backup-discard-staged")
                        .debug_selector(|| "backup-discard-staged".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(language.text(Message::BackupDiscardStaged))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, _, cx| {
                                root.undo_staged_backup_restore(cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .id("backup-restart-now")
                        .debug_selector(|| "backup-restart-now".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .text_xs()
                        .text_color(cx.theme().accent)
                        .child(language.text(Message::BackupRestartNow))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, window, cx| {
                                root.restart_after_backup_stage(window, cx);
                            }),
                        ),
                )
                .child(
                    div()
                        .id("backup-close")
                        .debug_selector(|| "backup-close".to_owned())
                        .cursor_pointer()
                        .px_2()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(language.text(Message::BackupClose))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|root, _, window, cx| {
                                if let Err(error) = root.close_backup_dialog(window, cx) {
                                    log::warn!("备份对话框关闭失败: {error:?}");
                                }
                            }),
                        ),
                );
        } else {
            match &dialog.phase {
                RestorePhase::None => {
                    actions = actions.child(
                        div()
                            .id("backup-restore")
                            .debug_selector(|| "backup-restore".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_xs()
                            .child(language.text(Message::BackupRestore))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    root.start_restore_pick(window, cx);
                                }),
                            ),
                    );
                    actions = actions.child(
                        div()
                            .id("backup-export")
                            .debug_selector(|| "backup-export".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().accent)
                            .child(language.text(Message::BackupExport))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    root.start_backup_export(window, cx);
                                }),
                            ),
                    );
                }
                RestorePhase::Passphrase(_) => {
                    actions = actions.child(
                        div()
                            .id("backup-restore-confirm")
                            .debug_selector(|| "backup-restore-confirm".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().accent)
                            .child(language.text(Message::BackupRestore))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    root.start_restore_open(window, cx);
                                }),
                            ),
                    );
                }
                RestorePhase::Preview(_) => {
                    actions = actions.child(
                        div()
                            .id("backup-restore-confirm")
                            .debug_selector(|| "backup-restore-confirm".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().accent)
                            .child(language.text(Message::BackupRestore))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    root.confirm_restore_stage(window, cx);
                                }),
                            ),
                    );
                }
                _ => {}
            }
        }
        body = body.child(actions);
        let dialog_element = div()
            .debug_selector(|| "backup-dialog".to_owned())
            .track_focus(&dialog.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.close_backup_dialog(window, cx)
                {
                    log::warn!("备份对话框关闭失败: {error:?}");
                }
            }))
            .w(ui::px(460.0))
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

/// 加密归档打开失败的封闭分类：口令/认证失败与文件无效区分呈现。
///
/// `encrypted_backup::open` 当前以固定错误文本返回失败类别；匹配只用于
/// 用户可见分类，不进入日志或持久状态。
fn backup_open_failure_message(error: &str) -> Message {
    if error.contains("认证失败") {
        Message::BackupRestoreAuthFailed
    } else if error.contains("不是本应用") || error.contains("内容无效") {
        Message::BackupRestoreFileInvalid
    } else {
        Message::BackupRestoreFailed
    }
}

#[cfg(test)]
mod backup_error_tests {
    use super::*;

    #[test]
    fn backup_open_errors_distinguish_auth_and_invalid_file() {
        assert_eq!(
            backup_open_failure_message("备份认证失败: 口令错误或文件已被篡改"),
            Message::BackupRestoreAuthFailed
        );
        assert_eq!(
            backup_open_failure_message("不是本应用的加密备份或版本不受支持"),
            Message::BackupRestoreFileInvalid
        );
        assert_eq!(
            backup_open_failure_message("备份归档内容无效: x"),
            Message::BackupRestoreFileInvalid
        );
        assert_eq!(
            backup_open_failure_message("other"),
            Message::BackupRestoreFailed
        );
    }
}
