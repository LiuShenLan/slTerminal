//! Agent 根快照与 Document 打开授权：根集合派生、后台扫描与文件树同步。
//!
//! 根快照按目录真实存在分组：存在根进入文件树，缺失与未解析根只进入
//! 「未发现」组。授权只按已解析真实目录计算，前台不触碰 home 与设置文件。

use std::collections::BTreeSet;

use gpui::{Context, Window};
use slterm_path::{CanonicalPath, PathGrant};
use slterm_settings::{
    AgentDisplayMode, AgentRootCapabilities, AgentRootId, AgentRootVisibility, UnresolvedAgentRoot,
};
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::task_service::{CancellationToken, TaskId};
use crate::agent_dirs::AgentGlobalDir;
use crate::agent_root_service::{AgentRootLoadError, AgentRootRegistry, AgentRootsScan};

/// 存在根：树路径与持久身份路径分离，身份使用设置中的稳定词法路径。
#[derive(Clone, Debug)]
pub(super) struct AgentRootView {
    pub(super) root_id: AgentRootId,
    pub(super) display_name: String,
    /// 持久分区身份路径（内置为 home 拼接路径，自定义为设置词法路径）。
    pub(super) identity_path: String,
    /// 文件树读取与授权使用的真实目录。
    pub(super) path: CanonicalPath,
    pub(super) visibility: AgentRootVisibility,
    pub(super) capabilities: AgentRootCapabilities,
    pub(super) cli_id: Option<String>,
}

/// 「未发现」组条目：只展示名称与预期目录，不读取、不监听、不可选中。
#[derive(Clone, Debug)]
pub(super) struct AgentMissingRootView {
    pub(super) root_id: Option<AgentRootId>,
    /// 空名称表示无法解析且没有可展示名称，由界面使用封闭文案。
    pub(super) display_name: String,
    pub(super) expected_path: Option<String>,
    pub(super) custom: bool,
}

/// 一次成功扫描的根基准；展示可见性在快照投影时由当前配置叠加。
#[derive(Clone, Debug, Default)]
pub(super) struct AgentRootsBase {
    pub(super) existing: Vec<AgentRootView>,
    pub(super) missing: Vec<AgentMissingRootView>,
}

impl AgentRootsBase {
    /// 当前配置仍声明的根身份；缺失根也算声明，不能按运行期消失删除分区。
    pub(super) fn known_identities(&self) -> BTreeSet<(AgentRootId, String)> {
        let existing = self
            .existing
            .iter()
            .map(|root| (root.root_id, root.identity_path.clone()));
        let missing = self
            .missing
            .iter()
            .filter_map(|root| Some((root.root_id?, root.expected_path.clone()?)));
        existing.chain(missing).collect()
    }
}

/// 交给视图与 watcher 的不可变快照。
#[derive(Clone, Debug, Default)]
pub(super) struct AgentRootsSnapshot {
    /// 只有成功加载过的基准才能参与删除差异清理；未加载时视图保持加载态。
    pub(super) loaded: bool,
    pub(super) existing: Vec<AgentRootView>,
    pub(super) missing: Vec<AgentMissingRootView>,
    pub(super) error: Option<AgentRootLoadError>,
}

impl AgentRootsSnapshot {
    pub(super) fn known_identities(&self) -> BTreeSet<(AgentRootId, String)> {
        AgentRootsBase {
            existing: self.existing.clone(),
            missing: self.missing.clone(),
        }
        .known_identities()
    }
}

fn placeholder_visibility() -> AgentRootVisibility {
    AgentRootVisibility {
        display_mode: AgentDisplayMode::All,
        custom_names: Vec::new(),
        runtime_names: Vec::new(),
        show_runtime_files: true,
    }
}

/// 由一次扫描构建根基准；目录存在但为空仍算存在。
pub(super) fn base_from_scan(scan: &AgentRootsScan) -> AgentRootsBase {
    let mut base = AgentRootsBase::default();
    append_builtins(&mut base, &scan.dirs, &scan.registry);
    append_custom(
        &mut base,
        &scan.registry,
        &scan.unresolved,
        &scan.missing_roots,
    );
    sort_missing(&mut base);
    base
}

