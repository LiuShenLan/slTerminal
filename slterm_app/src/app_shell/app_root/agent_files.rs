//! Agent 全局文件树：多根共享一棵树、一个滚动区与一份 ViewState。
//!
//! 每根独立 `FileTreeModel`，渲染按根顺序拼接；根标题行可折叠。读取串行，
//! 旧回执由各模型代次拒绝。运行态只消费目录读取与授权结果，不另建通道。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;

use gpui::{AppContext as _, Context, Focusable as _, ScrollHandle, Task, Window};
use gpui_component::input::{InputEvent, InputState};
use slterm_path::CanonicalPath;
use slterm_settings::{AgentRootCapabilities, AgentRootId, AgentRootVisibility};
use slterm_sidebar::{
    AgentFilesState, AgentRootIdentity, AgentRootPath, DirectoryReadRequest, DirectoryStatus,
    FileTreeEntryKind, FileTreeError, FileTreeModel, FileTreeRoot, SideViewPath, SideViewState,
};

use super::agent_files_roots::{AgentMissingRootView, AgentRootsSnapshot};
use super::explorer::{join_relative, persistent_path, read_directory};
use super::file_tree_actions::{FileTreeActionFacts, is_multi_selection};
use super::side_view::SideView;
use crate::i18n::Message;

mod keyboard;
mod menu;
#[cfg(all(test, feature = "gpui-test-support"))]
mod test_support;

/// 单根运行态：内置根与自定义根共用同一形态。
pub(super) struct AgentFilesRoot {
    pub(super) root_id: AgentRootId,
    pub(super) display_name: String,
    /// 持久分区身份路径；与文件树真实路径分离。
    pub(super) identity_path: String,
    pub(super) path: CanonicalPath,
    pub(super) tree: FileTreeModel,
    pub(super) expanded: bool,
    /// 根层展示过滤；只影响显示与读取调度，不是授权边界。
    pub(super) visibility: AgentRootVisibility,
    /// 菜单可用性快照；执行前仍由 AppRoot 重新判定授权。
    pub(super) capabilities: AgentRootCapabilities,
}

impl AgentFilesRoot {
    fn new(
        root_id: AgentRootId,
        display_name: String,
        identity_path: String,
        path: CanonicalPath,
        visibility: AgentRootVisibility,
        capabilities: AgentRootCapabilities,
    ) -> Self {
        Self {
            root_id,
            display_name,
            identity_path,
            path: path.clone(),
            tree: FileTreeModel::new(FileTreeRoot::Agent(root_id), path),
            expanded: true,
            visibility,
            capabilities,
        }
    }

    /// 持久分区身份；非 Unicode 路径不做有损编码，跳过持久化。
    fn identity(&self) -> Option<AgentRootIdentity> {
        AgentRootPath::new(self.identity_path.clone())
            .ok()
            .map(|path| AgentRootIdentity::new(self.root_id, path))
    }

    /// 根层第一个路径组件（顶层条目名）；根自身与其外路径返回 None。
    fn top_level_name<'a>(&self, path: &'a CanonicalPath) -> Option<&'a str> {
        let relative = path.as_path().strip_prefix(self.path.as_path()).ok()?;
        let component = relative.components().next()?;
        match component {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        }
    }

    /// 该路径的根层祖先是否可见；深层条目随其顶层目录一起隐藏。
    pub(super) fn path_visible(&self, path: &CanonicalPath) -> bool {
        if path == &self.path {
            return true;
        }
        self.top_level_name(path)
            .is_some_and(|name| self.visibility.allows_entry(name))
    }
}

/// 暂时缺失根的持久分区：只用于保存与重新出现时恢复。
struct RetainedRoot {
    expanded: bool,
    directories: Vec<SideViewPath>,
    identity: AgentRootIdentity,
}

/// 多根运行态；根列表变化时保留同身份根的展开快照。
/// 删除确认的逐项目标：打开确认面时捕获根名、真实路径与目录属性。
#[derive(Clone, Debug)]
pub(super) struct AgentDeleteTarget {
    pub(super) root_name: String,
    pub(super) path: CanonicalPath,
    pub(super) is_dir: bool,
}

pub(super) struct AgentFilesRuntime {
    pub(super) roots: Vec<AgentFilesRoot>,
    /// 「未发现」组条目；只展示，不读取、不监听。
    pub(super) missing: Vec<AgentMissingRootView>,
    pub(super) missing_expanded: bool,
    /// 运行期消失的存在根；重新出现时沿用展开与已读状态。
    dormant: BTreeMap<AgentRootIdentity, AgentFilesRoot>,
    /// 当前不存在的根分区；普通保存必须原样保留。
    retained: BTreeMap<AgentRootIdentity, RetainedRoot>,
    /// 指向暂时缺失根的当前行；存在根选中时清空。
    retained_current_row: Option<(AgentRootIdentity, Option<SideViewPath>)>,
    pub(super) scanning: bool,
    pub(super) scan_failed: bool,
    pub(super) roots_error: Option<crate::agent_root_service::AgentRootLoadError>,
    pending_reads: VecDeque<(AgentRootId, DirectoryReadRequest)>,
    pending_expanded: Vec<(AgentRootId, CanonicalPath)>,
    restoring_row: Option<(AgentRootIdentity, Option<SideViewPath>)>,
    restoring_scroll: Option<f64>,
    pub(super) selected: Option<CanonicalPath>,
    pub(super) multi_selection: BTreeSet<CanonicalPath>,
    /// 行内输入草稿；瞬态，不进入 ViewState。
    pub(super) inline_input: Option<AgentFilesInlineInput>,
    pub(super) notice: Option<crate::i18n::Message>,
    /// 根层显示过滤：只影响渲染与读取调度，不是授权边界。
    pub(super) filter: String,
    pub(super) filter_input: Option<gpui::Entity<gpui_component::input::InputState>>,
    _filter_change: Option<gpui::Subscription>,
    pub(super) scroll_handle: ScrollHandle,
    reading: bool,
    /// 因单目录上限截断的根集合；按根保持直到该根成功重读。
    truncated_roots: BTreeSet<AgentRootId>,
    /// 按根保持的目录读取失败；无关根成功回投不得清除。
    root_errors: BTreeMap<AgentRootId, AgentFilesError>,
    /// 用户动作产生的持久变更；恢复本身不写盘。
    dirty: bool,
    task: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentFilesError {
    RootUnavailable,
    DirectoryRead,
}

/// 菜单输入动作：新建文件/文件夹或重命名。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentFilesInputKind {
    NewFile,
    NewFolder,
    Rename,
}

/// 行内输入草稿：重命名目标行或新建目标目录；取消或销毁即丢弃。
pub(super) struct AgentFilesInlineInput {
    pub(super) kind: AgentFilesInputKind,
    pub(super) root_id: AgentRootId,
    pub(super) directory: CanonicalPath,
    pub(super) target: Option<CanonicalPath>,
    pub(super) input: gpui::Entity<InputState>,
    _enter: gpui::Subscription,
    /// 焦点丢失即取消草稿；点击其它焦点面等同取消。
    _blur: gpui::Subscription,
}

