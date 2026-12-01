//! 生产 SideView 实体与私有持久状态。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, Styled as _, WeakEntity, Window, div,
};
use slterm_sidebar::{SideViewState, SidebarRecoveryError, SidebarState, side_view_state_schema};
use slterm_workspace::{
    ProjectId, ProjectSnapshot, SideViewId, ViewState, ViewStateError, ViewStateRecovery,
    ViewStateRegistry,
};

use super::AppRoot;
use super::agent_files::AgentFilesRuntime;
use super::explorer::ExplorerRuntime;
use super::nav::NavRuntime;
use super::side_view_host::{SideViewControl, SideViewHost};
use crate::app_shell::text_view::{
    DiffViewState, EditorViewState, EditorViewStateStore, MarkdownViewState,
    document_view_state_schemas,
};
use crate::persistence::workspace_writer::{WorkspaceWriterClient, WorkspaceWriterError};

/// 关闭重开共享的内存恢复事实；启动时由 SQLite 在 GPUI 外预载。
pub(crate) type SideViewStateCache = Rc<RefCell<BTreeMap<SideViewId, SideViewState>>>;
/// 启动恢复未知的视图禁止自动回写；明确编辑在同一前台共享事实中解除屏障。
pub(crate) type SideViewWriteBarriers = Rc<RefCell<BTreeSet<SideViewId>>>;
/// 普通队列拒收的关闭状态；只由持久化 owner 在退出时经终态队列补交。
type SideViewPendingFinalStates = Rc<RefCell<BTreeMap<SideViewId, ViewState>>>;

/// 领域恢复失败分类；生产组合据此进入只读诊断，不得以空工作区静默开窗。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DomainRecoveryFailure {
    Database,
    Project,
    Snapshot,
}

/// AppRoot 持有的启动恢复与持久化依赖；各实体仍独占自己的强类型状态。
pub(crate) struct AppRootPersistence {
    cache: SideViewStateCache,
    registry: Arc<ViewStateRegistry>,
    editor_views: EditorViewStateStore,
    settings_views: crate::settings_state::SettingsViewStateStore,
    writer: Option<WorkspaceWriterClient>,
    write_barriers: SideViewWriteBarriers,
    pending_final_states: SideViewPendingFinalStates,
    recovered_sidebar: Option<SidebarState>,
    /// 启动默认态与恢复结果只读；只有显式组织编辑才允许终态回写。
    sidebar_has_explicit_edit: bool,
    recovered_project_snapshot: Option<ProjectSnapshot>,
    recovered_documents: slterm_document::DocumentRegistry,
    document_recoverer:
        Option<crate::persistence::document_snapshot::recovery::DocumentSnapshotRecoverer>,
    domain_recovery_failure: Option<DomainRecoveryFailure>,
    store_epoch: Option<String>,
    pending_final_sidebar: Option<SidebarState>,
    /// 按机器恢复的窗口几何；只交付一次给开窗链。
    recovered_window_geometry: Option<crate::windowing::geometry::WindowGeometry>,
    /// 启动恢复中被跳过或修复的条目数；只作聚合提示，不含路径。
    recovery_warning_count: usize,
    /// 旧版侧栏布局按无记录处理；独立类别提示，不计入损坏/修复计数。
    sidebar_version_reset: bool,
    /// 旧版 Agent 文件根身份按无记录处理；独立类别提示，不计入损坏/修复计数。
    agent_files_version_reset: bool,
    /// 历史隔离批次与隐藏来源；清单由启动维护先对账。
    quarantine: crate::history_quarantine::persist::QuarantineSnapshot,
    /// 本地数据根；隔离区动作只用它拼应用管理目录。
    local_root: Option<PathBuf>,
    /// 启动期按 schema 最小修复成功的侧栏记录数。
    repaired_side_view_count: usize,
    /// 启动期无法修复、保留原记录的侧栏记录数。
    damaged_side_view_count: usize,
}

impl AppRootPersistence {
    pub(crate) fn load_with_previous_run(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        previous_run: Option<crate::persistence::metadata::WorkspaceMetadata>,
    ) -> Self {
        if previous_run.is_some_and(|previous| !previous.clean_shutdown) {
            log::warn!("previous workspace run did not shut down cleanly");
        }
        Self::load(paths, writer)
    }

    /// 生产启动链：在恢复事实之上探测每个项目根的真实状态。
    ///
    /// 测试夹具使用虚拟根，因此探测不进入通用加载入口；只有真实启动
    /// 才能把缺失根标记为需要重定位、把不可访问根标记为不可访问。
    pub(crate) fn load_for_production(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        previous_run: Option<crate::persistence::metadata::WorkspaceMetadata>,
    ) -> Self {
        let mut persistence = Self::load_with_previous_run(paths, writer, previous_run);
        if let Some(snapshot) = persistence.recovered_project_snapshot.as_mut()
            && let Err(error) = super::root_status::probe_with_system_resolver(snapshot)
        {
            // 真实重复根或别名冲突属于持久事实矛盾；保留原记录并进入诊断链。
            log::warn!("could not probe project roots: {error:?}");
            persistence.domain_recovery_failure = Some(DomainRecoveryFailure::Project);
            persistence.recovery_warning_count += 1;
        }
        persistence
    }