/// 读取失败时仍保留内置根；自定义根不猜测。
fn builtin_base(dirs: &[AgentGlobalDir], registry: &AgentRootRegistry) -> AgentRootsBase {
    let mut base = AgentRootsBase::default();
    append_builtins(&mut base, dirs, registry);
    sort_missing(&mut base);
    base
}

fn append_builtins(
    base: &mut AgentRootsBase,
    dirs: &[AgentGlobalDir],
    registry: &AgentRootRegistry,
) {
    for dir in dirs {
        let identity_path = dir.path.to_str().map(str::to_owned);
        if dir.exists {
            let Some(lexical) = CanonicalPath::new(dir.path.clone()).ok() else {
                base.missing.push(AgentMissingRootView {
                    root_id: Some(dir.root_id),
                    display_name: dir.display_name.clone(),
                    expected_path: identity_path,
                    custom: false,
                });
                continue;
            };
            let path = registry
                .builtin_real(dir.root_id)
                .cloned()
                .unwrap_or(lexical);
            // 祖先内置根的写能力覆盖嵌套内置根；菜单按同一并集展示。
            let capabilities = registry
                .capability_union_at(&path)
                .unwrap_or_else(|| registry.builtin_capabilities(dir.root_id));
            base.existing.push(AgentRootView {
                root_id: dir.root_id,
                display_name: dir.display_name.clone(),
                identity_path: identity_path.unwrap_or_default(),
                path,
                visibility: placeholder_visibility(),
                capabilities,
                cli_id: Some(dir.cli_id.clone()),
            });
        } else {
            base.missing.push(AgentMissingRootView {
                root_id: Some(dir.root_id),
                display_name: dir.display_name.clone(),
                expected_path: identity_path,
                custom: false,
            });
        }
    }
}

fn append_custom(
    base: &mut AgentRootsBase,
    registry: &AgentRootRegistry,
    unresolved: &[UnresolvedAgentRoot],
    missing_roots: &[slterm_settings::AgentRoot],
) {
    for (root, real) in registry.custom_roots_with_real() {
        base.existing.push(AgentRootView {
            root_id: root.id(),
            display_name: root.display_name().to_owned(),
            identity_path: root.path().to_owned(),
            path: real.clone(),
            visibility: placeholder_visibility(),
            // 自定义根允许嵌套：视图能力取覆盖并集，菜单与授权同源。
            capabilities: registry
                .capability_union_at(real)
                .unwrap_or_else(|| root.capabilities()),
            cli_id: None,
        });
    }
    for root in missing_roots {
        base.missing.push(AgentMissingRootView {
            root_id: Some(root.id()),
            display_name: root.display_name().to_owned(),
            expected_path: Some(root.path().to_owned()),
            custom: true,
        });
    }
    for unresolved in unresolved {
        base.missing.push(missing_from_unresolved(unresolved));
    }
}

fn sort_missing(base: &mut AgentRootsBase) {
    base.missing.sort_by(|left, right| {
        left.display_name
            .to_lowercase()
            .cmp(&right.display_name.to_lowercase())
            .then_with(|| left.display_name.cmp(&right.display_name))
    });
}

fn missing_from_unresolved(unresolved: &UnresolvedAgentRoot) -> AgentMissingRootView {
    AgentMissingRootView {
        root_id: unresolved.id(),
        display_name: unresolved.display_name().unwrap_or_default().to_owned(),
        expected_path: unresolved.path().map(str::to_owned),
        custom: true,
    }
}

/// 设置中自定义根的身份、路径或能力变化都必须推进授权代次。
fn root_configuration_changed(
    previous: &[slterm_settings::AgentRoot],
    next: &[slterm_settings::AgentRoot],
) -> bool {
    fn project(
        roots: &[slterm_settings::AgentRoot],
    ) -> std::collections::BTreeMap<AgentRootId, (String, AgentRootCapabilities)> {
        roots
            .iter()
            .map(|root| (root.id(), (root.path().to_owned(), root.capabilities())))
            .collect()
    }
    project(previous) != project(next)
}

