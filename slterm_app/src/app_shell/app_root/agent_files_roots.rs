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
            base.existing.push(AgentRootView {
                root_id: dir.root_id,
                display_name: dir.display_name.clone(),
                identity_path: identity_path.unwrap_or_default(),
                path,
                visibility: placeholder_visibility(),
                // 内置根固定只读、禁止终端。
                capabilities: AgentRootCapabilities::READ_ONLY,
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
            capabilities: root.capabilities(),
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
            return;
        };
        let target_group = match self.focused_group(project_id, cx) {
            Ok(group) => group,
            Err(_) => return,
        };
        let mut request = match self.prepare_document_open(project_id, target_group, path, false) {
            Ok(request) => request,
            Err(_) => return,
        };
        request.read_grants = self.agent_root_grants_for_path(&request.path);
        self.queue_document_open(request, None, window, cx);
    }

    /// 覆盖该路径的 Agent 根只读／可写授权；根快照未就绪时为空。
    pub(super) fn agent_root_grants_for_path(&self, path: &CanonicalPath) -> Vec<PathGrant> {
        let Some(registry) = self.agent_root_registry.as_ref() else {
            return Vec::new();
        };
        let mut grants = Vec::new();
        for (_, _, root_path) in registry.builtin_roots() {
            if path.as_path().starts_with(root_path.as_path()) {
                // 内置根固定只读、禁止终端。
                grants.push(PathGrant::agent_root(root_path.clone(), false, false));
            }
        }
        for (root, root_path) in registry.custom_roots_with_real() {
            if path.as_path().starts_with(root_path.as_path()) {
                grants.push(PathGrant::agent_root(
                    root_path.clone(),
                    root.capabilities().allows_write(),
                    root.capabilities().allows_terminal(),
                ));
            }
        }
        grants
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
        grants
    }

    /// 视图渲染与 watcher 共用的快照：叠加当前 Agent 文件展示配置。
    pub(super) fn agent_files_roots(&self) -> AgentRootsSnapshot {
        let mut snapshot = AgentRootsSnapshot {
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

    /// 扫描回投：成功才替换根基准并清理设置中已删除的根分区。
    ///
    /// 自动重扫失败只保留上次基准与旧错误状态，不产生新的用户提示。
    fn apply_agent_roots_scan(
        &mut self,
        scan: AgentRootsScan,
        manual: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let error = scan.error;
        if error.is_none() {
            let base = base_from_scan(&scan);
            let next = base.known_identities();
            let authorization_changed = self.agent_root_identities != next
                || root_configuration_changed(&self.custom_agent_roots, &scan.roots);
            let removed = self
                .agent_root_identities
                .difference(&next)
                .map(|(root_id, _)| *root_id)
                .collect::<BTreeSet<_>>();
            for root_id in removed {
                self.agent_files_remove_root(root_id, cx);
            }
            self.agent_root_identities = next;
            self.agent_roots_base = base;
            if authorization_changed {
                crate::app_shell::authorization::advance_generation();
            }
        } else if !self.agent_roots_loaded {
            // 首次读取失败仍保留内置根占位，不把损坏配置伪装成空根集合。
            self.agent_roots_base = builtin_base(&scan.dirs, &scan.registry);
            self.agent_root_identities = self.agent_roots_base.known_identities();
        }
        self.agent_global_dirs = Some(scan.dirs);
        self.custom_agent_roots = scan.roots;
        self.unresolved_agent_roots = scan.unresolved;
        self.agent_root_registry = Some(scan.registry);
        let was_loaded = self.agent_roots_loaded;
        self.agent_roots_error = match error {
            Some(error) if manual || !was_loaded => Some(error),
            Some(_) => self.agent_roots_error,
            None => None,
        };
        self.agent_roots_loaded = true;
        self.sync_agent_files_roots_after_load(cx);
        cx.notify();
    }

    /// 设置页提交后的根变更：重建根基准并清理被撤销身份的分区。
    pub(super) fn apply_custom_agent_root_change(
        &mut self,
        dirs: Vec<AgentGlobalDir>,
        roots: Vec<slterm_settings::AgentRoot>,
        registry: AgentRootRegistry,
        cx: &mut Context<'_, Self>,
    ) {
        let scan = AgentRootsScan {
            dirs,
            roots,
            unresolved: Vec::new(),
            missing_roots: Vec::new(),
            registry,
            error: None,
        };
        let base = base_from_scan(&scan);
        let next = base.known_identities();
        let authorization_changed = self.agent_root_identities != next
            || root_configuration_changed(&self.custom_agent_roots, &scan.roots);
        let removed = self
            .agent_root_identities
            .difference(&next)
            .map(|(root_id, _)| *root_id)
            .collect::<BTreeSet<_>>();
        for root_id in removed {
            self.agent_files_remove_root(root_id, cx);
        }
        self.agent_root_identities = next;
        self.agent_roots_base = base;
        if authorization_changed {
            crate::app_shell::authorization::advance_generation();
        }
        self.agent_global_dirs = Some(scan.dirs);
        self.custom_agent_roots = scan.roots;
        self.unresolved_agent_roots = scan.unresolved;
        self.agent_root_registry = Some(scan.registry);
        self.agent_roots_error = None;
        self.agent_roots_loaded = true;
        self.sync_agent_files_roots_after_load(cx);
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