    pub(crate) fn load(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
    ) -> Self {
        let mut persistence = Self::empty(writer);
        persistence.local_root = Some(paths.local_root().to_path_buf());
        let mut store = match crate::persistence::workspace::WorkspaceDatabase::open(paths) {
            Ok(store) => store,
            Err(error) => {
                log::warn!("could not open SideView ViewState recovery: {error}");
                persistence
                    .write_barriers
                    .borrow_mut()
                    .extend(SideViewId::ALL);
                persistence.domain_recovery_failure = Some(DomainRecoveryFailure::Database);
                persistence.recovery_warning_count += 1;
                return persistence;
            }
        };
        let quarantine_root = paths.local_root().join("history-quarantine");
        match store.quarantine_records() {
            Ok(records) => {
                persistence.quarantine =
                    crate::history_quarantine::persist::QuarantineSnapshot::from_records(
                        &quarantine_root,
                        records,
                    );
            }
            Err(error) => {
                persistence.recovery_warning_count += 1;
                log::warn!("could not restore history quarantine records: {error}");
            }
        }
        match store.metadata() {
            Ok(Some(metadata)) if !metadata.store_epoch.is_empty() => {
                persistence.store_epoch = Some(metadata.store_epoch);
            }
            Ok(_) => {
                if persistence.writer.is_some() {
                    log::warn!("workspace current store epoch is unavailable");
                }
            }
            Err(error) => {
                log::warn!("could not restore workspace store epoch: {error}");
            }
        }
        match store.window_geometry(&crate::platform::machine::machine_key()) {
            Ok(geometry) => persistence.recovered_window_geometry = geometry,
            Err(error) => log::warn!("could not restore window geometry: {error}"),
        }
        let mut snapshots =
            crate::persistence::document_snapshot::recovery::DocumentSnapshotRecoverer::new(paths);
        match crate::persistence::startup::StartupRecovery::recover(
            &mut store,
            Some(&mut snapshots),
        ) {
            Ok(snapshot) => {
                persistence.recovered_project_snapshot = Some(snapshot);
                persistence.recovered_documents = snapshots.take_registry();
                persistence.document_recoverer = Some(snapshots);
            }
            Err(error) => {
                // 恢复失败只保留原记录；没有显式编辑时不得回写空快照。
                persistence.domain_recovery_failure = Some(match error {
                    crate::persistence::startup::recovery::StartupRecoveryError::Project(_) => {
                        DomainRecoveryFailure::Project
                    }
                    crate::persistence::startup::recovery::StartupRecoveryError::Snapshot(_) => {
                        DomainRecoveryFailure::Snapshot
                    }
                });
                persistence.recovery_warning_count += 1;
                log::warn!("could not restore project snapshot: {error}");
            }
        }
        let document_keys = persistence
            .recovered_project_snapshot
            .as_ref()
            .into_iter()
            .flat_map(|snapshot| snapshot.registry().projects())
            .flat_map(|project| project.layout().view_keys())
            .filter(|key| {
                matches!(
                    key,
                    slterm_workspace::ViewKey::Editor { .. }
                        | slterm_workspace::ViewKey::Markdown { .. }
                        | slterm_workspace::ViewKey::Diff { .. }
                )
            })
            .collect::<Vec<_>>();
        for key in document_keys {
            match store.view_state(&key, &persistence.registry) {
                Ok(Some(stored)) => {
                    let state = stored.state.into_state();
                    match key {
                        slterm_workspace::ViewKey::Markdown { .. } => {
                            match serde_json::from_value::<MarkdownViewState>(state) {
                                Ok(state) => persistence.editor_views.restore_markdown(key, state),
                                Err(error) => {
                                    persistence.recovery_warning_count += 1;
                                    log::warn!("could not decode Markdown ViewState: {error}");
                                }
                            }
                        }
                        slterm_workspace::ViewKey::Diff { .. } => {
                            match serde_json::from_value::<DiffViewState>(state) {
                                Ok(state) => persistence.editor_views.restore_diff(key, state),
                                Err(error) => {
                                    persistence.recovery_warning_count += 1;
                                    log::warn!("could not decode Diff ViewState: {error}");
                                }
                            }
                        }
                        _ => match serde_json::from_value::<EditorViewState>(state) {
                            Ok(state) => persistence.editor_views.restore(key, state),
                            Err(error) => {
                                persistence.recovery_warning_count += 1;
                                log::warn!("could not decode Editor ViewState: {error}");
                            }
                        },
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    persistence.recovery_warning_count += 1;
                    log::warn!("could not restore Document ViewState: {error}");
                }
            }
        }
        let settings_keys = persistence
            .recovered_project_snapshot
            .as_ref()
            .into_iter()
            .flat_map(|snapshot| snapshot.registry().projects())
            .flat_map(|project| project.layout().view_keys())
            .filter(|key| matches!(key, slterm_workspace::ViewKey::Settings { .. }))
            .collect::<Vec<_>>();
        for key in settings_keys {
            match store.view_state(&key, &persistence.registry) {
                Ok(Some(stored)) => {
                    match serde_json::from_value::<crate::settings_state::SettingsViewState>(
                        stored.state.into_state(),
                    ) {
                        Ok(state) => persistence.settings_views.restore(key, state),
                        Err(error) => {
                            persistence.recovery_warning_count += 1;
                            log::warn!("could not decode Settings ViewState: {error}");
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    persistence.recovery_warning_count += 1;
                    log::warn!("could not restore Settings ViewState: {error}");
                }
            }
        }
        // 无项目浮层是应用级逻辑视图：与项目 Settings 按完整 ViewKey 独立存取。
        let overlay_key = slterm_workspace::ViewKey::AppSettingsOverlay;
        match store.view_state(&overlay_key, &persistence.registry) {
            Ok(Some(stored)) => {
                match serde_json::from_value::<crate::settings_state::SettingsViewState>(
                    stored.state.into_state(),
                ) {
                    Ok(state) => persistence.settings_views.restore(overlay_key, state),
                    Err(error) => {
                        persistence.recovery_warning_count += 1;
                        log::warn!("could not decode overlay Settings ViewState: {error}");
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                persistence.recovery_warning_count += 1;
                log::warn!("could not restore overlay Settings ViewState: {error}");
            }
        }
        match store.sidebar_state() {
            Ok(Some(recovery)) => {
                persistence.recovery_warning_count += recovery.warnings.len();
                if !recovery.warnings.is_empty() {
                    log::warn!(
                        "sidebar organization recovered with {} repair(s)",
                        recovery.warnings.len()
                    );
                }
                persistence.recovered_sidebar = Some(recovery.state);
            }
            Ok(None) => {}
            Err(crate::persistence::sidebar::SidebarStateStoreError::Recovery(
                SidebarRecoveryError::OutdatedVersion,
            )) => {
                // 旧版组织状态按无记录处理；默认布局不回写，独立类别提示。
                persistence.sidebar_version_reset = true;
                log::warn!("sidebar organization DTO version is outdated; using defaults");
            }
            Err(error) => {
                // 未发生显式组织编辑时不写回默认态，保留原始记录供诊断。
                persistence.recovery_warning_count += 1;
                log::warn!("could not restore sidebar organization: {error}");
            }
        }
        for id in SideViewId::ALL {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: id };
            match store.view_state(&key, &persistence.registry) {
                Ok(Some(stored)) => match SideViewState::from_view_state(id, stored.state) {
                    Ok(state) => {
                        persistence.cache.borrow_mut().insert(id, state);
                    }
                    Err(error) => {
                        persistence.damaged_side_view_count += 1;
                        log::warn!("could not decode SideView ViewState: {error:?}");
                        persistence.write_barriers.borrow_mut().insert(id);
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    let recovered = store.raw_view_state(&key).ok().flatten().map(|(raw, _)| {
                        ViewState::recover_canonical_json(&raw, &key, &persistence.registry)
                    });
                    match recovered {
                        Some(ViewStateRecovery::Repaired(state)) => {
                            match SideViewState::from_view_state(id, state.clone()) {
                                Ok(side_state) => {
                                    persistence.cache.borrow_mut().insert(id, side_state);
                                    persistence.repaired_side_view_count += 1;
                                    if let Some(writer) = &persistence.writer {
                                        match writer.save_view_state(&key, &state) {
                                            Ok(()) => {
                                                crate::audit::record(crate::audit::AuditEvent::new(
                                                    "view_state_repair",
                                                    "startup",
                                                    crate::audit::AuditResult::Ok,
                                                ))
                                            }
                                            Err(repair_error) => {
                                                persistence.write_barriers.borrow_mut().insert(id);
                                                crate::audit::record(
                                                    crate::audit::AuditEvent::new(
                                                        "view_state_repair",
                                                        "startup",
                                                        crate::audit::AuditResult::Error,
                                                    ),
                                                );
                                                log::warn!(
                                                    "could not queue repaired SideView ViewState: {repair_error}"
                                                );
                                            }
                                        }
                                    }
                                }
                                Err(decode_error) => {
                                    persistence.damaged_side_view_count += 1;
                                    log::warn!(
                                        "could not decode repaired SideView ViewState: {decode_error:?}"
                                    );
                                    persistence.write_barriers.borrow_mut().insert(id);
                                }
                            }
                        }
                        Some(ViewStateRecovery::OutdatedVersion)
                            if id == SideViewId::AgentFiles =>
                        {
                            // 旧版根身份按无记录处理；不设写屏障，显式编辑以新版本覆盖。
                            persistence.agent_files_version_reset = true;
                            log::warn!(
                                "AgentFiles ViewState DTO version is outdated; using defaults"
                            );
                        }
                        _ => {
                            persistence.damaged_side_view_count += 1;
                            log::warn!("could not restore SideView ViewState: {error}");
                            persistence.write_barriers.borrow_mut().insert(id);
                        }
                    }
                }
            }
        }
        persistence
    }

    /// 启动恢复中被跳过或修复的条目数；只在首次构图提示一次。
    pub(crate) const fn recovery_warning_count(&self) -> usize {
        self.recovery_warning_count
    }

    /// 旧版侧栏布局按默认重置；与损坏修复计数分开提示。
    pub(crate) const fn sidebar_version_reset(&self) -> bool {
        self.sidebar_version_reset
    }

    /// 旧版 Agent 文件根身份按无记录处理；与损坏修复计数分开提示。
    pub(crate) const fn agent_files_version_reset(&self) -> bool {
        self.agent_files_version_reset
    }

    /// 启动期成功按最小 schema 修复的侧栏记录数。
    pub(crate) const fn repaired_side_view_count(&self) -> usize {
        self.repaired_side_view_count
    }

    /// 启动期无法修复、保留原记录的侧栏记录数。
    pub(crate) const fn damaged_side_view_count(&self) -> usize {
        self.damaged_side_view_count
    }

    /// 无法修复或修复提交失败的记录身份；设置区只按此列表提供显式重置。
    pub(super) fn damaged_side_view_ids(&self) -> Vec<SideViewId> {
        self.write_barriers.borrow().iter().copied().collect()
    }

    /// 损坏记录经唯一写通道删除成功后解除写屏障，允许后续显式编辑。
    pub(super) fn clear_side_view_write_barrier(&self, id: SideViewId) {
        self.write_barriers.borrow_mut().remove(&id);
    }

    /// 视图关闭时的显式状态编辑：复用同一 cache、屏障与写队列。
    ///
    /// 无恢复记录或解码失败时返回 `false`，不凭空生成空状态覆盖其他分区。
    pub(crate) fn edit_side_view_state(
        &self,
        id: SideViewId,
        edit: impl FnOnce(&mut SideViewState),
    ) -> Result<bool, ViewStateError> {
        let Some(mut state) = self.cache.borrow().get(&id).cloned() else {
            return Ok(false);
        };
        edit(&mut state);
        let view_state = state.to_view_state(&self.registry)?;
        self.cache.borrow_mut().insert(id, state);
        self.write_barriers.borrow_mut().remove(&id);
        if let Some(writer) = &self.writer {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: id };
            match writer.save_view_state(&key, &view_state) {
                Ok(()) => {
                    self.pending_final_states.borrow_mut().remove(&id);
                }
                Err(error) => {
                    self.pending_final_states
                        .borrow_mut()
                        .insert(id, view_state);
                    log::warn!("could not queue SideView ViewState: {error}");
                }
            }
        }
        Ok(true)
    }

    pub(crate) fn empty(writer: Option<WorkspaceWriterClient>) -> Self {
        let registry = workspace_view_state_registry();
        let editor_views = EditorViewStateStore::new(registry.clone(), writer.clone());
        let settings_views =
            crate::settings_state::SettingsViewStateStore::new(registry.clone(), writer.clone());
        Self {
            cache: Rc::default(),
            registry,
            editor_views,
            settings_views,
            writer,
            write_barriers: Rc::default(),
            pending_final_states: Rc::default(),
            recovered_sidebar: None,
            sidebar_has_explicit_edit: false,
            recovered_project_snapshot: None,
            recovered_documents: slterm_document::DocumentRegistry::new(),
            document_recoverer: None,
            domain_recovery_failure: None,
            store_epoch: None,
            pending_final_sidebar: None,
            recovered_window_geometry: None,
            recovery_warning_count: 0,
            sidebar_version_reset: false,
            agent_files_version_reset: false,
            repaired_side_view_count: 0,
            damaged_side_view_count: 0,
            quarantine: crate::history_quarantine::persist::QuarantineSnapshot::default(),
            local_root: None,
        }
    }

    pub(super) fn writer_client(&self) -> Option<WorkspaceWriterClient> {
        self.writer.clone()
    }

    pub(super) fn editor_view_states(&self) -> EditorViewStateStore {
        self.editor_views.clone()
    }

    pub(super) fn settings_view_states(&self) -> crate::settings_state::SettingsViewStateStore {
        self.settings_views.clone()
    }

    pub(super) fn store_epoch(&self) -> Option<String> {
        self.store_epoch.clone()
    }

    pub(super) fn project_snapshot_recovery_failed(&self) -> bool {
        self.domain_recovery_failure.is_some()
    }

    /// 生产组合只在此分类存在时进入只读诊断；None 才允许打开正常工作区。
    pub(crate) fn domain_recovery_failure(&self) -> Option<DomainRecoveryFailure> {
        self.domain_recovery_failure
    }

    pub(super) fn take_project_snapshot(&mut self) -> ProjectSnapshot {
        self.recovered_project_snapshot.take().unwrap_or_default()
    }

    pub(super) fn take_quarantine_snapshot(
        &mut self,
    ) -> crate::history_quarantine::persist::QuarantineSnapshot {
        std::mem::take(&mut self.quarantine)
    }

    /// 隔离区动作只经本地根下的固定目录，不接受调用方拼接其他路径。
    pub(super) fn quarantine_root(&self) -> Option<PathBuf> {
        self.local_root
            .as_ref()
            .map(|root| root.join("history-quarantine"))
    }

    pub(super) fn take_documents(&mut self) -> slterm_document::DocumentRegistry {
        std::mem::take(&mut self.recovered_documents)
    }

    /// 交付本机窗口几何；损坏或无记录时为 None，由开窗链回退默认尺寸。
    pub(crate) fn take_window_geometry(
        &mut self,
    ) -> Option<crate::windowing::geometry::WindowGeometry> {
        self.recovered_window_geometry.take()
    }

    #[cfg(test)]
    pub(crate) fn recovered_documents(&self) -> &slterm_document::DocumentRegistry {
        &self.recovered_documents
    }

    pub(crate) fn document_requires_authorization(&self, id: slterm_document::DocumentId) -> bool {
        self.document_recoverer
            .as_ref()
            .is_some_and(|recoverer| recoverer.requires_authorization(id))
    }

    pub(crate) fn document_identity_was_replaced(&self, id: slterm_document::DocumentId) -> bool {
        self.document_recoverer
            .as_ref()
            .is_some_and(|recoverer| recoverer.identity_was_replaced(id))
    }

    /// 待重授权文档的记录位置与精确文件会话授权；只取启动恢复事实，不读盘。
    pub(crate) fn prepare_document_reauthorization(
        &self,
        id: slterm_document::DocumentId,
    ) -> Option<(slterm_path::ResolvedPath, slterm_path::PathGrant)> {
        self.document_recoverer
            .as_ref()
            .and_then(|recoverer| recoverer.prepare_reauthorize(id))
    }

    /// 后台读盘回执只经由启动恢复器结算，保持正文状态与 DocumentId。
    pub(crate) fn finish_document_reauthorization(
        &mut self,
        registry: &mut slterm_document::DocumentRegistry,
        id: slterm_document::DocumentId,
        prepared: crate::persistence::document_snapshot::recovery::ReauthorizedDocument,
    ) -> std::io::Result<()> {
        let Some(recoverer) = self.document_recoverer.as_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "没有可用的快照恢复器",
            ));
        };
        recoverer.finish_reauthorize(registry, id, prepared)
    }

    pub(super) fn take_sidebar_state(&mut self) -> SidebarState {
        self.recovered_sidebar.take().unwrap_or_default()
    }

    /// 只有显式组织编辑进入此出口；启动默认态与恢复失败记录不会自动回写。
    pub(super) fn save_sidebar_state(&mut self, state: &SidebarState) {
        self.sidebar_has_explicit_edit = true;
        let Some(writer) = &self.writer else {
            return;
        };
        match writer.save_sidebar_state(state) {
            Ok(()) => self.pending_final_sidebar = None,
            Err(error) => {
                self.pending_final_sidebar = Some(state.clone());
                log::warn!("could not queue sidebar organization: {error}");
            }
        }
    }

    pub(super) fn controller<'a>(&self, cx: &'a mut App) -> SideViewController<'a> {
        SideViewController::new(
            cx,
            Rc::clone(&self.cache),
            Arc::clone(&self.registry),
            self.writer.clone(),
            Rc::clone(&self.write_barriers),
            Rc::clone(&self.pending_final_states),
        )
    }
    /// 关闭失败或旧终态排空后，为下一次关闭重试恢复检查点资格；最终关窗保持一次性销毁语义。
    pub(super) fn resume_checkpoint_for_close_retry(
        &self,
        host: &SideViewHost<Entity<SideView>>,
        cx: &mut App,
    ) {
        for id in SideViewId::ALL {
            if let Some(instance) = host.instance(id) {
                instance.update(cx, |view, _| view.resume_checkpoint_for_close_retry());
            }
        }
    }

    /// 关窗 flush 前先提交全部最终状态，避免 Drop 才首次暴露的待写事实逃逸。
    /// 返回 true 表示旧终态仍在通道中，调用方必须先冲刷再重新提交，不能直接关窗。
    pub(super) fn submit_final_states(
        &mut self,
        host: &SideViewHost<Entity<SideView>>,
        snapshot: &ProjectSnapshot,
        cx: &mut App,
    ) -> Result<bool, WorkspaceWriterError> {
        let Some(writer) = &self.writer else {
            return Ok(false);
        };
        let mut first_error = None;
        let mut reconcile_required = false;
        let mut record_submission = |result: Result<(), WorkspaceWriterError>| match result {
            Ok(()) => {}
            Err(WorkspaceWriterError::QueueFull) => reconcile_required = true,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        };
        // 普通入队成功会清除旧拒收副本；本次 checkpoint 仍须覆盖终态通道中的旧代次。
        let mut final_states = self.pending_final_states.borrow().clone();
        for id in SideViewId::ALL {
            if let Some(instance) = host.instance(id) {
                let state = instance.update(cx, |view, _| view.checkpoint());
                if let Some(state) = state {
                    final_states.insert(id, state);
                }
            }
        }
        for (id, state) in &final_states {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: *id };
            record_submission(writer.save_final_view_state(&key, state));
        }
        if self.sidebar_has_explicit_edit {
            record_submission(writer.save_final_sidebar_state(host.state()));
        }
        if self.domain_recovery_failure.is_none() {
            record_submission(writer.save_final_project_snapshot(snapshot));
        }
        for (key, state) in self.editor_views.final_states() {
            let result = writer.save_final_view_state(&key, &state);
            if result.is_ok() {
                self.editor_views.final_submitted(&key);
            }
            record_submission(result);
        }
        if let Some(error) = first_error {
            Err(error)
        } else {
            Ok(reconcile_required)
        }
    }
}