impl AppRoot {
    /// Agent 树文件打开：活跃项目聚焦组 + 统一 Document 打开链。
    pub(super) fn handle_agent_files_open(
        &mut self,
        path: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(project_id) = self.snapshot.registry().active() else {
            super::events::notify_open_file_no_project(cx);
            return;
        };
        let target_group = match self.focused_group(project_id, cx) {
            Ok(group) => group,
            Err(error) => {
                log::warn!("Agent 文件打开目标组不可用: {error:?}");
                super::events::notify_open_file_failed(cx);
                return;
            }
        };
        let mut request = match self.prepare_document_open(project_id, target_group, path, false) {
            Ok(request) => request,
            Err(error) => {
                log::warn!("Agent 文件打开准备失败: {error:?}");
                super::events::notify_open_file_failed_with(&error, cx);
                return;
            }
        };
        request.read_grants = self.agent_root_grants_for_path(&request.path);
        self.queue_document_open(
            request,
            Some(Box::new(|result, _window, cx| {
                if let Err(error) = result {
                    super::events::notify_open_file_failed_with(&error, cx);
                }
            })),
            window,
            cx,
        );
    }

    /// 具体路径的根能力并集（含嵌套根与历史目录强制只读），只读内存注册表。
    pub(super) fn agent_files_capabilities_at(
        &self,
        path: &CanonicalPath,
    ) -> Option<slterm_settings::AgentRootCapabilities> {
        self.agent_root_registry.as_ref()?.capability_union_at(path)
    }

    /// 覆盖该路径的 Agent 根授权；与恢复、Hooks 共用同一构造器。
    pub(super) fn agent_root_grants_for_path(&self, path: &CanonicalPath) -> Vec<PathGrant> {
        self.agent_root_registry
            .as_ref()
            .map_or_else(Vec::new, |registry| {
                crate::agent_root_service::agent_grants_for_path(registry, path)
            })
    }

    /// Document 打开／保存授权：项目根并集再叠加 Agent 根能力。
    pub(super) fn document_grants(
        &self,
        document_id: slterm_document::DocumentId,
    ) -> Vec<PathGrant> {
        let mut grants =
            crate::app_shell::documents::document_project_grants(&self.snapshot, document_id);
        let path = self
            .snapshot
            .documents()
            .find(|(id, _)| *id == document_id)
            .map(|(_, location)| location.canonical_path().clone());
        if let Some(path) = path {
            grants.extend(self.agent_root_grants_for_path(&path));
        }
        if let Some(grant) = self.document_runtime_write_grants.get(&document_id) {
            grants.push(grant.clone());
        }
        grants
    }

    /// 该文档是否按项目与 Agent 根授权的并集获得写能力。
    pub(super) fn document_write_allowed(&self, id: slterm_document::DocumentId) -> bool {
        let Some((_, location)) = self
            .snapshot
            .documents()
            .find(|(candidate, _)| *candidate == id)
        else {
            return false;
        };
        let path = location.canonical_path().as_path();
        if self
            .documents
            .session(id)
            .is_some_and(|session| session.is_protected_read_only())
            || crate::ai_hook::is_managed_cli_config(path)
        {
            return false;
        }
        let grants = self.document_grants(id);
        let generation = crate::app_shell::authorization::current_generation();
        let request = slterm_path::PathRequest {
            operation: slterm_path::PathOperation::Write,
            lexical_path: location.canonical_path().as_path().to_path_buf(),
            root_hints: Vec::new(),
            session_grant: None,
            expected_authorization_generation: generation,
        };
        slterm_path::PathPolicy::authorize(&request, location, &grants, generation).is_ok()
    }

    /// 单个会话的授权只读态必须由当前授权并集派生。
    pub(super) fn apply_document_capability_read_only(&mut self, id: slterm_document::DocumentId) {
        let writable = self.document_write_allowed(id);
        let _ = self.documents.set_capability_read_only(id, !writable);
    }