/// Agent 文件删除确认面：目标快照由打开确认面时捕获。
pub(super) struct AgentFilesDeleteConfirm {
    pub(super) targets: Vec<AgentDeleteTarget>,
    pub(super) focus_handle: gpui::FocusHandle,
}

/// 文件树动作上下文：菜单与键盘入口共用同一目标事实与策略输入。
pub(super) struct AgentFilesActionContext {
    pub(super) root_id: AgentRootId,
    pub(super) path: CanonicalPath,
    pub(super) kind: FileTreeEntryKind,
    pub(super) multi: bool,
    pub(super) targets: Vec<CanonicalPath>,
    pub(super) directory: Option<CanonicalPath>,
    pub(super) write_allowed: bool,
    pub(super) terminal_allowed: bool,
    pub(super) facts: FileTreeActionFacts,
}

/// Agent 树触发的跨域意图；只承载已解析的树行事实，由 AppRoot 统一执行。
#[derive(Clone, Debug)]
pub(super) enum AgentFilesIntent {
    CreateFile {
        root_id: AgentRootId,
        directory: CanonicalPath,
        name: String,
    },
    CreateFolder {
        root_id: AgentRootId,
        directory: CanonicalPath,
        name: String,
    },
    Rename {
        root_id: AgentRootId,
        from: CanonicalPath,
        to: CanonicalPath,
    },
    Delete {
        items: Vec<(AgentRootId, CanonicalPath)>,
    },
    Paste {
        root_id: AgentRootId,
        directory: CanonicalPath,
    },
    OpenTerminal {
        root_id: AgentRootId,
        cwd: CanonicalPath,
    },
}

impl AgentFilesRuntime {
    pub(super) fn new(restored: Option<&AgentFilesState>) -> Self {
        let mut runtime = Self {
            roots: Vec::new(),
            missing: Vec::new(),
            missing_expanded: false,
            dormant: BTreeMap::new(),
            retained: BTreeMap::new(),
            retained_current_row: None,
            scanning: false,
            scan_failed: false,
            roots_error: None,
            pending_reads: VecDeque::new(),
            pending_expanded: Vec::new(),
            restoring_row: None,
            restoring_scroll: None,
            selected: None,
            multi_selection: BTreeSet::new(),
            inline_input: None,
            notice: None,
            filter: String::new(),
            filter_input: None,
            _filter_change: None,
            scroll_handle: ScrollHandle::new(),
            reading: false,
            truncated_roots: BTreeSet::new(),
            root_errors: BTreeMap::new(),
            dirty: false,
            task: None,
        };
        if let Some(restored) = restored {
            for (identity, expanded, directories) in restored.partitions() {
                runtime.retained.insert(
                    identity.clone(),
                    RetainedRoot {
                        expanded,
                        directories: directories.to_vec(),
                        identity,
                    },
                );
            }
            runtime.retained_current_row = restored
                .current_row()
                .map(|(identity, path)| (identity, path.cloned()));
            runtime.restoring_row = runtime.retained_current_row.clone();
            runtime.restoring_scroll = Some(restored.scroll());
        }
        runtime
    }

    /// 用最新快照同步模型：存在根重排、缺失根进组，运行期消失根进入休眠。
    pub(super) fn set_roots(&mut self, snapshot: AgentRootsSnapshot) {
        let mut previous = std::mem::take(&mut self.roots)
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>();
        let missing_identities = snapshot
            .missing
            .iter()
            .filter_map(|root| Some((root.root_id?, root.expected_path.clone()?)))
            .collect::<BTreeSet<_>>();
        for view in snapshot.existing {
            let identity = AgentRootPath::new(view.identity_path.clone())
                .ok()
                .map(|path| AgentRootIdentity::new(view.root_id, path));
            let reusable = identity.as_ref().and_then(|identity| {
                previous.iter().position(|root| {
                    root.as_ref().is_some_and(|root| {
                        root.identity().as_ref() == Some(identity) && root.path == view.path
                    })
                })
            });
            if let Some(index) = reusable
                && let Some(mut root) = previous[index].take()
            {
                root.display_name = view.display_name;
                root.visibility = view.visibility;
                root.capabilities = view.capabilities;
                root.path = view.path;
                self.roots.push(root);
                continue;
            }
            let Some(identity) = identity else {
                continue;
            };
            let mut root = if let Some(mut root) = self.dormant.remove(&identity) {
                if root.path == view.path {
                    root.display_name = view.display_name;
                    root.visibility = view.visibility;
                    root.capabilities = view.capabilities;
                    root
                } else {
                    // 同身份但真实路径改指：旧树根失效，按新路径重建并清理旧状态。
                    self.discard_root_path_state(&root.path);
                    self.retained.remove(&identity);
                    self.dirty = true;
                    AgentFilesRoot::new(
                        view.root_id,
                        view.display_name,
                        view.identity_path,
                        view.path,
                        view.visibility,
                        view.capabilities,
                    )
                }
            } else {
                AgentFilesRoot::new(
                    view.root_id,
                    view.display_name,
                    view.identity_path,
                    view.path,
                    view.visibility,
                    view.capabilities,
                )
            };
            // 新出现或重新出现的根才消费分区；已经存在的根不覆盖用户当前展开。
            if let Some(retained) = self.retained.remove(&identity) {
                root.expanded = retained.expanded;
                for relative in retained.directories {
                    if let Some(path) = join_relative(&root.path, relative.as_str()) {
                        self.pending_expanded.push((view.root_id, path));
                    }
                }
            }
            if self
                .retained_current_row
                .as_ref()
                .is_some_and(|(row_identity, _)| row_identity == &identity)
            {
                self.restoring_row = self.retained_current_row.take();
            }
            self.roots.push(root);
        }
        // 仍被配置声明但当前不存在的根进入休眠，保留展开与已读树。
        for root in previous.into_iter().flatten() {
            let Some(identity) = root.identity() else {
                continue;
            };
            if !missing_identities
                .contains(&(identity.root_id(), identity.path().as_str().to_owned()))
            {
                // 被新路径或新根取代的旧运行根：清理旧真实路径上的选中与多选。
                self.discard_root_path_state(&root.path);
                continue;
            }
            if let Some((row_identity, path)) = self.current_row()
                && row_identity == identity
                && self.retained_current_row.is_none()
            {
                self.retained_current_row = Some((row_identity, path));
            }
            if self
                .selected
                .as_ref()
                .is_some_and(|path| path.as_path().starts_with(root.path.as_path()))
            {
                self.selected = None;
            }
            self.multi_selection
                .retain(|path| !path.as_path().starts_with(root.path.as_path()));
            let directories = root
                .tree
                .expanded_paths()
                .into_iter()
                .filter_map(|path| persistent_path(&root.path, &path))
                .collect::<Vec<_>>();
            self.retained.insert(
                identity.clone(),
                RetainedRoot {
                    expanded: root.expanded,
                    directories,
                    identity: identity.clone(),
                },
            );
            self.dormant.insert(identity, root);
        }
        self.missing = snapshot.missing;
        self.roots_error = snapshot.error;
        self.prune_pending_queues();
    }