impl Drop for AppRootPersistence {
    fn drop(&mut self) {
        let Some(writer) = &self.writer else {
            return;
        };
        for (id, state) in self.pending_final_states.borrow().iter() {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: *id };
            if let Err(error) = writer.save_final_view_state(&key, state) {
                log::warn!("could not queue deferred final SideView ViewState: {error}");
            }
        }
        for (key, state) in self.editor_views.final_states() {
            if let Err(error) = writer.save_final_view_state(&key, &state) {
                log::warn!("could not queue deferred final Editor ViewState: {error}");
            }
        }
        if let Some(state) = &self.pending_final_sidebar
            && let Err(error) = writer.save_final_sidebar_state(state)
        {
            log::warn!("could not queue final sidebar organization: {error}");
        }
    }
}

/// 应用级侧栏视图实体，独占自己的强类型持久状态。
pub(crate) struct SideView {
    /// 仅纯持久化测试没有 GPUI 上下文；生产控制器在返回实体前安装。
    pub(super) focus_handle: Option<FocusHandle>,
    pub(super) state: SideViewState,
    cache: SideViewStateCache,
    registry: Arc<ViewStateRegistry>,
    writer: Option<WorkspaceWriterClient>,
    write_barriers: SideViewWriteBarriers,
    pending_final_states: SideViewPendingFinalStates,
    /// Explorer 运行态；其它视图恒为 None。
    pub(super) explorer: Option<ExplorerRuntime>,
    /// Agent 历史运行态；其它视图恒为 None。
    pub(super) agent_history: Option<super::agent_history::AgentHistoryRuntime>,
    /// 历史隔离区批次数；只由 AppRoot 同步，视图不读盘。
    pub(super) agent_history_quarantine_count: usize,
    /// Commit 运行态；其它视图恒为 None。
    pub(super) commit: Option<super::commit::CommitRuntime>,
    /// Agent 全局文件树运行态；其它视图恒为 None。
    pub(super) agent_files: Option<AgentFilesRuntime>,
    /// 导航视图运行态；其它视图恒为 None。
    pub(super) nav: Option<NavRuntime>,
    /// AppRoot 在实例创建后注入；跨域意图只经该弱引用延迟派发。
    pub(super) root_handle: Option<WeakEntity<AppRoot>>,
    /// 同步关闭后禁止旧实体延迟析构再次回写。
    closed: bool,
}