    /// 能力变化后刷新全部已打开文档的只读态；不丢正文、不重开面板。
    pub(super) fn refresh_document_capability_read_only(&mut self, cx: &mut Context<'_, Self>) {
        let ids = self
            .snapshot
            .documents()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for id in &ids {
            self.apply_document_capability_read_only(*id);
        }
        for id in ids {
            self.broadcast_document_metadata(id, cx);
        }
    }

    /// 视图渲染与 watcher 共用的快照：叠加当前 Agent 文件展示配置。
    pub(super) fn agent_files_roots(&self) -> AgentRootsSnapshot {
        let mut snapshot = AgentRootsSnapshot {
            loaded: self.agent_roots_loaded,
            existing: self.agent_roots_base.existing.clone(),
            missing: self.agent_roots_base.missing.clone(),
            error: self.agent_roots_error,
        };
        if !self.agent_roots_loaded {
            return AgentRootsSnapshot::default();
        }
        for root in &mut snapshot.existing {
            root.visibility = self
                .agent_files_config
                .visibility(root.cli_id.as_deref(), root.root_id);
        }
        snapshot
    }

    /// 视图打开/根同步：安装运行态并交给视图自行读取。
    pub(super) fn sync_agent_files_roots(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let roots = self.agent_files_roots();
        let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() else {
            return;
        };
        view.update(cx, |view, cx| {
            view.ensure_agent_files_filter_input(window, cx);
            view.agent_files_sync(roots, cx);
        });
    }

    /// 后台根快照回投：只同步根与读取，输入框由下一次带窗口的同步安装。
    pub(super) fn sync_agent_files_roots_after_load(&mut self, cx: &mut Context<'_, Self>) {
        let roots = self.agent_files_roots();
        let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() else {
            return;
        };
        view.update(cx, |view, cx| view.agent_files_sync(roots, cx));
        self.reconcile_fs_watch();
    }

    /// 首帧后单任务扫描 Agent 根；前台不触碰 home 与设置文件。
    pub(super) fn ensure_agent_roots_loading(&mut self, cx: &mut Context<'_, Self>) {
        if self.agent_roots_loaded || self.agent_roots_scan_in_flight {
            return;
        }
        self.start_agent_roots_scan(false, cx);
    }

