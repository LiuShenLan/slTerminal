//! 生产 SideView 实体与私有持久状态。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, Styled as _, WeakEntity, Window, div,
};
use gpui_component::ActiveTheme as _;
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
/// 已显式重置的侧栏身份：内存旧副本不得回写，只有新的显式编辑可重新落盘。
type SideViewResetSuppressions = Rc<RefCell<BTreeSet<SideViewId>>>;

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
    reset_side_views: SideViewResetSuppressions,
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
    /// 本地数据根；供应用级启动通知与设置路径使用。
    local_root: Option<PathBuf>,
    /// 启动期按 schema 最小修复成功的侧栏记录数。
    repaired_side_view_count: usize,
    /// 启动期无法修复、保留原记录的侧栏记录数。
    damaged_side_view_count: usize,
    /// 上次已确认的启动修复报告指纹；只用于抑制重复提示。
    startup_notices_ack: Option<String>,
    /// Document 恢复前预载的 Agent 根注册表；首个 AppRoot 直接复用。
    startup_agent_roots: Option<crate::agent_root_service::AgentRootRegistry>,
}

impl AppRootPersistence {
    #[cfg(test)]
    #[allow(dead_code)] // 仅带 gpui-test-support 的 UI 测试使用。
    pub(crate) fn load_with_previous_run(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        previous_run: Option<crate::persistence::metadata::WorkspaceMetadata>,
    ) -> Self {
        Self::load_with_agent_roots(paths, writer, previous_run, None)
    }

    /// 启动预载：Agent 根注册表先于 Document 恢复就绪。
    pub(crate) fn load_with_agent_roots(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        previous_run: Option<crate::persistence::metadata::WorkspaceMetadata>,
        agent_roots: Option<crate::agent_root_service::AgentRootRegistry>,
    ) -> Self {
        if previous_run.is_some_and(|previous| !previous.clean_shutdown) {
            log::warn!("previous workspace run did not shut down cleanly");
        }
        Self::load_recovering_with_agent_roots(paths, writer, agent_roots)
    }