impl SideView {
    pub(crate) fn with_persistence(
        id: SideViewId,
        cache: SideViewStateCache,
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
        write_barriers: SideViewWriteBarriers,
        pending_final_states: SideViewPendingFinalStates,
    ) -> Self {
        let state = cache
            .borrow()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| SideViewState::new(id));
        Self {
            focus_handle: None,
            state,
            cache,
            registry,
            writer,
            write_barriers,
            pending_final_states,
            explorer: None,
            agent_history: None,
            agent_history_quarantine_count: 0,
            commit: None,
            agent_files: None,
            nav: None,
            root_handle: None,
            closed: false,
        }
    }

    /// 当前强类型状态经所属 schema 编码，测试与析构保存共用同一出口。
    pub(crate) fn view_state(&self) -> Result<ViewState, ViewStateError> {
        self.state.to_view_state(&self.registry)
    }

    /// 项目清理提交后同步内存分区；后续检查点与析构只能写出已清理状态。
    pub(super) fn remove_project(&mut self, project_id: ProjectId) {
        if !self.state.remove_project(project_id) {
            return;
        }
        let id = self.state.id();
        self.cache.borrow_mut().insert(id, self.state.clone());
        if self.write_barriers.borrow().contains(&id) {
            // 写屏障禁止保存新状态，但旧待终态同样不得复活已删除项目。
            self.pending_final_states.borrow_mut().remove(&id);
            return;
        }
        let view_state = match self.view_state() {
            Ok(state) => state,
            Err(error) => {
                self.pending_final_states.borrow_mut().remove(&id);
                log::warn!("could not encode project-cleaned SideView state: {error}");
                return;
            }
        };
        if let Some(writer) = &self.writer {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: id };
            match writer.save_view_state(&key, &view_state) {
                Ok(()) => {
                    self.pending_final_states.borrow_mut().remove(&id);
                }
                Err(error) => {
                    self.pending_final_states
                        .borrow_mut()
                        .insert(id, view_state);
                    log::warn!("could not queue project-cleaned SideView state: {error}");
                }
            }
        }
    }

    /// 关闭重试测试直接替换私有运行态，仍经既有 schema 落盘。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn replace_state_for_test(&mut self, state: SideViewState) {
        self.state = state;
    }

    /// 仅关闭重试允许同一存活实体在新一代次重新检查点。
    fn resume_checkpoint_for_close_retry(&mut self) {
        self.closed = false;
    }

    /// 显式编辑统一入口：更新强类型状态、解除损坏恢复屏障并经 schema 入普通队列。
    /// 已关闭实体不得借迟到编辑复活记录。
    pub(super) fn edit_state(
        &mut self,
        edit: impl FnOnce(&mut SideViewState),
    ) -> Result<(), ViewStateError> {
        if self.closed {
            return Ok(());
        }
        edit(&mut self.state);
        let id = self.state.id();
        self.cache.borrow_mut().insert(id, self.state.clone());
        self.write_barriers.borrow_mut().remove(&id);
        let view_state = self.view_state()?;
        if let Some(writer) = &self.writer {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: id };
            match writer.save_view_state(&key, &view_state) {
                Ok(()) => {
                    self.pending_final_states.borrow_mut().remove(&id);
                }
                Err(error) => {
                    self.pending_final_states
                        .borrow_mut()
                        .insert(id, view_state);
                    log::warn!("could not queue SideView ViewState: {error}");
                }
            }
        }
        Ok(())
    }

    /// 每个实体只提交一次最终状态，同步关闭与退出析构共用此出口。
    pub(super) fn checkpoint(&mut self) -> Option<ViewState> {
        if self.closed {
            return None;
        }
        // 未写回的用户动作必须在关闭前统一进入唯一状态。
        self.checkpoint_explorer_state();
        self.checkpoint_commit_state();
        self.checkpoint_agent_files_state();
        self.checkpoint_agent_history_scroll();
        self.closed = true;
        let id = self.state.id();
        self.cache.borrow_mut().insert(id, self.state.clone());
        if self.write_barriers.borrow().contains(&id) {
            return None;
        }
        let view_state = match self.view_state() {
            Ok(state) => state,
            Err(error) => {
                log::warn!("could not encode SideView ViewState: {error}");
                return None;
            }
        };
        if let Some(writer) = &self.writer {
            let key = slterm_workspace::ViewKey::SideView { side_view_id: id };
            match writer.save_view_state(&key, &view_state) {
                Ok(()) => {
                    // 新一代次已进入普通队列，旧拒收副本不得在退出时倒灌。
                    self.pending_final_states.borrow_mut().remove(&id);
                }
                Err(error) => {
                    self.pending_final_states
                        .borrow_mut()
                        .insert(id, view_state.clone());
                    log::warn!("could not queue SideView ViewState: {error}");
                }
            }
        }
        Some(view_state)
    }
}