    /// 手动与自动重扫共用单任务；扫描期间的新请求只保留合并位。
    pub(super) fn start_agent_roots_scan(&mut self, manual: bool, cx: &mut Context<'_, Self>) {
        #[cfg(all(test, feature = "gpui-test-support"))]
        if self.agent_roots_scan_for_test.is_none() {
            // 测试根不读取真实 home；显式注入扫描后才运行。
            self.agent_roots_loaded = true;
            return;
        }
        if self.agent_roots_scan_in_flight {
            // 首次加载已覆盖全部根；自动请求不排队第二次扫描。
            if !self.agent_roots_loaded && !manual {
                return;
            }
            self.agent_roots_scan_again = true;
            self.agent_roots_scan_pending_manual |= manual;
            if manual && let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned()
            {
                // 按钮保持禁用，合并请求仍显示进行中。
                view.update(cx, |view, cx| view.agent_files_set_scanning(true, cx));
            }
            return;
        }
        self.agent_roots_scan_in_flight = true;
        self.agent_roots_scan_manual = manual;
        self.agent_roots_scan_pending_manual = false;
        if let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() {
            view.update(cx, |view, cx| view.agent_files_set_scanning(true, cx));
        }
        let executor = cx.background_executor().clone();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let scan_override = self.agent_roots_scan_for_test.clone();
        let task = TaskId::AgentRootsScan;
        let scan_task = cx.spawn(async move |this, cx| {
            let scan = executor
                .spawn(async move {
                    #[cfg(all(test, feature = "gpui-test-support"))]
                    if let Some(scan) = scan_override {
                        return scan();
                    }
                    crate::agent_root_service::scan_agent_roots()
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(task);
                root.finish_agent_roots_scan(scan, cx);
            });
        });
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || scan_task);
        if registration.is_err() {
            self.agent_roots_scan_in_flight = false;
            if let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() {
                view.update(cx, |view, cx| view.agent_files_set_scanning(false, cx));
            }
        }
    }

    fn finish_agent_roots_scan(&mut self, scan: AgentRootsScan, cx: &mut Context<'_, Self>) {
        let manual = std::mem::replace(&mut self.agent_roots_scan_manual, false);
        self.agent_roots_scan_in_flight = false;
        let failed = scan.error.is_some();
        if failed {
            log::warn!("agent roots scan failed; keeping previous roots");
        }
        self.apply_agent_roots_scan(scan, manual, cx);
        let scan_again = std::mem::take(&mut self.agent_roots_scan_again);
        let next_manual = std::mem::take(&mut self.agent_roots_scan_pending_manual);
        if scan_again {
            self.start_agent_roots_scan(next_manual, cx);
        } else if let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() {
            view.update(cx, |view, cx| {
                view.agent_files_finish_scan(manual && failed, cx);
            });
        }
    }

    /// 扫描回投：成功才替换根基准并清理设置中已删除的根分区；失败保持上次
    /// 运行快照（首次失败按内置占位初始化），只显式更新错误字段。
    fn apply_agent_roots_scan(
        &mut self,
        scan: AgentRootsScan,
        manual: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let error = scan.error;
        let was_loaded = self.agent_roots_loaded;
        if let Some(error) = error {
            if was_loaded {
                if manual {
                    self.agent_roots_error = Some(error);
                }
                self.agent_roots_loaded = true;
                self.sync_agent_files_roots_after_load(cx);
                cx.notify();
                return;
            }
            // 首次读取失败仍保留内置根占位，不把损坏配置伪装成空根集合。
            self.agent_roots_base = builtin_base(&scan.dirs, &scan.registry);
            self.agent_root_identities = self.agent_roots_base.known_identities();
            self.agent_global_dirs = Some(scan.dirs);
            self.custom_agent_roots = Vec::new();
            self.builtin_agent_root_writes = scan.builtin_writes;
            self.unresolved_agent_roots = Vec::new();
            self.missing_agent_roots.clear();
            self.unresolved_root_identities.clear();
            self.agent_root_registry = Some(scan.registry);
            self.agent_roots_error = Some(error);
            self.agent_roots_loaded = true;
            self.sync_agent_files_roots_after_load(cx);
            cx.notify();
            return;
        }
        let previous_roots = self.custom_agent_roots.clone();
        let previous_registry = self.agent_root_registry.clone();
        let previous_signature = previous_registry
            .as_ref()
            .map(|registry| registry.authorization_signature())
            .unwrap_or_default();
        let base = base_from_scan(&scan);
        let next = base.known_identities();
        let removed = self
            .agent_root_identities
            .difference(&next)
            .map(|(root_id, _)| *root_id)
            .collect::<BTreeSet<_>>();
        for root_id in &removed {
            self.agent_files_remove_root(*root_id, cx);
            self.pending_runtime_cleanup.insert(*root_id);
        }
        self.agent_root_identities = next;
        self.agent_roots_base = base;
        self.agent_global_dirs = Some(scan.dirs);
        self.custom_agent_roots = scan.roots;
        self.builtin_agent_root_writes = scan.builtin_writes;
        self.missing_agent_roots = scan
            .missing_roots
            .iter()
            .map(|root| (root.id(), root.path().to_owned()))
            .collect();
        self.unresolved_root_identities = scan
            .unresolved
            .iter()
            .filter_map(|root| Some((root.id()?, root.path()?.to_owned())))
            .collect();
        self.unresolved_agent_roots = scan.unresolved;
        let next_signature = scan.registry.authorization_signature();
        let next_roots_for_audit = self.custom_agent_roots.clone();
        let authorization_changed = self.record_authorization_transition(
            &previous_signature,
            &next_signature,
            &previous_roots,
            &next_roots_for_audit,
            &scan.registry,
        );
        self.agent_root_registry = Some(scan.registry);
        self.agent_roots_error = None;
        self.agent_roots_loaded = true;
        if authorization_changed {
            self.refresh_document_capability_read_only(cx);
        }
        self.sync_agent_files_roots_after_load(cx);
        self.flush_pending_agent_root_runtime_cleanup(cx);
        cx.notify();
    }

    /// 授权事实是否变化；变化必须推进代次并写去内容化的能力审计。
    #[allow(clippy::too_many_arguments)]
    fn record_authorization_transition(
        &mut self,
        previous_signature: &std::collections::BTreeMap<
            (AgentRootId, String),
            (String, bool, bool),
        >,
        next_signature: &std::collections::BTreeMap<(AgentRootId, String), (String, bool, bool)>,
        previous_roots: &[slterm_settings::AgentRoot],
        next_roots: &[slterm_settings::AgentRoot],
        next_registry: &AgentRootRegistry,
    ) -> bool {
        let changed = previous_signature != next_signature
            || root_configuration_changed(previous_roots, next_roots);
        if !changed {
            return false;
        }
        crate::app_shell::authorization::advance_generation();
        let mut audit_path = None;
        for (key, next) in next_signature {
            if previous_signature.get(key) != Some(next) && !next.0.is_empty() {
                audit_path = Some(std::path::PathBuf::from(&next.0));
                break;
            }
        }
        if audit_path.is_none() {
            for (key, previous) in previous_signature {
                if next_signature.get(key).is_none() && !previous.0.is_empty() {
                    audit_path = Some(std::path::PathBuf::from(&previous.0));
                    break;
                }
            }
        }
        if audit_path.is_none() {
            for root in next_roots {
                let Some(previous) = previous_roots.iter().find(|old| old.id() == root.id()) else {
                    continue;
                };
                if previous.path() != root.path() || previous.capabilities() != root.capabilities()
                {
                    audit_path = next_registry
                        .real_path(root.id())
                        .map(|real| real.as_path().to_path_buf());
                    if audit_path.is_some() {
                        break;
                    }
                }
            }
        }
        let event = match audit_path.as_deref() {
            Some(path) => crate::audit::AuditEvent::new(
                "agent_root_capability",
                "settings_agent_roots",
                crate::audit::AuditResult::Ok,
            )
            .with_path(path),
            None => crate::audit::AuditEvent::new(
                "agent_root_capability",
                "settings_agent_roots",
                crate::audit::AuditResult::Ok,
            ),
        };
        crate::audit::record(event);
        true
    }

    /// 设置页提交后的根变更：重建根基准并清理被撤销身份的分区。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_custom_agent_root_change(
        &mut self,
        dirs: Vec<AgentGlobalDir>,
        roots: Vec<slterm_settings::AgentRoot>,
        mut registry: AgentRootRegistry,
        missing_roots: Vec<slterm_settings::AgentRoot>,
        unresolved_roots: Vec<UnresolvedAgentRoot>,
        cx: &mut Context<'_, Self>,
    ) {
        registry.set_builtin_capabilities(&self.builtin_agent_root_writes);
        let decoded_unresolved = self
            .unresolved_agent_roots
            .iter()
            .filter(|entry| entry.has_raw_entry())
            .cloned()
            .collect::<Vec<_>>();
        let mut unresolved = decoded_unresolved;
        unresolved.extend(unresolved_roots.iter().cloned());
        let scan = AgentRootsScan {
            dirs,
            roots,
            builtin_writes: self.builtin_agent_root_writes.clone(),
            unresolved: unresolved.clone(),
            missing_roots,
            registry,
            error: None,
        };
        let previous_roots = self.custom_agent_roots.clone();
        let previous_registry = self.agent_root_registry.clone();
        let previous_signature = previous_registry
            .as_ref()
            .map(|registry| registry.authorization_signature())
            .unwrap_or_default();
        let next_signature = scan.registry.authorization_signature();
        let base = base_from_scan(&scan);
        let next = base.known_identities();
        let removed = self
            .agent_root_identities
            .difference(&next)
            .map(|(root_id, _)| *root_id)
            .collect::<BTreeSet<_>>();
        for root_id in &removed {
            self.agent_files_remove_root(*root_id, cx);
            self.pending_runtime_cleanup.insert(*root_id);
        }
        self.agent_root_identities = next;
        self.agent_roots_base = base;
        self.missing_agent_roots = scan
            .missing_roots
            .iter()
            .map(|root| (root.id(), root.path().to_owned()))
            .collect();
        self.unresolved_root_identities = unresolved_roots
            .iter()
            .filter_map(|root| Some((root.id()?, root.path()?.to_owned())))
            .collect();
        let authorization_changed = self.record_authorization_transition(
            &previous_signature,
            &next_signature,
            &previous_roots,
            &scan.roots,
            &scan.registry,
        );
        self.agent_global_dirs = Some(scan.dirs);
        self.custom_agent_roots = scan.roots;
        self.unresolved_agent_roots = scan.unresolved;
        self.agent_root_registry = Some(scan.registry);
        self.agent_roots_error = None;
        self.agent_roots_loaded = true;
        if authorization_changed {
            self.refresh_document_capability_read_only(cx);
        }
        self.sync_agent_files_roots_after_load(cx);
        self.flush_pending_agent_root_runtime_cleanup(cx);
        cx.notify();
    }

    /// 侧栏由隐藏/关闭变为可见时自动探测全部根一次；失败静默。
    pub(super) fn note_agent_files_visibility(&mut self, cx: &mut Context<'_, Self>) {
        let visible = self.side_views.state().is_visible()
            && self
                .side_views
                .state()
                .button_is_visible(SideViewId::AgentFiles)
            && self
                .side_views
                .state()
                .open_slot(SideViewId::AgentFiles)
                .is_some();
        let became_visible = visible && !self.agent_files_visible_last;
        self.agent_files_visible_last = visible;
        if became_visible {
            self.start_agent_roots_scan(false, cx);
        }
    }

    /// 设置中撤销或改路径的根：运行态与持久分区一并清理，视图关闭也生效。
    pub(super) fn agent_files_remove_root(
        &mut self,
        root_id: AgentRootId,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = self.side_views.instance(SideViewId::AgentFiles).cloned() {
            view.update(cx, |view, cx| view.agent_files_remove_root(root_id, cx));
        } else {
            let _ =
                self.side_view_persistence
                    .edit_side_view_state(SideViewId::AgentFiles, |state| {
                        state.remove_agent_root(root_id);
                    });
        }
        cx.notify();
    }

    /// watcher 根失败回投：对失败的内置/自定义根触发一次存在性复核。
    /// 低频自动复核：只在 Agent 文件树真实可见时登记同一扫描任务；
    /// 缺失目录重新出现后按既有根注册、查重、授权与 watcher 链恢复。
    pub(super) fn recheck_agent_roots_if_visible(&mut self, cx: &mut Context<'_, Self>) {
        let state = self.side_views.state();
        if !(state.is_visible() && state.open_slot(SideViewId::AgentFiles).is_some()) {
            return;
        }
        self.start_agent_roots_scan(false, cx);
    }

    pub(super) fn recheck_agent_roots_after_watch_failure(
        &mut self,
        failed: &[std::path::PathBuf],
        cx: &mut Context<'_, Self>,
    ) {
        let known = self
            .agent_files_roots()
            .existing
            .iter()
            .map(|root| root.path.as_path().to_path_buf())
            .collect::<BTreeSet<_>>();
        if failed.iter().any(|path| known.contains(path)) {
            self.start_agent_roots_scan(false, cx);
        }
    }
}