    /// 清理不再归属指定根路径的选中、多选与待执行队列。
    fn discard_root_path_state(&mut self, root_path: &CanonicalPath) {
        if self
            .selected
            .as_ref()
            .is_some_and(|path| path.as_path().starts_with(root_path.as_path()))
        {
            self.selected = None;
            self.dirty = true;
        }
        let before = self.multi_selection.len();
        self.multi_selection
            .retain(|path| !path.as_path().starts_with(root_path.as_path()));
        if self.multi_selection.len() != before {
            self.reconcile_selection();
        }
        self.pending_reads
            .retain(|(_, request)| !request.directory.as_path().starts_with(root_path.as_path()));
        self.pending_expanded
            .retain(|(_, path)| !path.as_path().starts_with(root_path.as_path()));
    }

    /// 裁剪不再满足「根展开且匹配过滤」的读取与恢复队列；被裁读取复位节点状态。
    fn prune_pending_queues(&mut self) {
        let pending_reads = std::mem::take(&mut self.pending_reads);
        for (root_id, request) in pending_reads {
            let eligible = self.roots.iter().any(|root| {
                root.root_id == root_id
                    && root.expanded
                    && self.matches_root(root)
                    && root.path_visible(&request.directory)
            });
            if eligible {
                self.pending_reads.push_back((root_id, request));
            } else if let Some(root) = self.roots.iter_mut().find(|root| root.root_id == root_id) {
                let _ = root.tree.cancel_request(&request);
            }
        }
        let pending_expanded = std::mem::take(&mut self.pending_expanded);
        self.pending_expanded = pending_expanded
            .into_iter()
            .filter(|(root_id, path)| {
                self.roots.iter().any(|root| {
                    root.root_id == *root_id
                        && root.expanded
                        && self.matches_root(root)
                        && root.path_visible(path)
                })
            })
            .collect();
    }

    /// 当前运行态声明过的根身份：存在根、休眠根与保留分区。
    fn configured_identities(&self) -> BTreeSet<(AgentRootId, String)> {
        let roots = self
            .roots
            .iter()
            .chain(self.dormant.values())
            .filter_map(|root| {
                let identity = root.identity()?;
                Some((identity.root_id(), identity.path().as_str().to_owned()))
            });
        let retained = self
            .retained
            .keys()
            .map(|identity| (identity.root_id(), identity.path().as_str().to_owned()));
        roots.chain(retained).collect()
    }

    /// 最深匹配根：嵌套自定义根共用路径时归属更具体的根模型。
    fn root_for_path(&self, path: &CanonicalPath) -> Option<&AgentFilesRoot> {
        self.root_index_for_path(path)
            .and_then(|index| self.roots.get(index))
    }