    /// 生产启动链：在恢复事实之上探测每个项目根的真实状态。
    ///
    /// 测试夹具使用虚拟根，因此探测不进入通用加载入口；只有真实启动
    /// 才能把缺失根标记为需要重定位、把不可访问根标记为不可访问。
    pub(crate) fn load_for_production(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        previous_run: Option<crate::persistence::metadata::WorkspaceMetadata>,
        agent_roots: Option<crate::agent_root_service::AgentRootRegistry>,
    ) -> Self {
        let mut persistence = Self::load_with_agent_roots(paths, writer, previous_run, agent_roots);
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

    #[cfg(test)]
    pub(crate) fn load(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
    ) -> Self {
        Self::load_recovering_with_agent_roots(paths, writer, None)
    }

    fn load_recovering_with_agent_roots(
        paths: &slterm_path::AppPaths,
        writer: Option<WorkspaceWriterClient>,
        agent_roots: Option<crate::agent_root_service::AgentRootRegistry>,
    ) -> Self {
        let mut persistence = Self::empty(writer);
        persistence.startup_agent_roots = agent_roots.clone();
        persistence.local_root = Some(paths.local_root().to_path_buf());
        persistence.startup_notices_ack = super::startup_notices::load_ack(paths.local_root());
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
        snapshots.set_agent_roots(agent_roots);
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
                                    if let Some(writer) = &persistence.writer {
                                        match writer.save_view_state(&key, &state) {
                                            Ok(()) => {
                                                persistence
                                                    .cache
                                                    .borrow_mut()
                                                    .insert(id, side_state);
                                                persistence.repaired_side_view_count += 1;
                                                crate::audit::record(crate::audit::AuditEvent::new(
                                                    "view_state_repair",
                                                    "startup",
                                                    crate::audit::AuditResult::Ok,
                                                ))
                                            }
                                            Err(repair_error) => {
                                                persistence.damaged_side_view_count += 1;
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
                                    } else {
                                        persistence.cache.borrow_mut().insert(id, side_state);
                                        persistence.repaired_side_view_count += 1;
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
    /// 上次确认的启动修复报告指纹。
    pub(crate) fn startup_notices_ack(&self) -> Option<String> {
        self.startup_notices_ack.clone()
    }

    /// 本地数据根；没有持久根的测试根为 None。
    pub(crate) fn local_root(&self) -> Option<std::path::PathBuf> {
        self.local_root.clone()
    }

    pub(crate) const fn damaged_side_view_count(&self) -> usize {
        self.damaged_side_view_count
    }

    /// 无法修复或修复提交失败的记录身份；设置区只按此列表提供显式重置。
    pub(super) fn damaged_side_view_ids(&self) -> Vec<SideViewId> {
        self.write_barriers.borrow().iter().copied().collect()
    }

    /// 损坏记录经唯一写通道删除成功后：解除屏障、清除内存副本与待终态，
    /// 并抑制旧实例回写；仅后续显式编辑才能重新创建记录。
    pub(super) fn clear_side_view_write_barrier(&self, id: SideViewId) {
        self.write_barriers.borrow_mut().remove(&id);
        self.cache.borrow_mut().remove(&id);
        self.pending_final_states.borrow_mut().remove(&id);
        self.reset_side_views.borrow_mut().insert(id);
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
            reset_side_views: Rc::default(),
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
            startup_notices_ack: None,
            local_root: None,
            startup_agent_roots: None,
        }
    }

    /// 首次构造 AppRoot 时取走预载注册表；后续扫描会以最新设置替换。
    pub(super) fn take_startup_agent_roots(
        &mut self,
    ) -> Option<crate::agent_root_service::AgentRootRegistry> {
        self.startup_agent_roots.take()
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
        .with_reset_suppressions(Rc::clone(&self.reset_side_views))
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
    reset_side_views: SideViewResetSuppressions,
    /// Explorer 运行态；其它视图恒为 None。
    pub(super) explorer: Option<ExplorerRuntime>,
    /// Agent 历史运行态；其它视图恒为 None。
    pub(super) agent_history: Option<super::agent_history::AgentHistoryRuntime>,
    /// Commit 运行态；其它视图恒为 None。
    pub(super) commit: Option<super::commit::CommitRuntime>,
    /// Commit 状态读取单调代次；清空运行态后仍不得复位。
    pub(super) commit_generation: u64,
    /// Agent 全局文件树运行态；其它视图恒为 None。
    pub(super) agent_files: Option<AgentFilesRuntime>,
    /// 导航视图运行态；其它视图恒为 None。
    pub(super) nav: Option<NavRuntime>,
    /// AppRoot 在实例创建后注入；跨域意图只经该弱引用延迟派发。
    pub(super) root_handle: Option<WeakEntity<AppRoot>>,
    /// 复制路径成功后的就地确认；瞬态，随视图生命周期过期。
    pub(super) copy_feedback: crate::gpui_terminal::copy_feedback::CopyFeedback,
    /// 同步关闭后禁止旧实体延迟析构再次回写。
    closed: bool,
}

impl SideView {
    #[cfg(test)]
    pub(crate) fn with_persistence(
        id: SideViewId,
        cache: SideViewStateCache,
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
        write_barriers: SideViewWriteBarriers,
        pending_final_states: SideViewPendingFinalStates,
    ) -> Self {
        Self::with_persistence_and_resets(
            id,
            cache,
            registry,
            writer,
            write_barriers,
            pending_final_states,
            Rc::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_persistence_and_resets(
        id: SideViewId,
        cache: SideViewStateCache,
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
        write_barriers: SideViewWriteBarriers,
        pending_final_states: SideViewPendingFinalStates,
        reset_side_views: SideViewResetSuppressions,
    ) -> Self {
        let state = if reset_side_views.borrow().contains(&id) {
            SideViewState::new(id)
        } else {
            cache
                .borrow()
                .get(&id)
                .cloned()
                .unwrap_or_else(|| SideViewState::new(id))
        };
        Self {
            focus_handle: None,
            state,
            cache,
            registry,
            writer,
            write_barriers,
            pending_final_states,
            reset_side_views,
            explorer: None,
            agent_history: None,
            commit: None,
            commit_generation: 0,
            agent_files: None,
            nav: None,
            root_handle: None,
            copy_feedback: crate::gpui_terminal::copy_feedback::CopyFeedback::new(),
            closed: false,
        }
    }

    /// 当前强类型状态经所属 schema 编码，测试与析构保存共用同一出口。
    pub(crate) fn view_state(&self) -> Result<ViewState, ViewStateError> {
        self.state.to_view_state(&self.registry)
    }

    /// 导航滚动只在关闭检点写回；运行期滚动不进持久队列。
    fn checkpoint_nav_scroll(&mut self) {
        let Some(runtime) = &self.nav else {
            return;
        };
        let scroll = (-f32::from(runtime.scroll.offset().y) as f64).max(0.0);
        if let slterm_sidebar::SideViewState::Nav(nav) = &mut self.state {
            nav.set_scroll(scroll);
        }
    }

    /// 项目清理提交后同步内存分区；后续检查点与析构只能写出已清理状态。
    pub(super) fn remove_project(&mut self, project_id: ProjectId) {
        if !self.state.remove_project(project_id) {
            return;
        }
        let id = self.state.id();
        if self.reset_side_views.borrow().contains(&id) {
            return;
        }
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
        // 替换强类型状态时同步存活导航实例的滚动投影；否则关闭检点会
        // 用旧实例的 0 偏移覆盖刚注入的持久滚动位置。
        if let SideViewState::Nav(nav) = &state
            && let Some(runtime) = &self.nav
        {
            let pixels = crate::app_shell::ui_scale::scroll_from_logical(nav.scroll());
            runtime
                .scroll
                .set_offset(gpui::point(gpui::px(0.0), -pixels));
        }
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
        let view_state = self.view_state()?;
        self.reset_side_views.borrow_mut().remove(&id);
        self.cache.borrow_mut().insert(id, self.state.clone());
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
        self.checkpoint_nav_scroll();
        self.closed = true;
        let id = self.state.id();
        if self.reset_side_views.borrow().contains(&id) {
            return None;
        }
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
    reset_side_views: SideViewResetSuppressions,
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
            reset_side_views: Rc::default(),
        }
    }

    pub(crate) fn with_reset_suppressions(
        mut self,
        reset_side_views: SideViewResetSuppressions,
    ) -> Self {
        self.reset_side_views = reset_side_views;
        self
    }
}

impl SideViewControl<Entity<SideView>> for SideViewController<'_> {
    fn open(&mut self, id: SideViewId) -> Entity<SideView> {
        let cache = Rc::clone(&self.cache);
        let registry = Arc::clone(&self.registry);
        let writer = self.writer.clone();
        let write_barriers = Rc::clone(&self.write_barriers);
        let pending_final_states = Rc::clone(&self.pending_final_states);
        let reset_side_views = Rc::clone(&self.reset_side_views);
        let instance = self.cx.new(|_| {
            SideView::with_persistence_and_resets(
                id,
                cache,
                registry,
                writer,
                write_barriers,
                pending_final_states,
                reset_side_views,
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
            SideViewId::Explorer => Some(super::explorer::render_explorer(self, window, cx)),
            SideViewId::Commit => Some(super::commit::render_commit(self, window, cx)),
            SideViewId::AgentFiles => Some(super::agent_files_render::render_agent_files(
                self, window, cx,
            )),
            SideViewId::AgentHistory => {
                Some(super::agent_history::render_agent_history(self, window, cx))
            }
            SideViewId::Nav => Some(super::nav_render::render_nav(self, window, cx)),
        };
        // 复制路径确认按视图隔离：不同侧栏各自过期，不跨视图泄漏。
        let copy_feedback_id = match id {
            SideViewId::Explorer => "explorer-copy-feedback",
            SideViewId::AgentFiles => "agent-files-copy-feedback",
            _ => "side-view-copy-feedback",
        };
        let copied = self.copy_feedback.is_copied();
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .when_some(focus, |element, focus| {
                element.track_focus(&focus).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, window, cx| focus.focus(window, cx)),
                )
            })
            .when(id == SideViewId::Nav, |element| {
                element.on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.nav_escape(window, cx);
                    } else {
                        view.nav_key_down(event, window, cx);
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
                    // 过滤输入聚焦时导航键归输入框；Escape 清空查询。
                    let filter_focused = view
                        .commit_filter_input_for_key()
                        .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
                    if filter_focused {
                        if event.keystroke.key == "escape" {
                            view.commit_clear_filter(window, cx);
                        }
                        return;
                    }
                    if event.keystroke.key == "r" && event.keystroke.modifiers.control {
                        view.commit_rollback_selected(window, cx);
                    } else if event.keystroke.key == "down"
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                    {
                        view.commit_move_selection(1, cx);
                    } else if event.keystroke.key == "up"
                        && !event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.alt
                    {
                        view.commit_move_selection(-1, cx);
                    } else if event.keystroke.key == "pagedown" {
                        view.commit_move_selection_page(true, cx);
                    } else if event.keystroke.key == "pageup" {
                        view.commit_move_selection_page(false, cx);
                    } else if event.keystroke.key == "home" {
                        view.commit_move_selection(isize::MIN, cx);
                    } else if event.keystroke.key == "end" {
                        view.commit_move_selection(isize::MAX, cx);
                    } else if event.keystroke.key == "f5" {
                        view.commit_refresh(window, cx);
                    } else if event.keystroke.key == "enter" {
                        view.commit_activate_selected(window, cx);
                    } else if event.keystroke.key == "delete" {
                        view.commit_delete_selected(window, cx);
                    } else if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                        view.commit_open_selected_menu(window, cx);
                    }
                }))
            })
            .when(id == SideViewId::AgentFiles, |element| {
                element.on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    view.agent_files_key_down(event, window, cx);
                }))
            })
            .when(id == SideViewId::Explorer, |element| {
                // 树内键盘入口与快捷键目录共用同一 GPUI action。
                element
                    .key_context(super::EXPLORER_KEY_CONTEXT)
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerRenameSelected, window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_begin_rename_selected(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerOpenSelected, window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_activate_selected(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCancelInlineEdit, window, cx| {
                            if view.explorer_has_inline_input() {
                                view.explorer_cancel_inline_edit(cx);
                            } else if view.explorer_filter_active() {
                                view.explorer_clear_filter(window, cx);
                            }
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerDeleteSelected, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_delete_selection(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerRefresh, window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_refresh_selected(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCopySelected, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_clipboard_selection(
                                slterm_sidebar::FileClipboardMode::Copy,
                                cx,
                            );
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCutSelected, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_clipboard_selection(
                                slterm_sidebar::FileClipboardMode::Cut,
                                cx,
                            );
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerPasteSelected, window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_paste_selection(window, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectAll, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_select_all_visible(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectPrevious, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_move_selection(-1, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectNext, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_move_selection(1, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectFirst, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_select_edge(false, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerSelectLast, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_select_edge(true, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerCollapse, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_collapse_or_parent(cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |view, _: &super::explorer::ExplorerExpand, _window, cx| {
                            if view.explorer_has_inline_input() {
                                return;
                            }
                            view.explorer_expand_or_child(cx);
                        },
                    ))
                    .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                            view.explorer_open_selected_menu(window, cx);
                        }
                    }))
            })
            .when_some(content, |element, content| element.child(content))
            .when(copied, |element| {
                let language = cx.global::<crate::app_shell::config::Settings>().language;
                let theme = cx.theme();
                element.child(
                    div()
                        .id("side-view-copy-feedback")
                        .debug_selector(move || copy_feedback_id.to_owned())
                        .absolute()
                        .bottom(crate::app_shell::ui_scale::px(8.0))
                        .right(crate::app_shell::ui_scale::px(8.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background.opacity(0.96))
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(format!(
                            "✓ {}",
                            language.text(crate::i18n::Message::CommonCopied)
                        )),
                )
            })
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
#[path = "side_view_state_persistence_tests.rs"]
mod side_view_state_persistence_tests;

#[cfg(all(test, feature = "gpui-test-support"))]
#[path = "side_view_gpui_persistence_tests.rs"]
mod side_view_gpui_persistence_tests;