#[cfg(test)]
mod roots_projection_tests {
    use super::*;
    use std::sync::Arc;

    fn root_id(seed: u8) -> AgentRootId {
        let mut bytes = [0_u8; 16];
        bytes[0] = 0x01;
        bytes[1] = 0x8f;
        bytes[2] = 0x2f;
        bytes[3] = 0x7c;
        bytes[4] = 0x8f;
        bytes[5] = 0x5a;
        bytes[6] = 0x7c ^ seed;
        bytes[7] = 0x3d;
        bytes[8] = 0x9e;
        bytes[9] = 0x2b;
        bytes[10] = 0x4a;
        bytes[11] = 0x6f;
        bytes[12] = 0x8c;
        bytes[13] = 0x1d;
        bytes[14] = 0x0e;
        bytes[15] = 0x2b ^ seed;
        AgentRootId::from_bytes(bytes).unwrap()
    }

    fn custom(
        seed: u8,
        path: &std::path::Path,
        capabilities: AgentRootCapabilities,
    ) -> slterm_settings::AgentRoot {
        slterm_settings::AgentRoot::custom(
            root_id(seed),
            format!("根 {seed}"),
            path.to_string_lossy().into_owned(),
        )
        .unwrap()
        .with_capabilities(capabilities)
    }

    fn registry() -> AgentRootRegistry {
        AgentRootRegistry::new(Arc::new(
            crate::platform::project_paths::SystemProjectPathResolver,
        ))
    }