    fn root_index_for_path(&self, path: &CanonicalPath) -> Option<usize> {
        self.roots
            .iter()
            .enumerate()
            .filter(|(_, root)| path.as_path().starts_with(root.path.as_path()))
            .min_by_key(|(index, root)| {
                (
                    std::cmp::Reverse(root.path.as_path().components().count()),
                    *index,
                )
            })
            .map(|(index, _)| index)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn selected(&self) -> Option<&CanonicalPath> {
        self.selected.as_ref()
    }

    pub(super) fn has_error(&self) -> bool {
        !self.root_errors.is_empty()
    }

    pub(super) fn truncated(&self) -> bool {
        !self.truncated_roots.is_empty()
    }

    pub(super) fn root_has_error(&self, root_id: AgentRootId) -> bool {
        self.root_errors.contains_key(&root_id)
    }

    pub(super) fn expanded(&self, root_id: AgentRootId) -> bool {
        self.roots
            .iter()
            .find(|root| root.root_id == root_id)
            .is_some_and(|root| root.expanded)
    }

    pub(super) fn current_row(&self) -> Option<(AgentRootIdentity, Option<SideViewPath>)> {
        let path = self.selected.as_ref()?;
        let root = self.root_for_path(path)?;
        Some((root.identity()?, persistent_path(&root.path, path)))
    }

    /// 只匹配存在根显示名（大小写不敏感）；空过滤显示全部根。
    pub(super) fn matches_root(&self, root: &AgentFilesRoot) -> bool {
        let filter = self.filter.trim().to_lowercase();
        filter.is_empty() || root.display_name.to_lowercase().contains(&filter)
    }

    /// 路径归属当前根：嵌套根更深匹配时祖先根不再重复拥有该路径。
    pub(super) fn root_owns_path(&self, root_index: usize, path: &CanonicalPath) -> bool {
        self.root_index_for_path(path) == Some(root_index)
    }

    /// 渲染与键盘共用的可见行顺序：根顺序 × 展开条目顺序。
    pub(super) fn visible_paths(&self) -> Vec<CanonicalPath> {
        let mut paths = Vec::new();
        for (index, root) in self.roots.iter().enumerate() {
            if !self.matches_root(root) || !root.expanded || !self.root_owns_path(index, &root.path)
            {
                continue;
            }
            for row in root.tree.visible_rows() {
                if root.path_visible(&row.path) && self.root_owns_path(index, &row.path) {
                    paths.push(row.path);
                }
            }
        }
        paths
    }

    /// 可见行变化后裁剪多选集合并让当前行始终属于集合。
    pub(super) fn reconcile_selection(&mut self) {
        if self.multi_selection.is_empty() {
            return;
        }
        let visible = self.visible_paths();
        let visible_set = visible.iter().cloned().collect::<BTreeSet<_>>();
        self.multi_selection
            .retain(|path| visible_set.contains(path));
        if self.multi_selection.is_empty() {
            return;
        }
        let current_member = self
            .selected
            .as_ref()
            .is_some_and(|selected| self.multi_selection.contains(selected));
        if !current_member
            && let Some(next) = visible
                .into_iter()
                .find(|path| self.multi_selection.contains(path))
        {
            self.selected = Some(next);
            self.retained_current_row = None;
            self.dirty = true;
        }
    }

    /// 「未发现」组当前是否有可展示条目；过滤时只保留命中项。
    pub(super) fn missing_group_visible(&self) -> bool {
        self.missing.iter().any(|root| self.missing_matches(root))
    }

    /// 非空过滤命中缺失组时自动展开；不改写瞬态展开状态。
    pub(super) fn missing_group_expanded_for_render(&self) -> bool {
        !self.filter.trim().is_empty() && self.missing_group_visible() || self.missing_expanded
    }

    pub(super) fn missing_roots(&self) -> impl Iterator<Item = &AgentMissingRootView> {
        self.missing
            .iter()
            .filter(|root| self.missing_matches(root))
    }

    fn missing_matches(&self, root: &AgentMissingRootView) -> bool {
        let filter = self.filter.trim().to_lowercase();
        if filter.is_empty() {
            return true;
        }
        root.display_name.to_lowercase().contains(&filter)
    }

    pub(super) fn toggle_missing_group(&mut self) {
        self.missing_expanded = !self.missing_expanded;
    }

    pub(super) fn set_scanning(&mut self, scanning: bool) {
        self.scanning = scanning;
    }

    pub(super) fn finish_scan(&mut self, failed: bool) {
        self.scanning = false;
        self.scan_failed = failed;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn scan_failed(&self) -> bool {
        self.scan_failed
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn roots_error(&self) -> Option<crate::agent_root_service::AgentRootLoadError> {
        self.roots_error
    }

    pub(super) fn set_filter(&mut self, filter: &str) {
        self.filter.clear();
        self.filter.push_str(filter);
    }

    /// 当前显示根的显示名，调试与测试共用。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn visible_root_names(&self) -> Vec<String> {
        self.roots
            .iter()
            .filter(|root| self.matches_root(root))
            .map(|root| root.display_name.clone())
            .collect()
    }

    /// 撤销单根：移除模型、休眠树、在途请求与全部身份的分区。
    pub(super) fn remove_root(&mut self, root_id: AgentRootId) {
        self.roots.retain(|root| root.root_id != root_id);
        self.dormant
            .retain(|identity, _| identity.root_id() != root_id);
        self.retained
            .retain(|identity, _| identity.root_id() != root_id);
        if self
            .retained_current_row
            .as_ref()
            .is_some_and(|(identity, _)| identity.root_id() == root_id)
        {
            self.retained_current_row = None;
        }
        self.missing.retain(|root| root.root_id != Some(root_id));
        self.pending_reads
            .retain(|(pending_root, _)| *pending_root != root_id);
        self.pending_expanded
            .retain(|(pending_root, _)| *pending_root != root_id);
        self.root_errors.remove(&root_id);
        self.truncated_roots.remove(&root_id);
        if self
            .selected
            .as_ref()
            .is_some_and(|path| self.root_for_path(path).is_none())
        {
            self.selected = None;
        }
        self.inline_input = None;
        self.reconcile_selection();
        self.dirty = true;
    }

    pub(super) fn root_for_id(&self, root_id: AgentRootId) -> Option<&AgentFilesRoot> {
        self.roots.iter().find(|root| root.root_id == root_id)
    }

    /// 展示配置变化后裁剪隐藏项的展开、待展开、选中与多选；
    /// 只调整显示与读取调度，不改变任何授权来源。
    pub(super) fn prune_hidden(&mut self) {
        let mut collapsed_any = false;
        for root in &mut self.roots {
            let mut expanded = root
                .tree
                .expanded_paths()
                .into_iter()
                .filter(|path| !root.path_visible(path))
                .collect::<Vec<_>>();
            // 先收合最浅层，后代随祖先一并消失。
            expanded.sort_by_key(|path| path.as_path().components().count());
            for path in expanded {
                if root.tree.collapse(&path).is_ok() {
                    collapsed_any = true;
                }
            }
        }
        let pending = std::mem::take(&mut self.pending_expanded);
        let retained = pending
            .into_iter()
            .filter(|(root_id, path)| {
                self.root_for_id(*root_id)
                    .is_some_and(|root| root.path_visible(path))
            })
            .collect();
        self.pending_expanded = retained;
        if self.selected.as_ref().is_some_and(|path| {
            self.root_for_path(path)
                .is_none_or(|root| !root.path_visible(path))
        }) {
            self.selected = None;
            collapsed_any = true;
        }
        let selection = std::mem::take(&mut self.multi_selection);
        let retained = selection
            .into_iter()
            .filter(|path| {
                self.root_for_path(path)
                    .is_some_and(|root| root.path_visible(path))
            })
            .collect();
        self.multi_selection = retained;
        self.reconcile_selection();
        if collapsed_any {
            self.dirty = true;
        }
        self.prune_pending_queues();
        if self.inline_input.as_ref().is_some_and(|input| {
            self.root_for_id(input.root_id)
                .is_none_or(|root| !root.path_visible(&input.directory))
        }) {
            self.inline_input = None;
        }
    }

    pub(super) fn set_notice(&mut self, notice: Option<crate::i18n::Message>) {
        self.notice = notice;
    }

    /// 操作目标：多选态使用整个多选集，单选态只用目标行。
    pub(super) fn action_targets(&self, target: &CanonicalPath) -> Vec<CanonicalPath> {
        if is_multi_selection(&self.multi_selection) {
            let mut targets = self.multi_selection.iter().cloned().collect::<Vec<_>>();
            targets.sort();
            targets
        } else {
            vec![target.clone()]
        }
    }

    pub(super) fn toggle_root(&mut self, root_id: AgentRootId) {
        if let Some(root) = self.roots.iter_mut().find(|root| root.root_id == root_id) {
            root.expanded = !root.expanded;
            self.dirty = true;
        }
        self.reconcile_selection();
        self.prune_pending_queues();
    }

    /// Ctrl 点击：切换多选并把当前行同步为集合成员；隐藏项不可进入选择集。
    pub(super) fn toggle_multi_selection(&mut self, path: &CanonicalPath) {
        let Some(index) = self.root_index_for_path(path) else {
            return;
        };
        if !self.roots[index].path_visible(path) {
            return;
        }
        let removed = self.multi_selection.remove(path);
        if !removed {
            self.multi_selection.insert(path.clone());
        }
        self.selected = if !removed || self.multi_selection.is_empty() {
            Some(path.clone())
        } else {
            self.visible_paths()
                .into_iter()
                .find(|candidate| self.multi_selection.contains(candidate))
                .or_else(|| self.multi_selection.iter().next().cloned())
                .or_else(|| Some(path.clone()))
        };
        self.retained_current_row = None;
        self.dirty = true;
    }

    /// 行点击：目录切换展开，文件只选中。隐藏路径不响应。
    pub(super) fn activate_path(&mut self, path: &CanonicalPath) {
        let Some(index) = self.root_index_for_path(path) else {
            return;
        };
        if !self.roots[index].path_visible(path) {
            return;
        }
        let Some(kind) = self.roots[index].tree.kind_of(path) else {
            return;
        };
        if kind.is_directory() && path == &self.roots[index].path {
            // 根节点展开态恒真；根折叠只经 root.expanded 单源。
            let root_id = self.roots[index].root_id;
            self.toggle_root(root_id);
            return;
        }
        self.selected = Some(path.clone());
        self.multi_selection.clear();
        self.retained_current_row = None;
        self.dirty = true;
        if !kind.is_directory() {
            return;
        }
        let root_id = self.roots[index].root_id;
        match self.roots[index].tree.directory_status(path) {
            DirectoryStatus::Loaded | DirectoryStatus::Loading => {
                let _ = self.roots[index].tree.collapse(path);
            }
            _ => {
                if let Ok(Some(request)) = self.roots[index].tree.expand(path) {
                    self.pending_reads.push_back((root_id, request));
                }
            }
        }
    }

    fn scroll_offset(&self) -> f64 {
        (-self.scroll_handle.offset().y.as_f32() as f64).max(0.0)
    }

    fn checkpoint_state(&self) -> Option<AgentFilesState> {
        let scroll = self.scroll_offset();
        let scroll_changed = self
            .restoring_scroll
            .map(|restored| (restored - scroll).abs() > 0.5)
            .unwrap_or(scroll > 0.0);
        if !self.dirty && !scroll_changed {
            return None;
        }
        let mut state = AgentFilesState::default();
        for root in &self.roots {
            let Some(identity) = root.identity() else {
                continue;
            };
            let directories = root
                .tree
                .expanded_paths()
                .into_iter()
                .filter_map(|path| persistent_path(&root.path, &path))
                .collect();
            state.set_root(&identity, root.expanded, directories);
        }
        // 暂时缺失根的分区原样保留，普通保存不得删除。
        for retained in self.retained.values() {
            state.set_root(
                &retained.identity,
                retained.expanded,
                retained.directories.clone(),
            );
        }
        if let Some((identity, path)) = self.current_row() {
            state.set_current_row(&identity, path);
        } else if let Some((identity, path)) = &self.retained_current_row {
            state.set_current_row(identity, path.clone());
        }
        state.set_scroll(scroll);
        Some(state)
    }
}

impl SideView {
    pub(super) fn ensure_agent_files(&mut self) {
        if self.agent_files.is_some() {
            return;
        }
        let restored = match &self.state {
            SideViewState::AgentFiles(state) => Some(state.clone()),
            _ => None,
        };
        self.agent_files = Some(AgentFilesRuntime::new(restored.as_ref()));
    }

    pub(super) fn agent_files_set_roots(&mut self, snapshot: AgentRootsSnapshot) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        runtime.set_roots(snapshot);
    }

    /// 扫描进行中状态；合并请求保持禁用。
    pub(super) fn agent_files_set_scanning(&mut self, scanning: bool, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.set_scanning(scanning);
        }
        cx.notify();
    }