/// 将 GPUI 实体生命周期与持久化依赖交给 Host 的同一控制入口。
pub(crate) struct SideViewController<'a> {
    cx: &'a mut App,
    cache: SideViewStateCache,
    registry: Arc<ViewStateRegistry>,
    writer: Option<WorkspaceWriterClient>,
    write_barriers: SideViewWriteBarriers,
    pending_final_states: SideViewPendingFinalStates,
}

impl<'a> SideViewController<'a> {
    pub(crate) fn new(
        cx: &'a mut App,
        cache: SideViewStateCache,
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
        write_barriers: SideViewWriteBarriers,
        pending_final_states: SideViewPendingFinalStates,
    ) -> Self {
        Self {
            cx,
            cache,
            registry,
            writer,
            write_barriers,
            pending_final_states,
        }
    }
}

impl SideViewControl<Entity<SideView>> for SideViewController<'_> {
    fn open(&mut self, id: SideViewId) -> Entity<SideView> {
        let cache = Rc::clone(&self.cache);
        let registry = Arc::clone(&self.registry);
        let writer = self.writer.clone();
        let write_barriers = Rc::clone(&self.write_barriers);
        let pending_final_states = Rc::clone(&self.pending_final_states);
        let instance = self.cx.new(|_| {
            SideView::with_persistence(
                id,
                cache,
                registry,
                writer,
                write_barriers,
                pending_final_states,
            )
        });
        instance.update(self.cx, |view, cx| {
            view.focus_handle = Some(cx.focus_handle());
        });
        instance
    }

    fn close(&mut self, _id: SideViewId, instance: Entity<SideView>) {
        instance.update(self.cx, |view, _| view.checkpoint());
    }
}

/// 工作区 ViewState schema 的唯一应用注册点。
pub(crate) fn workspace_view_state_registry() -> Arc<ViewStateRegistry> {
    let mut schemas = vec![
        side_view_state_schema(),
        super::git_show::view_state_schema(),
    ];
    schemas.extend(document_view_state_schemas());
    schemas.extend(crate::settings_state::settings_view_state_schemas());
    Arc::new(ViewStateRegistry::new(&schemas).expect("工作区 ViewState schema 封闭注册不得重复"))
}