    fn scan(registry: AgentRootRegistry, roots: Vec<slterm_settings::AgentRoot>) -> AgentRootsScan {
        AgentRootsScan {
            dirs: Vec::new(),
            roots,
            builtin_writes: std::collections::BTreeMap::new(),
            unresolved: Vec::new(),
            missing_roots: Vec::new(),
            registry,
            error: None,
        }
    }

    /// 自定义根嵌套时，内层根的根视图能力取覆盖并集（菜单据此展示）。
    #[test]
    fn nested_custom_root_view_shows_union_capabilities() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let outer_root = custom(
            1,
            &outer,
            AgentRootCapabilities {
                write: false,
                terminal: true,
            },
        );
        let inner_root = custom(
            2,
            &inner,
            AgentRootCapabilities {
                write: true,
                terminal: false,
            },
        );
        let mut registry = registry();
        registry
            .register(
                outer_root.clone(),
                &CanonicalPath::new(outer.clone()).unwrap(),
            )
            .unwrap();
        registry
            .register(
                inner_root.clone(),
                &CanonicalPath::new(inner.clone()).unwrap(),
            )
            .unwrap();

        let base = base_from_scan(&scan(registry, vec![outer_root, inner_root]));
        let inner_view = base
            .existing
            .iter()
            .find(|view| view.root_id == root_id(2))
            .unwrap();
        assert!(inner_view.capabilities.allows_write());
        assert!(inner_view.capabilities.allows_terminal());
    }

    /// 内置根嵌套时，嵌套根的根视图能力被祖先根覆盖。
    #[test]
    fn nested_builtin_root_view_shows_ancestor_capability() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join(".gemini");
        let inner = outer.join("antigravity-cli");
        std::fs::create_dir_all(&inner).unwrap();
        let outer_id = root_id(9);
        let inner_id = root_id(8);
        let mut registry = registry();
        registry
            .add_builtin(
                outer_id,
                "外".into(),
                &CanonicalPath::new(outer.clone()).unwrap(),
            )
            .unwrap();
        registry
            .add_builtin(
                inner_id,
                "内".into(),
                &CanonicalPath::new(inner.clone()).unwrap(),
            )
            .unwrap();
        registry.set_builtin_write(outer_id, true);
        let mut builtin_writes = std::collections::BTreeMap::new();
        builtin_writes.insert(outer_id, true);
        registry.set_builtin_capabilities(&builtin_writes);
        let dirs = vec![
            crate::agent_dirs::AgentGlobalDir {
                cli_id: "gemini".into(),
                root_id: outer_id,
                display_name: "外".into(),
                path: outer,
                exists: true,
            },
            crate::agent_dirs::AgentGlobalDir {
                cli_id: "antigravity".into(),
                root_id: inner_id,
                display_name: "内".into(),
                path: inner,
                exists: true,
            },
        ];
        let mut scan = scan(registry, Vec::new());
        scan.dirs = dirs;
        let base = base_from_scan(&scan);
        let inner_view = base
            .existing
            .iter()
            .find(|view| view.root_id == inner_id)
            .unwrap();
        assert!(
            inner_view.capabilities.allows_write(),
            "祖先内置根的写能力必须覆盖嵌套内置根的视图能力"
        );
        assert!(!inner_view.capabilities.allows_terminal());
    }
}