    /// 扫描完成：手动失败显示封闭提示，成功清除旧失败。
    pub(super) fn agent_files_finish_scan(&mut self, failed: bool, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.finish_scan(failed);
            if !failed {
                runtime.scan_failed = false;
            }
        }
        cx.notify();
    }

    /// 「未发现」组展开切换；瞬态，不进入持久 DTO。
    pub(super) fn agent_files_toggle_missing(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.toggle_missing_group();
        }
        cx.notify();
    }

    /// 手动重扫：与自动请求共用 AppRoot 单任务闸门。
    pub(super) fn agent_files_rescan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(root) = self.root_handle.clone() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = root.update(cx, |root, cx| {
                root.start_agent_roots_scan(true, cx);
            });
        });
    }

    /// 根批次请求统一入队并启动串行读取。
    pub(super) fn agent_files_begin(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files {
            for index in 0..runtime.roots.len() {
                if !runtime.roots[index].expanded || !runtime.matches_root(&runtime.roots[index]) {
                    continue;
                }
                let root_id = runtime.roots[index].root_id;
                let mut paths = vec![runtime.roots[index].path.clone()];
                paths.extend(runtime.roots[index].tree.expanded_paths());
                let mut requests = Vec::new();
                for path in paths {
                    if let Some(request) = runtime.roots[index].tree.request_directory(&path) {
                        requests.push((root_id, request));
                    }
                }
                runtime.pending_reads.extend(requests);
            }
        }
        self.start_agent_files_reads(cx);
    }

    /// 单任务串行读取；任务句柄归本实体，关闭即取消。
    fn start_agent_files_reads(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        if runtime.reading {
            return;
        }
        let (root_id, request) = loop {
            let Some((root_id, request)) = runtime.pending_reads.pop_front() else {
                return;
            };
            let eligible = runtime.roots.iter().any(|root| {
                root.root_id == root_id
                    && root.expanded
                    && runtime.matches_root(root)
                    && root.path_visible(&request.directory)
            });
            if eligible {
                break (root_id, request);
            }
        };
        runtime.reading = true;
        let directory = request.directory.clone();
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let result = executor
                .spawn(async move { read_directory(&directory) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.agent_files_apply_read(root_id, &request, result);
                view.agent_files_restore_pending();
                view.agent_files_apply_restored_scroll();
                if let Some(runtime) = &mut view.agent_files {
                    runtime.reading = false;
                }
                view.start_agent_files_reads(cx);
                cx.notify();
            });
        });
        if let Some(runtime) = &mut self.agent_files {
            runtime.task = Some(task);
        }
    }

    fn agent_files_apply_read(
        &mut self,
        root_id: AgentRootId,
        request: &DirectoryReadRequest,
        result: io::Result<super::explorer::DirectoryReadOutcome>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let eligible = runtime.roots.iter().any(|root| {
            root.root_id == root_id
                && root.expanded
                && runtime.matches_root(root)
                && root.path_visible(&request.directory)
        });
        if !eligible {
            // 过滤/折叠后到达的回执丢弃并复位节点，避免把隐藏读取写入状态。
            if let Some(root) = runtime
                .roots
                .iter_mut()
                .find(|root| root.root_id == root_id)
            {
                let _ = root.tree.cancel_request(request);
            }
            return;
        }
        let Some(root) = runtime
            .roots
            .iter_mut()
            .find(|root| root.root_id == root_id)
        else {
            return;
        };
        let is_root = request.directory == root.path;
        match result {
            Ok(outcome) if outcome.cycle => {
                let _ = root.tree.mark_cycle(request);
            }
            Ok(outcome) => {
                match root
                    .tree
                    .apply_batch(request, outcome.entries, true, outcome.unreadable)
                {
                    Ok(_) => {
                        runtime.root_errors.remove(&root_id);
                        if outcome.truncated {
                            runtime.truncated_roots.insert(root_id);
                        } else {
                            runtime.truncated_roots.remove(&root_id);
                        }
                    }
                    Err(FileTreeError::StaleRoot | FileTreeError::StaleRead) => {}
                    Err(_) => {
                        runtime
                            .root_errors
                            .insert(root_id, AgentFilesError::DirectoryRead);
                    }
                }
            }
            Err(_) => {
                if root.tree.fail_directory(request).is_ok() {
                    runtime.root_errors.insert(
                        root_id,
                        if is_root {
                            AgentFilesError::RootUnavailable
                        } else {
                            AgentFilesError::DirectoryRead
                        },
                    );
                }
            }
        }
        runtime.reconcile_selection();
    }

    /// 级联恢复待展开目录与当前行；不可达路径保持待定直到父批次回投。
    fn agent_files_restore_pending(&mut self) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let pending = std::mem::take(&mut runtime.pending_expanded);
        for (root_id, path) in pending {
            let Some(index) = runtime
                .roots
                .iter()
                .position(|root| root.root_id == root_id)
            else {
                continue;
            };
            let Some(kind) = runtime.roots[index].tree.kind_of(&path) else {
                // 尚未读到的路径继续等待父批次。
                runtime.pending_expanded.push((root_id, path));
                continue;
            };
            if !kind.is_directory()
                || !runtime.roots[index].expanded
                || !runtime.matches_root(&runtime.roots[index])
                || runtime.roots[index].tree.is_expanded(&path)
                || !runtime.roots[index].path_visible(&path)
            {
                continue;
            }
            if let Ok(Some(request)) = runtime.roots[index].tree.expand(&path) {
                runtime.pending_reads.push_back((root_id, request));
            }
        }
        let Some((identity, path)) = runtime.restoring_row.clone() else {
            return;
        };
        let Some(index) = runtime
            .roots
            .iter()
            .position(|root| root.identity() == Some(identity.clone()))
        else {
            runtime.restoring_row = None;
            return;
        };
        let Some(relative) = path else {
            runtime.restoring_row = None;
            return;
        };
        let Some(absolute) = join_relative(&runtime.roots[index].path, relative.as_str()) else {
            runtime.restoring_row = None;
            return;
        };
        if runtime.roots[index].tree.kind_of(&absolute).is_some()
            && runtime.roots[index].path_visible(&absolute)
        {
            // 用户已有非空多选时不得让迟到恢复行覆盖当前行。
            if runtime.multi_selection.is_empty() {
                runtime.selected = Some(absolute);
            }
            runtime.restoring_row = None;
            runtime.reconcile_selection();
        } else if runtime.roots[index].tree.kind_of(&absolute).is_some() {
            // 隐藏或失效路径不恢复当前行。
            runtime.restoring_row = None;
        }
    }

    /// 全部展开根的根批次就绪后才应用恢复滚动，避免被空内容夹紧。
    fn agent_files_apply_restored_scroll(&mut self) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let all_loaded = runtime
            .roots
            .iter()
            .filter(|root| root.expanded)
            .all(|root| root.tree.directory_status(&root.path) == DirectoryStatus::Loaded);
        if !all_loaded {
            return;
        }
        if let Some(scroll) = runtime.restoring_scroll.take()
            && scroll > 0.0
        {
            runtime
                .scroll_handle
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-(scroll as f32))));
        }
    }

    pub(super) fn agent_files_toggle_root(
        &mut self,
        root_id: AgentRootId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        runtime.toggle_root(root_id);
        runtime.inline_input = None;
        // 根展开后重排全部可见展开目录；已加载目录不重复请求。
        self.agent_files_begin(cx);
        cx.notify();
    }

    /// 双击文件前收敛多选：打开动作只作用于被双击行。
    pub(super) fn agent_files_double_click_at(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.multi_selection.clear();
            runtime.selected = Some(path.clone());
            runtime.retained_current_row = None;
            runtime.dirty = true;
        }
        self.agent_files_open_at(path, window, cx);
    }

    pub(super) fn agent_files_toggle_multi(
        &mut self,
        path: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.toggle_multi_selection(path);
        }
        cx.notify();
    }

    fn agent_files_operations_busy(&self, cx: &gpui::App) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_operations_busy())
    }

    /// 具体路径的真实能力（含嵌套根并集与历史目录只读）；无注册表时回退根投影。
    fn agent_files_path_capabilities(
        &self,
        root_id: AgentRootId,
        path: &CanonicalPath,
        cx: &gpui::App,
    ) -> AgentRootCapabilities {
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return self
                .agent_files
                .as_ref()
                .and_then(|runtime| runtime.root_for_id(root_id))
                .map_or(AgentRootCapabilities::READ_ONLY, |root| root.capabilities);
        };
        let root = root.read(cx);
        root.agent_files_capabilities_at(path)
            .or_else(|| {
                self.agent_files
                    .as_ref()
                    .and_then(|runtime| runtime.root_for_id(root_id))
                    .map(|root| root.capabilities)
            })
            .unwrap_or(AgentRootCapabilities::READ_ONLY)
    }

    fn agent_files_clipboard_ready(&self, cx: &gpui::App) -> bool {
        self.root_handle
            .as_ref()
            .and_then(|root| root.upgrade())
            .is_some_and(|root| root.read(cx).file_clipboard.is_some())
    }

    /// 当前选中行的策略输入；右键菜单可指定根身份。
    fn agent_files_action_context_from(
        &self,
        root_id: Option<AgentRootId>,
        path: Option<CanonicalPath>,
        cx: &gpui::App,
    ) -> Option<AgentFilesActionContext> {
        let runtime = self.agent_files.as_ref()?;
        let path = path.or_else(|| runtime.selected.clone())?;
        let root = match root_id {
            Some(root_id) => runtime.root_for_id(root_id)?,
            None => runtime.root_for_path(&path)?,
        };
        let kind = root.tree.kind_of(&path)?;
        let root_id = root.root_id;
        let capabilities = self.agent_files_path_capabilities(root_id, &path, cx);
        let write_allowed = capabilities.allows_write();
        let terminal_allowed = capabilities.allows_terminal();
        let is_root = path == root.path;
        let multi = is_multi_selection(&runtime.multi_selection);
        let targets = runtime.action_targets(&path);
        let directory = if kind.is_directory() {
            Some(path.clone())
        } else {
            path.as_path()
                .parent()
                .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
        };
        let facts = FileTreeActionFacts {
            kind,
            is_root,
            multi,
            directory_available: directory.is_some(),
            targets_empty: targets.is_empty(),
            clipboard_ready: self.agent_files_clipboard_ready(cx),
            busy: self.agent_files_operations_busy(cx),
        };
        Some(AgentFilesActionContext {
            root_id,
            path,
            kind,
            multi,
            targets,
            directory,
            write_allowed,
            terminal_allowed,
            facts,
        })
    }

    pub(super) fn agent_files_action_context(
        &self,
        cx: &gpui::App,
    ) -> Option<AgentFilesActionContext> {
        self.agent_files_action_context_from(None, None, cx)
    }

    pub(super) fn agent_files_action_context_for(
        &self,
        root_id: AgentRootId,
        path: CanonicalPath,
        cx: &gpui::App,
    ) -> Option<AgentFilesActionContext> {
        self.agent_files_action_context_from(Some(root_id), Some(path), cx)
    }

    /// 新建/重命名进入行内输入态；草稿输入实体只在运行期存活。
    pub(super) fn agent_files_begin_inline_input(
        &mut self,
        kind: AgentFilesInputKind,
        root_id: AgentRootId,
        directory: CanonicalPath,
        target: Option<CanonicalPath>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let write_path = target.as_ref().unwrap_or(&directory);
        let permitted = self.agent_files.as_ref().is_some_and(|runtime| {
            runtime.root_for_id(root_id).is_some_and(|root| {
                root.capabilities.allows_write()
                    && root.path_visible(&directory)
                    && runtime.matches_root(root)
                    && target.as_ref() != Some(&root.path)
                    && !(kind != AgentFilesInputKind::Rename && directory == root.path)
            })
        });
        if !permitted
            || !self
                .agent_files_path_capabilities(root_id, write_path, cx)
                .allows_write()
        {
            return;
        }
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let Some(index) = runtime
            .roots
            .iter()
            .position(|root| root.root_id == root_id)
        else {
            return;
        };
        if kind != AgentFilesInputKind::Rename && !runtime.roots[index].tree.is_expanded(&directory)
        {
            let expanded = runtime.roots[index].tree.expand(&directory).ok().flatten();
            if let Some(request) = expanded {
                runtime.pending_reads.push_back((root_id, request));
            }
            self.start_agent_files_reads(cx);
        }
        let initial = target
            .as_ref()
            .and_then(|path| path.as_path().file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(initial, window, cx);
            state
        });
        let enter = cx.subscribe_in(&input, window, |view, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                cx.stop_propagation();
                view.agent_files_commit_input(window, cx);
            }
        });
        let focus = input.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, |view, _, cx| {
            view.agent_files_cancel_inline_input(cx);
        });
        if let Some(runtime) = &mut self.agent_files {
            runtime.inline_input = Some(AgentFilesInlineInput {
                kind,
                root_id,
                directory,
                target,
                _blur: blur,
                _enter: enter,
                input,
            });
        }
        focus.focus(window, cx);
        cx.notify();
    }

    /// 显式提交输入：空名、路径分隔符或未改变一律不产生意图。
    pub(super) fn agent_files_commit_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let Some(input) = runtime.inline_input.as_ref() else {
            return;
        };
        let name = input.input.read(cx).value().trim().to_owned();
        if crate::platform::file_operations::validate_entry_name(&name).is_err() {
            runtime.set_notice(Some(crate::i18n::Message::SidebarAgentInvalidName));
            cx.notify();
            return;
        }
        let Some(input) = runtime.inline_input.take() else {
            return;
        };
        let target = match CanonicalPath::new(input.directory.as_path().join(&name)) {
            Ok(target) => target,
            Err(_) => {
                runtime.set_notice(Some(crate::i18n::Message::SidebarAgentInvalidName));
                runtime.inline_input = Some(input);
                cx.notify();
                return;
            }
        };
        let intent = match input.kind {
            AgentFilesInputKind::NewFile => AgentFilesIntent::CreateFile {
                root_id: input.root_id,
                directory: input.directory.clone(),
                name,
            },
            AgentFilesInputKind::NewFolder => AgentFilesIntent::CreateFolder {
                root_id: input.root_id,
                directory: input.directory.clone(),
                name,
            },
            AgentFilesInputKind::Rename => {
                if input.target.as_ref() == Some(&target) {
                    cx.notify();
                    return;
                }
                AgentFilesIntent::Rename {
                    root_id: input.root_id,
                    from: input.target.clone().unwrap_or_else(|| target.clone()),
                    to: target,
                }
            }
        };
        runtime.set_notice(None);
        self.agent_files_dispatch(intent, window, cx);
        cx.notify();
    }

    pub(super) fn agent_files_cancel_inline_input(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files
            && runtime.inline_input.take().is_some()
        {
            cx.notify();
        }
    }

    /// 删除入口：目标集合交给 AppRoot 的唯一确认面。
    pub(super) fn agent_files_request_delete(
        &mut self,
        targets: Vec<CanonicalPath>,
        cx: &mut Context<'_, Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let Some(runtime) = &self.agent_files else {
            return;
        };
        let entries = targets
            .into_iter()
            .filter_map(|path| {
                let root = runtime.root_for_path(&path)?;
                let is_dir = root
                    .tree
                    .kind_of(&path)
                    .is_some_and(|kind| kind.is_directory());
                Some(AgentDeleteTarget {
                    root_name: root.display_name.clone(),
                    path,
                    is_dir,
                })
            })
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return;
        }
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        root.update(cx, |root, cx| root.request_agent_files_delete(entries, cx));
    }

    /// 确认后把目标快照还原为当前根身份；根已消失的目标直接丢弃。
    pub(super) fn agent_files_delete_items(
        &self,
        targets: &[AgentDeleteTarget],
    ) -> Vec<(AgentRootId, CanonicalPath)> {
        let Some(runtime) = &self.agent_files else {
            return Vec::new();
        };
        targets
            .iter()
            .filter_map(|target| {
                let root = runtime.root_for_path(&target.path)?;
                Some((root.root_id, target.path.clone()))
            })
            .collect()
    }

    /// 复制/剪切只登记应用会话剪贴板；执行时由粘贴链逐项重检授权。
    pub(super) fn agent_files_copy_targets(
        &mut self,
        targets: Vec<CanonicalPath>,
        cut: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        let mut items = Vec::new();
        for path in targets {
            let Some(root) = runtime.root_for_path(&path) else {
                continue;
            };
            let source_root = root.root_id;
            let Some(kind) = root.tree.kind_of(&path) else {
                continue;
            };
            // 多选可跨根，但每项保留自己的根身份；跨根剪切由剪贴板纯转换拒绝。
            items.push(slterm_sidebar::FileClipboardItem {
                root: FileTreeRoot::Agent(source_root),
                path,
                kind,
            });
        }
        if items.is_empty() {
            return;
        }
        let mode = if cut {
            slterm_sidebar::FileClipboardMode::Cut
        } else {
            slterm_sidebar::FileClipboardMode::Copy
        };
        runtime.set_notice(None);
        let Some(root) = self.root_handle.clone() else {
            return;
        };
        let _ = root.update(cx, |root, cx| {
            root.file_clipboard = Some(slterm_sidebar::FileClipboard::new(mode, items));
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn agent_files_paste(
        &mut self,
        root_id: AgentRootId,
        directory: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.set_notice(None);
        }
        self.agent_files_dispatch(AgentFilesIntent::Paste { root_id, directory }, window, cx);
        cx.notify();
    }

    pub(super) fn agent_files_open_terminal(
        &mut self,
        root_id: AgentRootId,
        cwd: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_files_dispatch(AgentFilesIntent::OpenTerminal { root_id, cwd }, window, cx);
        cx.notify();
    }

    /// 复制相对 AgentRoot 路径：只写系统剪贴板纯文本。
    pub(super) fn agent_files_copy_relative_path(
        &mut self,
        target: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        if runtime.root_for_path(target).is_none() {
            return;
        }
        let targets = runtime.action_targets(target);
        let mut values = Vec::new();
        for target in targets {
            let Some(root) = runtime.root_for_path(&target) else {
                continue;
            };
            if let Some(relative) = super::explorer::relative_text(&root.path, &target) {
                values.push(relative);
            }
        }
        self.copy_relative_path_values(&values, cx);
    }

    /// 复制绝对路径只写系统剪贴板纯文本，不读取正文。
    pub(super) fn agent_files_copy_path(
        &mut self,
        target: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let targets = self
            .agent_files
            .as_ref()
            .map(|runtime| runtime.action_targets(target))
            .unwrap_or_else(|| vec![target.clone()]);
        self.copy_absolute_path_targets(&targets, cx);
    }

    /// 操作回投：刷新受影响目录；根外或未加载目录不扩读。
    pub(super) fn agent_files_refresh_paths(
        &mut self,
        paths: &[CanonicalPath],
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        for path in paths {
            let Some(index) = runtime.root_index_for_path(path) else {
                continue;
            };
            if !runtime.roots[index]
                .tree
                .kind_of(path)
                .is_some_and(|kind| kind.is_directory())
            {
                continue;
            }
            if let Ok(Some(request)) = runtime.roots[index].tree.refresh(path) {
                let root_id = runtime.roots[index].root_id;
                runtime.pending_reads.push_back((root_id, request));
            }
        }
        self.start_agent_files_reads(cx);
        cx.notify();
    }

    pub(super) fn agent_files_set_notice(
        &mut self,
        notice: Option<crate::i18n::Message>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.set_notice(notice);
        }
        cx.notify();
    }

    /// 广播结束后再交给 AppRoot，避免快照 reconcile 重入当前实体。
    fn agent_files_dispatch(
        &mut self,
        intent: AgentFilesIntent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root.update(cx, |root, cx| {
                    root.handle_agent_files_intent(intent, window, cx);
                });
            });
        });
    }

    /// 文件行打开：只对文件生效，意图在广播结束后由 AppRoot 统一打开。
    pub(super) fn agent_files_open_at(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        let Some(root) = runtime.root_for_path(path) else {
            return;
        };
        let Some(kind) = root.tree.kind_of(path) else {
            return;
        };
        if kind == FileTreeEntryKind::BrokenLink {
            if let Some(runtime) = &mut self.agent_files {
                runtime.set_notice(Some(Message::SidebarExplorerBrokenLink));
            }
            cx.notify();
            return;
        }
        if !matches!(kind, FileTreeEntryKind::File | FileTreeEntryKind::LinkFile) {
            return;
        }
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let path = path.clone();
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    root.handle_agent_files_open(path, window, cx);
                });
            });
        });
    }

    pub(super) fn agent_files_activate_path(
        &mut self,
        path: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.activate_path(path);
            runtime.inline_input = None;
        }
        self.start_agent_files_reads(cx);
        cx.notify();
    }

    /// 应用级根同步入口：AppRoot 提供根列表后由本实体登记读取。
    pub(super) fn agent_files_sync(
        &mut self,
        snapshot: AgentRootsSnapshot,
        cx: &mut Context<'_, Self>,
    ) {
        self.ensure_agent_files();
        if !snapshot.loaded {
            if let Some(runtime) = &mut self.agent_files {
                runtime.set_scanning(true);
            }
            cx.notify();
            return;
        }
        let previous_paths = self
            .agent_files
            .as_ref()
            .map(|runtime| {
                runtime
                    .roots
                    .iter()
                    .map(|root| (root.root_id, root.path.clone()))
                    .collect::<std::collections::BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        let next_paths = snapshot
            .existing
            .iter()
            .map(|root| (root.root_id, root.path.clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        if previous_paths != next_paths {
            crate::app_shell::authorization::advance_generation();
        }
        // 设置中撤销或改路径的根：视图路径也负责清理，不依赖 AppRoot 先跑。
        if snapshot.loaded
            && snapshot.error.is_none()
            && let Some(runtime) = &self.agent_files
        {
            let removed = runtime
                .configured_identities()
                .difference(&snapshot.known_identities())
                .map(|(root_id, _)| *root_id)
                .collect::<BTreeSet<_>>();
            for root_id in removed {
                self.agent_files_remove_root(root_id, cx);
            }
        }
        self.agent_files_set_roots(snapshot);
        if let Some(runtime) = &mut self.agent_files {
            runtime.prune_hidden();
        }
        self.agent_files_begin(cx);
    }

    /// 根改路径回执：撤销旧身份的运行态与持久分区，新根按新身份登记。
    pub(super) fn agent_files_remove_root(
        &mut self,
        root_id: AgentRootId,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.remove_root(root_id);
        }
        let _ = self.edit_state(|state| {
            state.remove_agent_root(root_id);
        });
        cx.notify();
    }

    /// 根层过滤变化：只重排显示与读取调度，不改变任何授权来源。
    pub(super) fn agent_files_clear_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.agent_files else {
            return;
        };
        if let Some(input) = runtime.filter_input.clone() {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        runtime.set_filter("");
        runtime.reconcile_selection();
        runtime.prune_pending_queues();
        cx.notify();
    }

    pub(super) fn agent_files_set_filter(&mut self, filter: &str, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.agent_files {
            runtime.set_filter(filter);
            runtime.reconcile_selection();
            runtime.prune_pending_queues();
        }
        self.agent_files_begin(cx);
        cx.notify();
    }

    pub(super) fn ensure_agent_files_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .agent_files
            .as_ref()
            .is_none_or(|runtime| runtime.filter_input.is_some())
        {
            return;
        }
        let placeholder = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(Message::SidebarAgentFilterPlaceholder)
            .to_owned();
        let input = cx
            .new(|cx| gpui_component::input::InputState::new(window, cx).placeholder(placeholder));
        let change = cx.subscribe_in(
            &input,
            window,
            |view, input, event: &gpui_component::input::InputEvent, _, cx| {
                if matches!(event, gpui_component::input::InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    view.agent_files_set_filter(&text, cx);
                }
            },
        );
        if let Some(runtime) = &mut self.agent_files {
            runtime.filter_input = Some(input);
            runtime._filter_change = Some(change);
        }
    }

    /// 关闭/退出共用检查点出口；无用户动作时不写盘。
    pub(super) fn checkpoint_agent_files_state(&mut self) {
        let Some(runtime) = &self.agent_files else {
            return;
        };
        let Some(state) = runtime.checkpoint_state() else {
            return;
        };
        let _ = self.edit_state(|view_state| {
            if let SideViewState::AgentFiles(existing) = view_state {
                *existing = state.clone();
            }
        });
        if let Some(runtime) = &mut self.agent_files {
            runtime.dirty = false;
        }
    }
}