impl Render for SideView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let id = self.state.id();
        let focus = self.focus_handle.clone();
        let content = match id {
            SideViewId::Explorer => Some(super::explorer::render_explorer(self, cx)),
            SideViewId::Commit => Some(super::commit::render_commit(self, cx)),
            SideViewId::AgentFiles => Some(super::agent_files_render::render_agent_files(self, cx)),
            SideViewId::AgentHistory => {
                Some(super::agent_history::render_agent_history(self, window, cx))
            }
            SideViewId::Nav => Some(super::nav::render_nav(self, window, cx)),
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when_some(focus, |element, focus| {
                element.track_focus(&focus).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, window, cx| focus.focus(window, cx)),
                )
            })
            .when(id == SideViewId::Nav, |element| {
                element.on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        view.nav_cancel_rename(cx);
                    }
                }))
            })
            .when(id == SideViewId::AgentHistory, |element| {
                element
                    .key_context(super::AGENT_HISTORY_KEY_CONTEXT)
                    .on_action(cx.listener(
                        |view, _: &super::agent_history::AgentHistoryRefresh, window, cx| {
                            view.agent_history_refresh(window, cx);
                        },
                    ))
                    .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                        super::agent_history::agent_history_key_down(view, event, window, cx);
                    }))
            })
            .when(id == SideViewId::Commit, |element| {
                element.on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "r" && event.keystroke.modifiers.control {
                        view.commit_rollback_selected(window, cx);
                    } else if event.keystroke.key == "enter" {
                        view.commit_activate_selected(window, cx);
                    } else if event.keystroke.key == "delete" {
                        view.commit_delete_selected(window, cx);
                    }
                }))
            })
            .when(id == SideViewId::Explorer, |element| {
                // 树内键盘入口与快捷键目录共用同一 GPUI action。
                element
                    .key_context(super::EXPLORER_KEY_CONTEXT)
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerRenameSelected, window, cx| {
                            view.explorer_begin_rename_selected(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerOpenSelected, window, cx| {
                            view.explorer_activate_selected(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCancelInlineEdit, _window, cx| {
                            view.explorer_cancel_inline_edit(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerDeleteSelected, _window, cx| {
                            view.explorer_delete_selection(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerRefresh, _window, cx| {
                            view.explorer_refresh_selected(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCopySelected, _window, cx| {
                            view.explorer_clipboard_selection(
                                slterm_sidebar::FileClipboardMode::Copy,
                                cx,
                            );
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCutSelected, _window, cx| {
                            view.explorer_clipboard_selection(
                                slterm_sidebar::FileClipboardMode::Cut,
                                cx,
                            );
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerPasteSelected, window, cx| {
                            view.explorer_paste_selection(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectAll, _window, cx| {
                            view.explorer_select_all_visible(cx);
                        },
                    ))
            })
            .when_some(content, |element, content| element.child(content))
            .debug_selector(move || format!("app-root-side-view-{}", id.id_str()))
    }
}

impl Drop for SideView {
    fn drop(&mut self) {
        let Some(view_state) = self.checkpoint() else {
            return;
        };
        if let Some(writer) = &self.writer
            && let Err(error) = writer.save_final_view_state(
                &slterm_workspace::ViewKey::SideView {
                    side_view_id: self.state.id(),
                },
                &view_state,
            )
        {
            log::warn!("could not queue final SideView ViewState: {error}");
        }
    }
}

#[cfg(test)]
mod side_view_state_persistence_tests {
    use std::str::FromStr;

    use serde_json::json;
    use slterm_path::AppPaths;
    use slterm_workspace::{ViewKey, ViewState};

    use super::*;
    use crate::persistence::workspace::WorkspaceDatabase;
    use crate::persistence::workspace_writer::WorkspaceWriter;

    fn paths(temp: &tempfile::TempDir) -> AppPaths {
        AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
    }

    fn persisted_nav(registry: &ViewStateRegistry) -> ViewState {
        ViewState::new(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            json!({"projects": [], "scroll": 42.0}),
            registry,
        )
        .unwrap()
    }

    #[test]
    fn side_view_explicit_edit_clears_write_barrier_and_persists() {
        use std::str::FromStr as _;

        use slterm_sidebar::SideViewState;
        use slterm_workspace::ProjectId;

        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
        persistence
            .write_barriers
            .borrow_mut()
            .insert(SideViewId::Explorer);
        let mut view = SideView::with_persistence(
            SideViewId::Explorer,
            Rc::clone(&persistence.cache),
            Arc::clone(&persistence.registry),
            Some(writer.client()),
            Rc::clone(&persistence.write_barriers),
            Rc::clone(&persistence.pending_final_states),
        );
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();

        view.edit_state(|state| {
            let SideViewState::Explorer(explorer) = state else {
                unreachable!()
            };
            explorer.project_mut(project).set_scroll(42.0);
        })
        .unwrap();

        assert!(
            !persistence
                .write_barriers
                .borrow()
                .contains(&SideViewId::Explorer),
            "显式编辑必须解除损坏恢复的写屏障"
        );
        writer.flush().unwrap();
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Explorer,
        };
        let stored = store
            .view_state(&key, &persistence.registry)
            .unwrap()
            .unwrap();
        let restored = SideViewState::from_view_state(SideViewId::Explorer, stored.state).unwrap();
        let SideViewState::Explorer(explorer) = &restored else {
            unreachable!()
        };
        assert_eq!(explorer.project(project).unwrap().scroll(), 42.0);
    }

    /// 修复结果经唯一写线程以新 revision 落盘，下次启动不再重复修复。
    #[test]
    fn side_view_repair_is_queued_and_next_load_does_not_repair() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &persisted,
            )
            .unwrap();
        drop(store);
        let raw = r#"{"kind":"side_view","state":{"projects":[],"scroll":42.0,"future":true},"version":1}"#;
        rusqlite::Connection::open(paths.workspace_db_path())
            .unwrap()
            .execute(
                "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
                [raw],
            )
            .unwrap();
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();

        let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
        assert_eq!(persistence.repaired_side_view_count(), 1);
        writer.flush().unwrap();
        drop(persistence);

        let reloaded = AppRootPersistence::load(&paths, None);
        assert_eq!(reloaded.repaired_side_view_count(), 0);
        assert_eq!(reloaded.damaged_side_view_count(), 0);
        let SideViewState::Nav(nav) = &reloaded.cache.borrow()[&SideViewId::Nav] else {
            panic!("修复后的 Nav 必须可恢复");
        };
        assert_eq!(nav.scroll(), 42.0);
        let stored = WorkspaceDatabase::open(&paths)
            .unwrap()
            .view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &reloaded.registry,
            )
            .unwrap()
            .unwrap();
        assert_eq!(stored.revision, 1, "修复提交必须推进 revision");
        assert_eq!(stored.state.state()["projects"], json!([]));
    }

    #[test]
    fn project_cleanup_with_write_barrier_drops_stale_final_partition() {
        let persistence = AppRootPersistence::empty(None);
        let project_a = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let project_b = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
        let state = ViewState::new(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            json!({
                "projects": [
                    {"project_id": project_a.to_string(), "expanded": true},
                    {"project_id": project_b.to_string(), "expanded": false}
                ],
                "scroll": 12.0
            }),
            &persistence.registry,
        )
        .unwrap();
        persistence
            .pending_final_states
            .borrow_mut()
            .insert(SideViewId::Nav, state.clone());
        persistence
            .write_barriers
            .borrow_mut()
            .insert(SideViewId::Nav);
        let mut view = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&persistence.cache),
            Arc::clone(&persistence.registry),
            None,
            Rc::clone(&persistence.write_barriers),
            Rc::clone(&persistence.pending_final_states),
        );
        view.state = SideViewState::from_view_state(SideViewId::Nav, state).unwrap();

        view.remove_project(project_a);

        assert!(persistence.pending_final_states.borrow().is_empty());
        let cleaned = view.view_state().unwrap();
        let projects = cleaned.state()["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["project_id"], json!(project_b.to_string()));
    }

    #[test]
    fn project_recovery_failure_is_not_an_empty_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let project_id =
            slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let mut registry = slterm_workspace::ProjectRegistry::new();
        registry
            .add_project(
                project_id,
                slterm_path::CanonicalPath::new("D:/work/a").unwrap(),
            )
            .unwrap();
        let snapshot = ProjectSnapshot::restore(registry, Vec::new()).unwrap();
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store.save_project_snapshot(&snapshot).unwrap();
        drop(store);
        let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        raw.execute("UPDATE project_layouts SET layout_json = 'not-json'", [])
            .unwrap();

        let persistence = AppRootPersistence::load(&paths, None);

        assert!(persistence.project_snapshot_recovery_failed());
        assert_eq!(
            persistence.domain_recovery_failure(),
            Some(DomainRecoveryFailure::Project),
            "布局恢复失败必须分类为 Project，供生产组合进入诊断"
        );
        assert!(
            persistence.recovery_warning_count() >= 1,
            "快照恢复失败必须计入聚合提示"
        );
    }

    #[test]
    fn side_view_load_restores_existing_private_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &persisted,
            )
            .unwrap();
        drop(store);

        let persistence = AppRootPersistence::load(&paths, None);
        let restored = persistence.cache.borrow()[&SideViewId::Nav]
            .to_view_state(&registry)
            .unwrap();
        assert_eq!(restored, persisted);
        assert_eq!(persistence.recovery_warning_count(), 0, "正常恢复不得提示");
        assert!(
            !persistence
                .write_barriers
                .borrow()
                .contains(&SideViewId::Nav)
        );
    }

    #[test]
    fn side_view_load_marks_corrupt_state_write_barrier() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &persisted,
            )
            .unwrap();
        drop(store);
        let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        connection
            .execute("UPDATE view_states SET state_json = 'corrupt'", [])
            .unwrap();
        drop(connection);

        let persistence = AppRootPersistence::load(&paths, None);
        assert_eq!(
            persistence.damaged_side_view_count(),
            1,
            "无法修复的侧栏状态必须独立计数"
        );
        assert_eq!(persistence.recovery_warning_count(), 0);
        assert!(!persistence.cache.borrow().contains_key(&SideViewId::Nav));
        assert!(
            persistence
                .write_barriers
                .borrow()
                .contains(&SideViewId::Nav)
        );
    }

    /// 含未知字段的侧栏状态按最小 schema 修复，保留合法分区且不设写屏障。
    #[test]
    fn side_view_load_repairs_minimum_state_without_write_barrier() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &persisted,
            )
            .unwrap();
        drop(store);
        let repaired = r#"{"kind":"side_view","state":{"projects":[],"scroll":42.0,"future":true},"version":1}"#;
        rusqlite::Connection::open(paths.workspace_db_path())
            .unwrap()
            .execute(
                "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
                [repaired],
            )
            .unwrap();

        let persistence = AppRootPersistence::load(&paths, None);

        assert_eq!(persistence.repaired_side_view_count(), 1);
        assert_eq!(persistence.damaged_side_view_count(), 0);
        assert_eq!(persistence.recovery_warning_count(), 0);
        assert!(
            !persistence
                .write_barriers
                .borrow()
                .contains(&SideViewId::Nav)
        );
        let SideViewState::Nav(nav) = &persistence.cache.borrow()[&SideViewId::Nav] else {
            panic!("修复结果必须仍是 Nav");
        };
        assert_eq!(nav.scroll(), 42.0);
    }

    /// 旧版 Agent 文件根身份按无记录处理：不设写屏障、不计入修复计数。
    #[test]
    fn agent_files_outdated_state_resets_without_damage_barrier() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::AgentFiles,
        };
        let current = SideViewState::new(SideViewId::AgentFiles)
            .to_view_state(&registry)
            .unwrap();
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store.save_view_state(&key, &current).unwrap();
        drop(store);
        let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        connection
            .execute(
                "UPDATE view_states SET state_json = ?2 WHERE view_key = ?1",
                rusqlite::params![
                    key.to_canonical_json().unwrap(),
                    r#"{"kind":"side_view","state":{"roots":[],"current_row":null,"scroll":0.0},"version":1}"#
                ],
            )
            .unwrap();
        drop(connection);

        let persistence = AppRootPersistence::load(&paths, None);
        assert!(persistence.agent_files_version_reset());
        assert!(!persistence.sidebar_version_reset());
        assert_eq!(persistence.recovery_warning_count(), 0);
        assert!(
            !persistence
                .cache
                .borrow()
                .contains_key(&SideViewId::AgentFiles)
        );
        assert!(
            !persistence
                .write_barriers
                .borrow()
                .contains(&SideViewId::AgentFiles),
            "旧版本按无记录处理，显式编辑可覆盖"
        );
    }

    #[test]
    fn sidebar_persistence_restores_organization_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let mut persistence = AppRootPersistence::load(&paths, Some(writer.client()));
        let mut state = persistence.take_sidebar_state();
        state
            .move_button_to_slot(
                SideViewId::Explorer,
                slterm_sidebar::SideSlot::Lower,
                slterm_sidebar::ButtonPlacement::Start,
            )
            .unwrap();
        state.click_button(SideViewId::Explorer).unwrap();
        state.set_button_hidden(SideViewId::Commit, true);
        state.set_width(333);
        state.set_ratio(0.25).unwrap();
        state.toggle_sidebar();
        persistence.save_sidebar_state(&state);
        writer.flush().unwrap();
        drop(persistence);
        writer.shutdown().unwrap();

        let mut restored = AppRootPersistence::load(&paths, None);
        let state = restored.take_sidebar_state();
        assert!(!state.visible_intent());
        assert_eq!(state.width(), 333);
        assert_eq!(state.ratio(), 0.25);
        assert!(!state.button_is_visible(SideViewId::Commit));
        assert_eq!(
            state.open_view(slterm_sidebar::SideSlot::Upper),
            Some(SideViewId::Nav)
        );
        assert_eq!(
            state.open_view(slterm_sidebar::SideSlot::Lower),
            Some(SideViewId::Explorer)
        );
    }

    /// 整体损坏回退默认态、字段损坏采用修复态；无显式编辑时均保留原始字节。
    #[test]
    fn sidebar_recovery_never_rewrites_without_edit() {
        let default_json = SidebarState::default().to_canonical_json().unwrap();
        let mut custom = SidebarState::default();
        custom.set_width(333);
        custom.toggle_sidebar();
        let mut repaired = custom.clone();
        repaired.reset_width();
        let invalid_width = custom
            .to_canonical_json()
            .unwrap()
            .replace(r#""width":333"#, r#""width":100"#);
        let cases = [
            (
                "invalid-json",
                "not-json".to_owned(),
                SidebarState::default(),
                false,
                1,
            ),
            (
                "unknown-kind",
                default_json.replace(r#""kind":"sidebar_state""#, r#""kind":"other""#),
                SidebarState::default(),
                false,
                1,
            ),
            (
                "outdated-version",
                default_json.replace(r#""version":2"#, r#""version":1"#),
                SidebarState::default(),
                true,
                0,
            ),
            (
                "unsupported-version",
                default_json.replace(r#""version":2"#, r#""version":3"#),
                SidebarState::default(),
                false,
                1,
            ),
            ("field-repair", invalid_width, repaired, false, 1),
        ];

        for (name, raw, expected, version_reset, repairs) in cases {
            let temp = tempfile::tempdir().unwrap();
            let paths = paths(&temp);
            let mut store = WorkspaceDatabase::open(&paths).unwrap();
            store.save_sidebar_state(&SidebarState::default()).unwrap();
            let raw_store = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
            raw_store
                .execute(
                    "UPDATE app_state SET sidebar_json = ?1 WHERE singleton = 1",
                    [&raw],
                )
                .unwrap();
            drop(store);

            let writer = WorkspaceWriter::start(paths.clone()).unwrap();
            let mut persistence = AppRootPersistence::load(&paths, Some(writer.client()));
            assert_eq!(persistence.sidebar_version_reset(), version_reset, "{name}");
            assert_eq!(persistence.recovery_warning_count(), repairs, "{name}");
            assert_eq!(persistence.take_sidebar_state(), expected, "{name}");
            drop(persistence);
            writer.flush().unwrap();
            writer.shutdown().unwrap();

            let preserved = raw_store
                .query_row(
                    "SELECT sidebar_json FROM app_state WHERE singleton = 1",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap();
            assert_eq!(preserved, raw, "{name}");
        }
    }

    /// 普通队列满时，最新组织状态经独立终态通道在退出时提交。
    #[test]
    fn sidebar_queue_full_edit_is_submitted_at_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let client = writer.client();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let queued = SidebarState::default();
        client.save_sidebar_state(&queued).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        for _ in 0..64 {
            client.save_sidebar_state(&queued).unwrap();
        }

        let mut persistence = AppRootPersistence::empty(Some(client));
        let mut latest = persistence.take_sidebar_state();
        latest.set_width(333);
        latest.toggle_sidebar();
        persistence.save_sidebar_state(&latest);
        assert_eq!(persistence.pending_final_sidebar, Some(latest.clone()));

        fault.execute_batch("ROLLBACK").unwrap();
        drop(persistence);
        writer.shutdown().unwrap();
        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(store.sidebar_state().unwrap().unwrap().state, latest);
    }

    /// 拒收后的新组织编辑一旦成功入队，退出时不得倒灌旧待终态。
    #[test]
    fn sidebar_successful_edit_supersedes_deferred_final_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let client = writer.client();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let queued = SidebarState::default();
        client.save_sidebar_state(&queued).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        for _ in 0..64 {
            client.save_sidebar_state(&queued).unwrap();
        }

        let mut persistence = AppRootPersistence::empty(Some(client));
        let mut rejected = persistence.take_sidebar_state();
        rejected.set_width(333);
        persistence.save_sidebar_state(&rejected);
        assert_eq!(persistence.pending_final_sidebar, Some(rejected));
        fault.execute_batch("ROLLBACK").unwrap();
        writer.flush().unwrap();

        let mut latest = persistence.take_sidebar_state();
        latest.set_width(444);
        latest.toggle_sidebar();
        persistence.save_sidebar_state(&latest);
        assert!(persistence.pending_final_sidebar.is_none());
        drop(persistence);
        writer.shutdown().unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(store.sidebar_state().unwrap().unwrap().state, latest);
    }

    /// 同步关闭被普通队列拒收后，持久化 owner 仍须在退出时提交该代次的最终状态。
    #[test]
    fn side_view_queue_full_close_is_submitted_at_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let state = |scroll| {
            ViewState::new(&key, json!({"projects": [], "scroll": scroll}), &registry).unwrap()
        };
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let client = writer.client();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
        client.save_view_state(&key, &state(1.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        for scroll in 2..66 {
            client
                .save_view_state(&key, &state(f64::from(scroll)))
                .unwrap();
        }

        let persistence = AppRootPersistence::empty(Some(client));
        let mut view = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&persistence.cache),
            Arc::clone(&persistence.registry),
            persistence.writer.clone(),
            Rc::clone(&persistence.write_barriers),
            Rc::clone(&persistence.pending_final_states),
        );
        view.state = SideViewState::from_view_state(SideViewId::Nav, state(99.0)).unwrap();
        view.checkpoint();
        drop(view);

        fault.execute_batch("ROLLBACK").unwrap();
        drop(persistence);
        writer.shutdown().unwrap();
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let stored = store.view_state(&key, &registry).unwrap().unwrap();
        assert_eq!(stored.state.state()["scroll"], json!(99.0));
    }

    /// 拒收后的新代次一旦成功提交，退出时不得再补写旧关闭快照。
    #[test]
    fn side_view_successful_reopen_supersedes_deferred_final_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let state = |scroll| {
            ViewState::new(&key, json!({"projects": [], "scroll": scroll}), &registry).unwrap()
        };
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let client = writer.client();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
        client.save_view_state(&key, &state(1.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        for scroll in 2..66 {
            client
                .save_view_state(&key, &state(f64::from(scroll)))
                .unwrap();
        }

        let persistence = AppRootPersistence::empty(Some(client));
        let mut first = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&persistence.cache),
            Arc::clone(&persistence.registry),
            persistence.writer.clone(),
            Rc::clone(&persistence.write_barriers),
            Rc::clone(&persistence.pending_final_states),
        );
        first.state = SideViewState::from_view_state(SideViewId::Nav, state(99.0)).unwrap();
        first.checkpoint();
        drop(first);
        fault.execute_batch("ROLLBACK").unwrap();
        writer.flush().unwrap();

        let mut reopened = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&persistence.cache),
            Arc::clone(&persistence.registry),
            persistence.writer.clone(),
            Rc::clone(&persistence.write_barriers),
            Rc::clone(&persistence.pending_final_states),
        );
        reopened.state = SideViewState::from_view_state(SideViewId::Nav, state(123.0)).unwrap();
        reopened.checkpoint();
        drop(reopened);
        drop(persistence);
        writer.shutdown().unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        let stored = store.view_state(&key, &registry).unwrap().unwrap();
        assert_eq!(stored.state.state()["scroll"], json!(123.0));
    }

    /// 析构保存与关闭重开共用强类型状态；writer 不可用仍保留内存恢复事实。
    #[test]
    fn side_view_drop_saves_and_reopen_restores_persistent_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let cache = Rc::new(RefCell::new(BTreeMap::from([(
            SideViewId::Nav,
            SideViewState::from_view_state(SideViewId::Nav, persisted.clone()).unwrap(),
        )])));
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();

        let mut first = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&cache),
            Arc::clone(&registry),
            Some(writer.client()),
            Default::default(),
            Default::default(),
        );
        assert_eq!(first.view_state().unwrap(), persisted);
        let updated = ViewState::new(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            json!({"projects": [], "scroll": 84.0}),
            &registry,
        )
        .unwrap();
        first.state = SideViewState::from_view_state(SideViewId::Nav, updated.clone()).unwrap();
        drop(first);
        writer.flush().unwrap();

        let observer = WorkspaceDatabase::open(&paths).unwrap();
        let stored = observer
            .view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &registry,
            )
            .unwrap()
            .expect("实体析构必须经 writer 保存 ViewState");
        assert_eq!(stored.state, updated);

        let reopened = SideView::with_persistence(
            SideViewId::Nav,
            Rc::clone(&cache),
            Arc::clone(&registry),
            None,
            Default::default(),
            Default::default(),
        );
        assert_eq!(reopened.view_state().unwrap(), updated);
        drop(reopened);
        writer.shutdown().unwrap();
    }

    /// 启动恢复未知的视图只能使用内存默认态，关闭时不得覆盖已有持久记录。
    #[test]
    fn side_view_recovery_barrier_prevents_default_state_overwrite() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let registry = workspace_view_state_registry();
        let persisted = persisted_nav(&registry);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .save_view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &persisted,
            )
            .unwrap();
        drop(store);
        let cache = Rc::new(RefCell::new(BTreeMap::new()));
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let view = SideView::with_persistence(
            SideViewId::Nav,
            cache,
            Arc::clone(&registry),
            Some(writer.client()),
            Rc::new(RefCell::new(BTreeSet::from([SideViewId::Nav]))),
            Default::default(),
        );
        assert_eq!(view.view_state().unwrap().state()["scroll"], json!(0.0));
        drop(view);
        writer.flush().unwrap();

        let observer = WorkspaceDatabase::open(&paths).unwrap();
        let stored = observer
            .view_state(
                &ViewKey::SideView {
                    side_view_id: SideViewId::Nav,
                },
                &registry,
            )
            .unwrap()
            .expect("原有有效记录必须保留");
        assert_eq!(stored.state, persisted);
        writer.shutdown().unwrap();
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod side_view_gpui_persistence_tests {
    use gpui::TestAppContext;
    use serde_json::json;
    use slterm_workspace::{ViewKey, ViewState};

    use super::*;
    use crate::app_shell::app_root::side_view_host::SideViewHost;
    use slterm_sidebar::SidebarState;

    fn nav_state(registry: &ViewStateRegistry, scroll: f64) -> SideViewState {
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let state =
            ViewState::new(&key, json!({"projects": [], "scroll": scroll}), registry).unwrap();
        SideViewState::from_view_state(SideViewId::Nav, state).unwrap()
    }

    /// 旧实体仍被强引用时，同一 update 关闭重开也使用关闭快照；旧代次延迟析构不得回写。
    #[gpui::test]
    fn side_view_same_update_reopen_uses_latest_state_and_blocks_stale_drop(
        cx: &mut TestAppContext,
    ) {
        let registry = workspace_view_state_registry();
        let cache = Rc::new(RefCell::new(BTreeMap::from([(
            SideViewId::Nav,
            nav_state(&registry, 7.0),
        )])));
        let mut host = cx.update(|cx| {
            SideViewHost::new(
                SidebarState::default(),
                SideViewController::new(
                    cx,
                    Rc::clone(&cache),
                    Arc::clone(&registry),
                    None,
                    Default::default(),
                    Default::default(),
                ),
            )
        });
        let old = host.instance(SideViewId::Nav).unwrap().clone();
        cx.update(|cx| {
            old.update(cx, |view, _| {
                view.state = nav_state(&registry, 42.0);
            });
            host.close_view(
                SideViewId::Nav,
                SideViewController::new(
                    cx,
                    Rc::clone(&cache),
                    Arc::clone(&registry),
                    None,
                    Default::default(),
                    Default::default(),
                ),
            );
            host.click_button(
                SideViewId::Nav,
                SideViewController::new(
                    cx,
                    Rc::clone(&cache),
                    Arc::clone(&registry),
                    None,
                    Default::default(),
                    Default::default(),
                ),
            )
            .unwrap();
        });

        let reopened = host.instance(SideViewId::Nav).unwrap().clone();
        cx.update(|cx| {
            assert_eq!(
                reopened.read(cx).view_state().unwrap().state()["scroll"],
                json!(42.0),
                "重开必须立即读取旧实体的同步关闭快照"
            );
            reopened.update(cx, |view, _| {
                view.state = nav_state(&registry, 84.0);
            });
            host.close_view(
                SideViewId::Nav,
                SideViewController::new(
                    cx,
                    Rc::clone(&cache),
                    Arc::clone(&registry),
                    None,
                    Default::default(),
                    Default::default(),
                ),
            );
        });
        drop(old);
        // 驱动延迟释放，确保旧实体 Drop 真正执行而不是只做强计数断言。
        cx.update(|_| {});
        cx.run_until_parked();
        assert_eq!(
            cache.borrow()[&SideViewId::Nav]
                .to_view_state(&registry)
                .unwrap()
                .state()["scroll"],
            json!(84.0),
            "旧代次延迟 Drop 不得覆盖新实体状态"
        );
        host.shutdown();
    }
}
