//! Explorer 运行态：固定项目根、真实目录读取与打开意图。
//!
//! 树结构与持久状态分离：`FileTreeModel` 是唯一树事实，瞬态只在本模块；
//! 跨域动作只产生 `ExplorerIntent`，由 AppRoot 在广播结束后统一执行。

use std::collections::{BTreeSet, VecDeque};
use std::io;

use gpui::{
    AppContext as _, Context, Focusable as _, InteractiveElement as _, MouseDownEvent,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div,
};
use slterm_path::{CanonicalPath, PathGrant, PathOperation, PathPolicy, PathRequest};
use slterm_sidebar::{
    DirectoryReadRequest, DirectoryStatus, ExplorerProjectState, FileTreeEntry, FileTreeEntryKind,
    FileTreeError, FileTreeModel, FileTreeRoot, SideViewPath, SideViewState,
};
use slterm_workspace::ProjectId;

use super::AppRoot;
use super::side_view::SideView;
use crate::i18n::Message;

mod index;
mod keyboard;
mod menu;
mod ops;
mod render;

pub(crate) use render::{
    no_ready_root_element, render_explorer, render_explorer_delete_confirm,
    render_explorer_paste_dialog,
};

gpui::actions!(
    slterm_explorer,
    [
        ExplorerRenameSelected,
        ExplorerOpenSelected,
        ExplorerCancelInlineEdit,
        ExplorerDeleteSelected,
        ExplorerRefresh,
        ExplorerCopySelected,
        ExplorerCutSelected,
        ExplorerPasteSelected,
        ExplorerSelectAll,
        ExplorerSelectPrevious,
        ExplorerSelectNext,
        ExplorerSelectFirst,
        ExplorerSelectLast,
        ExplorerCollapse,
        ExplorerExpand
    ]
);

/// Explorer 触发的跨域意图；只承载已解析的树行事实。
pub(super) enum ExplorerIntent {
    OpenDocument {
        project_id: ProjectId,
        path: CanonicalPath,
    },
    OpenTerminal {
        project_id: ProjectId,
        root: CanonicalPath,
        cwd: CanonicalPath,
    },
    RenameFile {
        project_id: ProjectId,
        root: CanonicalPath,
        from: CanonicalPath,
        to: CanonicalPath,
    },
    CreateEntry {
        project_id: ProjectId,
        root: CanonicalPath,
        directory: CanonicalPath,
        name: String,
        directory_entry: bool,
    },
    DeleteEntries {
        project_id: ProjectId,
        root: CanonicalPath,
        items: Vec<CanonicalPath>,
        permanent: bool,
    },
    PasteEntries {
        project_id: ProjectId,
        root: CanonicalPath,
        directory: CanonicalPath,
    },
    LoadStatus {
        project_id: ProjectId,
        root: CanonicalPath,
        generation: u64,
    },
    /// 显式刷新（F5／菜单）：先失效短 TTL 缓存再读取。
    RefreshStatus {
        project_id: ProjectId,
        root: CanonicalPath,
        generation: u64,
    },
}

/// 删除确认面：目标集合来自右键或 Delete 入口；永久标记只来自回收站失败事实。
pub(super) struct ExplorerDeleteConfirm {
    pub(super) project_id: ProjectId,
    pub(super) root: CanonicalPath,
    pub(super) targets: Vec<CanonicalPath>,
    pub(super) permanent: bool,
    pub(super) focus_handle: gpui::FocusHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExplorerInputKind {
    NewFile,
    NewFolder,
    Rename,
}

/// 已预检、等待冲突决定的 Explorer 粘贴；取消时零修改。
pub(super) struct ExplorerPastePending {
    prepared: crate::app_shell::paste_service::PreparedPaste,
    grants: Vec<PathGrant>,
    /// 与 grants 同一时点捕获的授权代次；确认执行前必须仍等于当前代次。
    authorization_generation: u64,
    mode: slterm_sidebar::FileClipboardMode,
    target_dir: CanonicalPath,
    source_dirs: Vec<CanonicalPath>,
    rejections: usize,
    focus_handle: gpui::FocusHandle,
    /// 动作顺序：取消、跳过、替换；默认取消。
    action_focus: super::modal_actions::ActionFocus,
}

/// 未确认的行内输入只存在于运行态；视图销毁即丢弃，不产生文件副作用。
pub(super) struct InlineEdit {
    kind: ExplorerInputKind,
    /// 新建目标目录；重命名时为目标的父目录。
    directory: CanonicalPath,
    /// 重命名目标；新建时为空。
    target: Option<CanonicalPath>,
    /// 焦点丢失即取消草稿；必须在 input 之前释放观察。
    _blur: gpui::Subscription,
    input: gpui::Entity<gpui_component::input::InputState>,
    _enter: gpui::Subscription,
}

impl InlineEdit {
    /// 新建输入行锚定目录：根为 0，否则紧随目录行之后。
    pub(super) fn create_target(&self) -> Option<CanonicalPath> {
        matches!(
            self.kind,
            ExplorerInputKind::NewFile | ExplorerInputKind::NewFolder
        )
        .then(|| self.directory.clone())
    }
}

/// Explorer 错误只区分根不可读与目录读取失败，不回显路径。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExplorerError {
    RootUnavailable,
    DirectoryRead,
}

/// 终端 cwd 后台预检只对调用方区分失败类别；不进入用户可见错误文本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExplorerCwdError {
    Unavailable,
    Unauthorized,
}

/// 单条 Git 状态字母按固定优先级投影；只用于展示。
fn explorer_status_label(entry: &crate::git::StatusEntry) -> char {
    if entry.conflict {
        'U'
    } else if entry.ignored {
        'I'
    } else if entry.index == 'A' {
        'A'
    } else if entry.index == '?' {
        'U'
    } else if entry.index == 'R' || entry.worktree == 'R' {
        'R'
    } else if entry.worktree == 'D' || entry.index == 'D' {
        'D'
    } else {
        'M'
    }
}

/// 忽略投影：自身状态优先；无自身条目时，祖先命中忽略目录条目即继承忽略。
///
/// Git 对整目录忽略只返回目录条目（常带尾部 `/`，入库前已去尾），
/// 其后代没有独立状态条目；祖先链逐级匹配，避免字符串前缀误伤兄弟目录。
pub(super) fn path_is_ignored(
    status: &std::collections::BTreeMap<CanonicalPath, (char, bool)>,
    path: &CanonicalPath,
) -> bool {
    let mut current = Some(path.clone());
    while let Some(candidate) = current {
        if let Some((_, ignored)) = status.get(&candidate) {
            return *ignored;
        }
        current = candidate
            .as_path()
            .parent()
            .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok());
    }
    false
}

/// 状态读取授权 = 项目根与只读父仓库根的并集；仓库根仅作读取。
pub(crate) fn status_grants(root: &CanonicalPath) -> Result<Vec<PathGrant>, crate::git::GitError> {
    let mut grants = vec![PathGrant::project_root(root.clone())];
    let repo_root = crate::git::repository_root_cached(root.as_path())?;
    let repo_root = CanonicalPath::new(repo_root)
        .map_err(|_| crate::git::GitError::Command("仓库根不是规范绝对路径".to_owned()))?;
    if repo_root != *root {
        grants.push(PathGrant::repo_root(repo_root));
    }
    Ok(grants)
}

/// 在后台验证真实目录身份与 cwd 授权；不触碰快照或 launcher。
fn verify_terminal_cwd(
    resolver: &std::sync::Arc<dyn crate::platform::document_paths::DocumentPathResolver>,
    root: &CanonicalPath,
    cwd: &CanonicalPath,
) -> Result<CanonicalPath, ExplorerCwdError> {
    let resolved = resolver
        .resolve(cwd)
        .map_err(|_| ExplorerCwdError::Unavailable)?;
    if !resolved.canonical_path().as_path().is_dir() {
        return Err(ExplorerCwdError::Unavailable);
    }
    let request = PathRequest {
        operation: PathOperation::TerminalCwd,
        lexical_path: cwd.as_path().to_path_buf(),
        root_hints: Vec::new(),
        session_grant: None,
        expected_authorization_generation: crate::app_shell::authorization::current_generation(),
    };
    let grant = PathGrant::project_root(root.clone());
    let authorization = PathPolicy::authorize(
        &request,
        &resolved,
        std::slice::from_ref(&grant),
        crate::app_shell::authorization::current_generation(),
    )
    .map_err(|_| ExplorerCwdError::Unauthorized)?;
    Ok(authorization.resolved_path().canonical_path().clone())
}

/// 文件树动作上下文：菜单与键盘入口共用同一目标事实与策略输入。
pub(super) struct ExplorerActionContext {
    pub(super) project_id: ProjectId,
    pub(super) root: CanonicalPath,
    pub(super) path: CanonicalPath,
    pub(super) kind: FileTreeEntryKind,
    pub(super) multi: bool,
    pub(super) targets: Vec<CanonicalPath>,
    pub(super) directory: Option<CanonicalPath>,
    pub(super) facts: super::file_tree_actions::FileTreeActionFacts,
}

/// 单视图运行态；目录读取串行，旧根回执由模型代次拒绝。
pub(super) struct ExplorerRuntime {
    project: ProjectId,
    tree: FileTreeModel,
    pending_reads: VecDeque<DirectoryReadRequest>,
    pending_expanded: BTreeSet<CanonicalPath>,
    restoring_row: Option<SideViewPath>,
    /// 待根批次回投后应用的持久滚动偏移。
    restoring_scroll: Option<f64>,
    inline_edit: Option<InlineEdit>,
    multi_selection: BTreeSet<CanonicalPath>,
    scroll_handle: gpui::ScrollHandle,
    /// 发现到的父仓库根与状态条目数；只作展示，不参与树根。
    repo_root: Option<CanonicalPath>,
    status_entries: usize,
    /// 绝对路径 → (Git 状态字母, 是否忽略)；只作展示与忽略过滤。
    status: std::collections::BTreeMap<CanonicalPath, (char, bool)>,
    /// 数据根切换代次；状态回执只结算同一代次。
    generation: u64,
    /// 在途状态读取期间的新数据根：只保留合并位，回执后重投。
    pending_status: bool,
    /// 只显示封闭操作结果，不携带路径或底层错误。
    notice: Option<Message>,
    /// 最近一次 Git 状态读取失败；保留旧状态并给出重试入口。
    status_error: bool,
    /// 文件操作或 watcher 让状态过期；由 1 Hz 节拍合并刷新。
    status_stale: bool,
    reading: bool,
    /// 最近一次目录读取是否因单目录上限被截断。
    truncated: bool,
    /// 过滤查询与有界索引；空查询不构建。
    filter: String,
    filter_input: Option<gpui::Entity<gpui_component::input::InputState>>,
    filter_change: Option<gpui::Subscription>,
    index: Option<index::ExplorerFilterIndex>,
    /// 用户动作产生的持久变更；恢复本身不写盘。
    dirty: bool,
    task: Option<Task<()>>,
    error: Option<ExplorerError>,
}

/// 全局单调 Explorer 状态代次：关闭重开的新实例也不得沿用旧实例代次。
fn next_explorer_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl ExplorerRuntime {
    fn new(
        project: ProjectId,
        root: CanonicalPath,
        restored: Option<&ExplorerProjectState>,
    ) -> Self {
        let mut runtime = Self {
            project,
            tree: FileTreeModel::new(FileTreeRoot::Project(project), root),
            pending_reads: VecDeque::new(),
            pending_expanded: BTreeSet::new(),
            restoring_row: None,
            restoring_scroll: None,
            inline_edit: None,
            multi_selection: BTreeSet::new(),
            scroll_handle: gpui::ScrollHandle::new(),
            repo_root: None,
            status_entries: 0,
            status: std::collections::BTreeMap::new(),
            generation: next_explorer_generation(),
            pending_status: false,
            notice: None,
            status_error: false,
            status_stale: false,
            reading: false,
            truncated: false,
            filter: String::new(),
            filter_input: None,
            filter_change: None,
            index: None,
            dirty: false,
            task: None,
            error: None,
        };
        runtime.restore(restored);
        runtime
    }

    fn matches(&self, project: ProjectId, root: &CanonicalPath) -> bool {
        self.project == project && self.tree.root_path() == root
    }

    fn defer_status(&mut self) {
        self.pending_status = true;
    }

    fn take_deferred_status(&mut self) -> bool {
        std::mem::take(&mut self.pending_status)
    }

    fn reset(
        &mut self,
        project: ProjectId,
        root: CanonicalPath,
        restored: Option<&ExplorerProjectState>,
    ) {
        self.project = project;
        self.tree.replace_root(FileTreeRoot::Project(project), root);
        self.pending_reads.clear();
        self.pending_expanded.clear();
        self.restoring_row = None;
        self.restoring_scroll = None;
        self.inline_edit = None;
        self.multi_selection.clear();
        self.scroll_handle = gpui::ScrollHandle::new();
        self.repo_root = None;
        self.status_entries = 0;
        self.status.clear();
        self.status_error = false;
        self.status_stale = false;
        self.inline_edit = None;
        self.generation = next_explorer_generation();
        self.pending_status = false;
        self.reading = false;
        self.truncated = false;
        self.filter.clear();
        self.index = None;
        self.notice = None;
        self.dirty = false;
        self.error = None;
        self.restore(restored);
    }

    /// 恢复只登记待展开目录、待选行与滚动；级联展开在真实批次回投后推进。
    fn restore(&mut self, restored: Option<&ExplorerProjectState>) {
        let Some(restored) = restored else {
            return;
        };
        let root = self.tree.root_path().clone();
        self.pending_expanded = restored
            .expanded()
            .filter_map(|path| join_relative(&root, path.as_str()))
            .collect();
        self.restoring_row = restored.current_row().cloned();
        self.restoring_scroll = Some(restored.scroll());
    }
}

/// 单目录条目上限；依赖目录等超大目录不得无界建节点。
pub(super) const EXPLORER_DIRECTORY_ENTRY_LIMIT: usize = 10_000;

/// 文件树行高与渲染窗口 overscan；渲染只建可见区间的元素。
const EXPLORER_ROW_HEIGHT_PX: f32 = super::file_tree_row::TREE_ROW_HEIGHT_PX;
const EXPLORER_RENDER_OVERSCAN: usize = 20;

/// 有界目录读取结果；超限时保留前 `limit` 项并显式报告截断。
pub(super) struct DirectoryReadOutcome {
    pub(super) entries: Vec<FileTreeEntry>,
    pub(super) truncated: bool,
    pub(super) unreadable: usize,
    /// 目标规范身份已出现在祖先链中；行保留并显示循环状态。
    pub(super) cycle: bool,
}

/// 链接目标的展示文本；读取失败只丢目标文本，不影响链接条目本身。
fn link_target_display(path: &CanonicalPath) -> Option<String> {
    let target = std::fs::read_link(path.as_path()).ok()?;
    let display = if target.is_absolute() {
        target
    } else {
        path.as_path()
            .parent()
            .map(|parent| parent.join(&target))
            .unwrap_or(target)
    };
    Some(display.to_string_lossy().replace('\\', "/"))
}

/// 读取单层目录；name-surrogate 链接按目标类型分类，其他特殊条目计入不可读。
pub(super) fn read_directory_limited(
    directory: &CanonicalPath,
    limit: usize,
) -> io::Result<DirectoryReadOutcome> {
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut unreadable = 0usize;
    for entry in std::fs::read_dir(directory.as_path())? {
        if entries.len() >= limit {
            truncated = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        let path = match CanonicalPath::new(entry.path()) {
            Ok(path) => path,
            Err(_) => {
                unreadable += 1;
                continue;
            }
        };
        if file_type.is_symlink() {
            let target = link_target_display(&path);
            let kind = match std::fs::metadata(path.as_path()) {
                Ok(metadata) if metadata.is_dir() => FileTreeEntryKind::LinkDirectory,
                Ok(metadata) if metadata.is_file() => FileTreeEntryKind::LinkFile,
                Ok(_) | Err(_) => FileTreeEntryKind::BrokenLink,
            };
            entries.push(FileTreeEntry::new(path, kind).with_link_target(target));
            continue;
        }
        let kind = if file_type.is_dir() {
            FileTreeEntryKind::Directory
        } else if file_type.is_file() {
            FileTreeEntryKind::File
        } else {
            // 设备等非普通条目不可读取，但仍需让用户知道目录内容不完整。
            unreadable += 1;
            continue;
        };
        entries.push(FileTreeEntry::new(path, kind));
    }
    Ok(DirectoryReadOutcome {
        entries,
        truncated,
        unreadable,
        cycle: false,
    })
}

/// 目录目标是否命中自身祖先链；只在后台读取任务内调用。
fn directory_reads_into_ancestor(directory: &CanonicalPath) -> bool {
    let Ok(target) = dunce::canonicalize(directory.as_path()) else {
        return false;
    };
    let mut parent = directory.as_path().parent();
    while let Some(path) = parent {
        if dunce::canonicalize(path).is_ok_and(|canonical| canonical == target) {
            return true;
        }
        parent = path.parent();
    }
    false
}

/// 生产目录读取统一走单目录上限；循环链接在读取前收敛为显式状态。
pub(super) fn read_directory(directory: &CanonicalPath) -> io::Result<DirectoryReadOutcome> {
    if directory_reads_into_ancestor(directory) {
        return Ok(DirectoryReadOutcome {
            entries: Vec::new(),
            truncated: false,
            unreadable: 0,
            cycle: true,
        });
    }
    read_directory_limited(directory, EXPLORER_DIRECTORY_ENTRY_LIMIT)
}

/// 计算需要建立元素的可见行区间；首尾用等高占位保持滚动范围。
fn explorer_render_window(
    total: usize,
    scroll_top_px: f32,
    viewport_px: f32,
) -> std::ops::Range<usize> {
    if total == 0 {
        return 0..0;
    }
    let row = crate::app_shell::ui_scale::px(EXPLORER_ROW_HEIGHT_PX).as_f32();
    let top_row = (scroll_top_px.max(0.0) / row).floor() as usize;
    let visible = (viewport_px.max(row) / row).ceil() as usize;
    let start = top_row.saturating_sub(EXPLORER_RENDER_OVERSCAN).min(total);
    let end = start
        .saturating_add(visible)
        .saturating_add(EXPLORER_RENDER_OVERSCAN * 2)
        .min(total);
    start..end
}

pub(super) fn join_relative(root: &CanonicalPath, relative: &str) -> Option<CanonicalPath> {
    let path = root
        .as_path()
        .join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
    CanonicalPath::new(path).ok()
}

/// 根相对正斜杠文本；非 Unicode 组件返回 None（不持久伪造路径）。
pub(super) fn relative_text(root: &CanonicalPath, path: &CanonicalPath) -> Option<String> {
    let relative = path.as_path().strip_prefix(root.as_path()).ok()?;
    let parts = relative
        .components()
        .map(|component| component.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

pub(super) fn persistent_path(root: &CanonicalPath, path: &CanonicalPath) -> Option<SideViewPath> {
    SideViewPath::new(relative_text(root, path)?).ok()
}

impl SideView {
    /// AppRoot 在实例创建后注入弱引用；迟到的根变化由 defer 串行执行。
    /// 根不可用空态：打开导航以重定位/检查项目根。
    pub(super) fn open_nav_view(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    if let Err(error) =
                        root.activate_side_view(slterm_workspace::SideViewId::Nav, window, cx)
                    {
                        log::warn!("打开导航侧栏失败: {error:?}");
                    }
                });
            });
        });
    }

    /// 根不可用空态：触发根状态复核与侧栏根接线。
    pub(super) fn refresh_root_availability(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    root.refresh_navigation_runtime(window, cx);
                });
            });
        });
    }

    pub(super) fn set_root_handle(&mut self, root: WeakEntity<AppRoot>) {
        self.root_handle = Some(root);
    }

    /// 被可用态策略阻断的动作按同一原因投递应用内提示。
    pub(super) fn notify_action_unavailable(&self, reason: Message, cx: &mut Context<'_, Self>) {
        let Some(root) = self.root_handle.as_ref().and_then(|root| root.upgrade()) else {
            return;
        };
        root.update(cx, |_root, cx| {
            super::events::notify_action_unavailable(reason, cx);
        });
    }

    /// 活跃项目根变化时重建树；持久分区来自唯一 SideViewState。
    pub(super) fn sync_explorer_root(
        &mut self,
        project: ProjectId,
        root: CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let restored = match &self.state {
            SideViewState::Explorer(state) => state.project(project).cloned(),
            _ => None,
        };
        let unchanged = self
            .explorer
            .as_ref()
            .is_some_and(|runtime| runtime.matches(project, &root));
        if unchanged {
            return;
        }
        let status_root = root.clone();
        self.checkpoint_explorer_state();
        match &mut self.explorer {
            Some(runtime) => runtime.reset(project, root, restored.as_ref()),
            None => {
                self.explorer = Some(ExplorerRuntime::new(project, root, restored.as_ref()));
            }
        }
        if let Some(input) = self
            .explorer
            .as_ref()
            .and_then(|runtime| runtime.filter_input.clone())
        {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        self.request_explorer_root(cx);
        let generation = self
            .explorer
            .as_ref()
            .map(|runtime| runtime.generation)
            .unwrap_or(0);
        self.dispatch_explorer_intent(
            ExplorerIntent::LoadStatus {
                project_id: project,
                root: status_root,
                generation,
            },
            window,
            cx,
        );
        cx.notify();
    }

    pub(super) fn explorer_defer_status(&mut self, generation: u64) {
        if let Some(runtime) = &mut self.explorer
            && runtime.generation == generation
        {
            runtime.defer_status();
        }
    }

    pub(super) fn explorer_take_deferred_status(&mut self) -> bool {
        self.explorer
            .as_mut()
            .is_some_and(ExplorerRuntime::take_deferred_status)
    }

    pub(super) fn explorer_status_target(&self) -> Option<(ProjectId, CanonicalPath, u64)> {
        self.explorer.as_ref().map(|runtime| {
            (
                runtime.project,
                runtime.tree.root_path().clone(),
                runtime.generation,
            )
        })
    }

    /// 无活跃项目时清空树，不保留上一项目的可操作行。
    pub(super) fn clear_explorer_root(&mut self, cx: &mut Context<'_, Self>) {
        if self.explorer.is_none() {
            return;
        }
        self.checkpoint_explorer_state();
        self.explorer = None;
        cx.notify();
    }

    /// 把当前树快照写回本视图持久分区；仅用户动作产生写盘。
    pub(super) fn checkpoint_explorer_state(&mut self) {
        let Some(runtime) = &self.explorer else {
            return;
        };
        if !runtime.dirty {
            return;
        }
        let project = runtime.project;
        let root = runtime.tree.root_path().clone();
        let expanded = runtime
            .tree
            .expanded_paths()
            .iter()
            .filter_map(|path| persistent_path(&root, path))
            .collect::<Vec<_>>();
        let current_row = runtime
            .tree
            .selected()
            .and_then(|path| persistent_path(&root, path));
        // GPUI 滚动偏移为负值；持久语义用向下滚动的正像素数。
        let scroll = f64::from(-runtime.scroll_handle.offset().y.as_f32()).max(0.0);
        let _ = self.edit_state(|state| {
            let SideViewState::Explorer(explorer) = state else {
                return;
            };
            let project = explorer.project_mut(project);
            project.set_expanded(expanded);
            project.set_current_row(current_row);
            project.set_scroll(scroll);
        });
        if let Some(runtime) = &mut self.explorer {
            runtime.dirty = false;
        }
    }

    fn request_explorer_root(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let root = runtime.tree.root_path().clone();
        if let Some(request) = runtime.tree.request_directory(&root) {
            runtime.pending_reads.push_back(request);
        }
        self.start_explorer_reads(cx);
    }

    /// 单任务串行读取；任务句柄归本实体，Drop 即取消。
    fn start_explorer_reads(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.reading {
            return;
        }
        let Some(request) = runtime.pending_reads.pop_front() else {
            return;
        };
        runtime.reading = true;
        let directory = request.directory.clone();
        let executor = cx.background_executor().clone();
        let this = cx.entity().downgrade();
        let task = cx.spawn(async move |_, cx| {
            let result = executor
                .spawn(async move { read_directory(&directory) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_explorer_read(request, result, cx)
            });
        });
        if let Some(runtime) = &mut self.explorer {
            runtime.task = Some(task);
        }
    }

    pub(super) fn finish_explorer_read(
        &mut self,
        request: DirectoryReadRequest,
        result: io::Result<DirectoryReadOutcome>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        runtime.reading = false;
        match result {
            Ok(outcome) if outcome.cycle => {
                let _ = runtime.tree.mark_cycle(&request);
            }
            Ok(outcome) => {
                match runtime
                    .tree
                    .apply_batch(&request, outcome.entries, true, outcome.unreadable)
                {
                    Ok(_) => {
                        runtime.error = None;
                        runtime.truncated = outcome.truncated;
                    }
                    Err(FileTreeError::StaleRoot | FileTreeError::StaleRead) => {}
                    Err(_) => {
                        runtime.error = Some(ExplorerError::DirectoryRead);
                    }
                }
            }
            Err(_) => {
                // 根读取失败与子目录失败同样只标记，不伪装为空目录。
                if runtime.tree.fail_directory(&request).is_ok() {
                    runtime.error = Some(if request.directory == *runtime.tree.root_path() {
                        ExplorerError::RootUnavailable
                    } else {
                        ExplorerError::DirectoryRead
                    });
                }
            }
        }
        self.restore_explorer_pending(cx);
        if let Some(runtime) = &mut self.explorer {
            Self::reconcile_explorer_multi_selection(runtime);
        }
        self.explorer_build_filter_index(cx);
        self.start_explorer_reads(cx);
        cx.notify();
    }

    /// 级联恢复待展开目录与待选行；不可达路径保持待定直到根或父批次回投。
    fn restore_explorer_pending(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let candidates = runtime.pending_expanded.iter().cloned().collect::<Vec<_>>();
        for path in candidates {
            let Some(kind) = runtime.tree.kind_of(&path) else {
                continue;
            };
            if !kind.is_directory() {
                runtime.pending_expanded.remove(&path);
                continue;
            }
            match runtime.tree.directory_status(&path) {
                DirectoryStatus::Loaded | DirectoryStatus::Loading => {
                    runtime.pending_expanded.remove(&path);
                }
                _ => match runtime.tree.expand(&path) {
                    Ok(request) => {
                        runtime.pending_expanded.remove(&path);
                        if let Some(request) = request {
                            runtime.pending_reads.push_back(request);
                        }
                    }
                    Err(_) => {
                        runtime.pending_expanded.remove(&path);
                    }
                },
            }
        }
        if let Some(row) = runtime.restoring_row.clone()
            && let Some(path) = join_relative(runtime.tree.root_path(), row.as_str())
            && runtime
                .tree
                .visible_rows()
                .iter()
                .any(|visible| visible.path == path)
        {
            let _ = runtime.tree.select(&path);
            runtime.restoring_row = None;
        }
        // 根批次已回投后才应用滚动，避免被空内容夹紧。
        if runtime.tree.directory_status(runtime.tree.root_path()) == DirectoryStatus::Loaded
            && let Some(scroll) = runtime.restoring_scroll.take()
            && scroll > 0.0
        {
            runtime
                .scroll_handle
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-(scroll as f32))));
        }
        self.start_explorer_reads(cx);
    }

    /// 单击选中：清空多选并记录当前行；不产生跨域意图。
    pub(super) fn explorer_select_at(&mut self, path: &CanonicalPath, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.tree.select(path).is_err() {
            return;
        }
        runtime.multi_selection.clear();
        runtime.dirty = true;
        cx.notify();
    }

    /// 单击目录：切换展开；读取请求仍经同一树模型入口。
    pub(super) fn explorer_toggle_directory_at(
        &mut self,
        path: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if !runtime
            .tree
            .kind_of(path)
            .is_some_and(|kind| kind.is_directory())
        {
            return;
        }
        runtime.dirty = true;
        let outcome = if runtime.tree.is_expanded(path) {
            runtime.tree.collapse(path).map(|_| None)
        } else {
            runtime.tree.expand(path)
        };
        if let Ok(Some(request)) = outcome {
            runtime.pending_reads.push_back(request);
        }
        Self::reconcile_explorer_multi_selection(runtime);
        self.start_explorer_reads(cx);
        cx.notify();
    }

    /// Ctrl 点击：在当前行之外切换多选集合，瞬态不写盘。
    pub(super) fn explorer_toggle_multi_selection(
        &mut self,
        path: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.tree.kind_of(path).is_none() {
            return;
        }
        let removed = runtime.multi_selection.remove(path);
        if !removed {
            runtime.multi_selection.insert(path.clone());
        }
        let next_current = if !removed || runtime.multi_selection.is_empty() {
            path.clone()
        } else {
            runtime
                .ui_rows()
                .into_iter()
                .find(|row| runtime.multi_selection.contains(&row.path))
                .map(|row| row.path)
                .unwrap_or_else(|| path.clone())
        };
        if runtime.tree.select(&next_current).is_ok() {
            runtime.dirty = true;
        }
        cx.notify();
    }

    /// 可见行变化后裁剪多选集合并让当前行始终属于集合。
    fn reconcile_explorer_multi_selection(runtime: &mut ExplorerRuntime) {
        if runtime.multi_selection.is_empty() {
            return;
        }
        let visible = runtime.ui_rows();
        let visible_set = visible
            .iter()
            .map(|row| row.path.clone())
            .collect::<BTreeSet<_>>();
        runtime
            .multi_selection
            .retain(|path| visible_set.contains(path));
        if runtime.multi_selection.is_empty() {
            return;
        }
        let current_member = runtime
            .tree
            .selected()
            .is_some_and(|selected| runtime.multi_selection.contains(selected));
        if !current_member
            && let Some(next) = visible
                .into_iter()
                .find(|row| runtime.multi_selection.contains(&row.path))
        {
            let _ = runtime.tree.select(&next.path);
            runtime.dirty = true;
        }
    }

    pub(super) fn explorer_scroll_handle(&self) -> Option<&gpui::ScrollHandle> {
        self.explorer.as_ref().map(|runtime| &runtime.scroll_handle)
    }

    /// 状态回执只更新展示事实；树根与已加载行保持原样。
    /// 状态读取失败：保留旧投影并显示重试入口。
    pub(super) fn explorer_set_status_error(&mut self, failed: bool, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.explorer
            && runtime.status_error != failed
        {
            runtime.status_error = failed;
            cx.notify();
        }
    }

    /// 显式刷新 Git 状态（F5／菜单）：失效短 TTL 缓存后走同一读取链。
    pub(super) fn explorer_refresh_status(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((project, root, generation)) = self.explorer_status_target() else {
            return;
        };
        self.explorer_set_status_error(false, cx);
        self.dispatch_explorer_intent(
            ExplorerIntent::RefreshStatus {
                project_id: project,
                root,
                generation,
            },
            window,
            cx,
        );
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_status_failed(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.status_error)
    }

    /// 标记状态需要后台刷新；由 1 Hz 节拍或 watcher 事件消费。
    pub(super) fn explorer_mark_status_stale(&mut self) {
        if let Some(runtime) = &mut self.explorer {
            runtime.status_stale = true;
        }
    }

    pub(super) fn explorer_take_status_stale(&mut self) -> bool {
        self.explorer
            .as_mut()
            .is_some_and(|runtime| std::mem::take(&mut runtime.status_stale))
    }

    /// 失败后的显式重试：复用同一 LoadStatus 意图。
    pub(super) fn explorer_retry_status(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((project, root, generation)) = self.explorer_status_target() else {
            return;
        };
        self.explorer_set_status_error(false, cx);
        self.dispatch_explorer_intent(
            ExplorerIntent::LoadStatus {
                project_id: project,
                root,
                generation,
            },
            window,
            cx,
        );
    }

    pub(super) fn explorer_set_status(
        &mut self,
        repo_root: Option<CanonicalPath>,
        entries: Vec<(CanonicalPath, char, bool)>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        runtime.repo_root = repo_root;
        runtime.status_entries = entries.len();
        runtime.status = entries
            .into_iter()
            .map(|(path, label, ignored)| (path, (label, ignored)))
            .collect();
        cx.notify();
    }

    /// 测试注入目录读取在途；渲染据此显示加载占位。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_set_reading_for_test(&mut self, reading: bool) {
        if let Some(runtime) = &mut self.explorer {
            runtime.reading = reading;
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_repo_root(&self) -> Option<&CanonicalPath> {
        self.explorer
            .as_ref()
            .and_then(|runtime| runtime.repo_root.as_ref())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_tree_root(&self) -> Option<&CanonicalPath> {
        self.explorer
            .as_ref()
            .map(|runtime| runtime.tree.root_path())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_visible_paths(&self) -> Vec<CanonicalPath> {
        self.explorer
            .as_ref()
            .map(|runtime| {
                runtime
                    .tree
                    .visible_rows()
                    .into_iter()
                    .map(|row| row.path)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_status_entries(&self) -> usize {
        self.explorer
            .as_ref()
            .map(|runtime| runtime.status_entries)
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_is_expanded(&self, path: &CanonicalPath) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.tree.is_expanded(path))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_selected(&self) -> Option<&CanonicalPath> {
        self.explorer
            .as_ref()
            .and_then(|runtime| runtime.tree.selected())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_status_error_for_test(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.status_error)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_notice_for_test(&self) -> Option<Message> {
        self.explorer.as_ref().and_then(|runtime| runtime.notice)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_status_char_for_test(&self, path: &CanonicalPath) -> Option<char> {
        self.explorer
            .as_ref()
            .and_then(|runtime| runtime.status.get(path).map(|(label, _)| *label))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn explorer_is_ignored_for_test(&self, path: &CanonicalPath) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| path_is_ignored(&runtime.status, path))
    }

    pub(super) fn explorer_multi_selection(&self) -> Option<&BTreeSet<CanonicalPath>> {
        self.explorer
            .as_ref()
            .map(|runtime| &runtime.multi_selection)
    }

    /// 单击或键盘激活树行：目录只改展开，文件只产生打开意图。
    pub(super) fn explorer_activate_at(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let Some(kind) = runtime.tree.kind_of(path) else {
            return;
        };
        runtime.dirty = true;
        match kind {
            FileTreeEntryKind::File | FileTreeEntryKind::LinkFile => {
                let _ = runtime.tree.select(path);
                let intent = ExplorerIntent::OpenDocument {
                    project_id: runtime.project,
                    path: path.clone(),
                };
                self.dispatch_explorer_intent(intent, window, cx);
            }
            FileTreeEntryKind::Directory | FileTreeEntryKind::LinkDirectory => {
                let expanded = runtime.tree.is_expanded(path);
                let outcome = if expanded {
                    runtime.tree.collapse(path).map(|_| None)
                } else {
                    runtime.tree.expand(path)
                };
                if let Ok(Some(request)) = outcome {
                    runtime.pending_reads.push_back(request);
                }
                self.start_explorer_reads(cx);
            }
            FileTreeEntryKind::BrokenLink => {
                let _ = runtime.tree.select(path);
                runtime.notice = Some(Message::SidebarExplorerBrokenLink);
            }
        }
        cx.notify();
    }

    /// 开始内联重命名：目标行原位替换为输入框。
    pub(super) fn explorer_begin_inline_edit(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(directory) = path
            .as_path()
            .parent()
            .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
        else {
            return;
        };
        let name = path
            .as_path()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.explorer_begin_inline_input(
            ExplorerInputKind::Rename,
            directory,
            Some(path.clone()),
            name,
            window,
            cx,
        );
    }

    /// 新建文件/文件夹：展开目标目录后在首个子行前显示临时输入行。
    pub(super) fn explorer_begin_inline_create(
        &mut self,
        directory: CanonicalPath,
        directory_entry: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let root = runtime.tree.root_path().clone();
        if directory != root {
            let Some(kind) = runtime.tree.kind_of(&directory) else {
                return;
            };
            if !kind.is_directory() {
                return;
            }
            if !runtime.tree.is_expanded(&directory)
                && let Ok(Some(request)) = runtime.tree.expand(&directory)
            {
                runtime.pending_reads.push_back(request);
            }
            runtime.multi_selection.clear();
            if runtime.tree.select(&directory).is_ok() {
                runtime.dirty = true;
            }
        }
        self.start_explorer_reads(cx);
        self.explorer_begin_inline_input(
            if directory_entry {
                ExplorerInputKind::NewFolder
            } else {
                ExplorerInputKind::NewFile
            },
            directory,
            None,
            String::new(),
            window,
            cx,
        );
    }

    fn explorer_begin_inline_input(
        &mut self,
        kind: ExplorerInputKind,
        directory: CanonicalPath,
        target: Option<CanonicalPath>,
        value: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if let Some(edit) = runtime.inline_edit.as_ref()
            && edit.kind == kind
            && edit.target == target
            && edit.directory == directory
        {
            return;
        }
        let input = cx.new(|cx| {
            let mut state = gpui_component::input::InputState::new(window, cx);
            state.set_value(value, window, cx);
            state
        });
        let enter = cx.subscribe_in(
            &input,
            window,
            |view, _, event: &gpui_component::input::InputEvent, window, cx| {
                if matches!(event, gpui_component::input::InputEvent::PressEnter { .. }) {
                    cx.stop_propagation();
                    view.explorer_commit_inline_edit(window, cx);
                }
            },
        );
        let focus = input.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, |view, _, cx| {
            view.explorer_cancel_inline_edit(cx);
        });
        runtime.notice = None;
        runtime.inline_edit = Some(InlineEdit {
            kind,
            directory,
            target,
            _blur: blur,
            input,
            _enter: enter,
        });
        focus.focus(window, cx);
        cx.notify();
    }

    /// 行内输入是否占用键盘：树动作必须让位。
    pub(super) fn explorer_has_inline_input(&self) -> bool {
        self.explorer
            .as_ref()
            .is_some_and(|runtime| runtime.inline_edit.is_some())
    }

    /// 渲染或测试读取当前草稿输入实体；未编辑时为 None。
    pub(super) fn explorer_inline_edit_input(
        &self,
    ) -> Option<gpui::Entity<gpui_component::input::InputState>> {
        self.explorer
            .as_ref()
            .and_then(|runtime| runtime.inline_edit.as_ref())
            .map(|edit| edit.input.clone())
    }

    /// Enter 入口：激活当前选中行（文件打开、目录切换展开）。
    /// 多选时 Enter 不打开文件，避免把浏览动作升级为文件路由。
    pub(super) fn explorer_activate_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.explorer_action_context(cx) else {
            return;
        };
        if let super::menu::MenuAvailability::Unavailable(reason) =
            super::file_tree_actions::action_availability(
                super::file_tree_actions::FileTreeScope::Explorer,
                super::file_tree_actions::FileTreeAction::Activate,
                context.facts,
            )
        {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        self.explorer_activate_at(&context.path, window, cx);
    }

    /// 双击文件：收敛多选到被双击行后走统一打开路由。
    pub(super) fn explorer_double_click_at(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(runtime) = &mut self.explorer {
            runtime.multi_selection.clear();
            let _ = runtime.tree.select(path);
        }
        self.explorer_activate_at(path, window, cx);
    }

    /// Ctrl+C / Ctrl+X：写入应用会话文件剪贴板。
    pub(super) fn explorer_clipboard_selection(
        &mut self,
        mode: slterm_sidebar::FileClipboardMode,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.explorer_action_context(cx) else {
            return;
        };
        let action = match mode {
            slterm_sidebar::FileClipboardMode::Copy => {
                super::file_tree_actions::FileTreeAction::Copy
            }
            slterm_sidebar::FileClipboardMode::Cut => super::file_tree_actions::FileTreeAction::Cut,
        };
        if let super::menu::MenuAvailability::Unavailable(reason) =
            super::file_tree_actions::action_availability(
                super::file_tree_actions::FileTreeScope::Explorer,
                action,
                context.facts,
            )
        {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        let Some(runtime) = &self.explorer else {
            return;
        };
        let root_id = slterm_sidebar::FileTreeRoot::Project(runtime.project);
        let items = self
            .explorer_selection_targets()
            .into_iter()
            .filter_map(|path| {
                let kind = runtime.tree.kind_of(&path)?;
                Some(slterm_sidebar::FileClipboardItem {
                    root: root_id.clone(),
                    path,
                    kind,
                })
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            return;
        }
        if let Some(root) = self.root_handle.clone() {
            let _ = root.update(cx, |root, _| {
                root.file_clipboard = Some(slterm_sidebar::FileClipboard::new(mode, items));
            });
        }
        cx.notify();
    }

    /// Ctrl+V：粘贴到当前选中目录；选中文件时使用其父目录。
    pub(super) fn explorer_paste_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.explorer_action_context(cx) else {
            return;
        };
        if let super::menu::MenuAvailability::Unavailable(reason) =
            super::file_tree_actions::action_availability(
                super::file_tree_actions::FileTreeScope::Explorer,
                super::file_tree_actions::FileTreeAction::Paste,
                context.facts,
            )
        {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        let Some(directory) = context.directory else {
            return;
        };
        self.dispatch_explorer_intent(
            ExplorerIntent::PasteEntries {
                project_id: context.project_id,
                root: context.root,
                directory,
            },
            window,
            cx,
        );
    }

    /// Ctrl+A：把全部可见行纳入多选；当前行必须属于集合。
    pub(super) fn explorer_select_all_visible(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let visible = runtime.ui_rows();
        let selection = visible
            .iter()
            .map(|row| row.path.clone())
            .collect::<BTreeSet<_>>();
        let current = runtime
            .tree
            .selected()
            .filter(|selected| selection.contains(*selected))
            .cloned()
            .or_else(|| {
                visible
                    .iter()
                    .find(|row| selection.contains(&row.path))
                    .map(|row| row.path.clone())
            });
        runtime.multi_selection = selection;
        if let Some(current) = current
            && runtime.tree.select(&current).is_ok()
        {
            runtime.dirty = true;
        }
        cx.notify();
    }

    /// F5：重读当前目录或根，并同步刷新 Git 状态。
    pub(super) fn explorer_refresh_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let directory = runtime
            .tree
            .selected()
            .cloned()
            .filter(|path| {
                runtime
                    .tree
                    .kind_of(path)
                    .is_some_and(|kind| kind.is_directory())
            })
            .or_else(|| {
                runtime.tree.selected().and_then(|path| {
                    path.as_path()
                        .parent()
                        .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
                })
            })
            .unwrap_or_else(|| runtime.tree.root_path().clone());
        match runtime.tree.refresh(&directory) {
            Ok(Some(request)) => runtime.pending_reads.push_back(request),
            Ok(None) => {}
            Err(_) => runtime.notice = Some(Message::ExplorerOpFailed),
        }
        self.explorer_build_filter_index(cx);
        self.start_explorer_reads(cx);
        self.explorer_refresh_status(window, cx);
        cx.notify();
    }

    /// F2 入口：对当前选中行开始内联重命名。
    pub(super) fn explorer_begin_rename_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(context) = self.explorer_action_context(cx) else {
            return;
        };
        if let super::menu::MenuAvailability::Unavailable(reason) =
            super::file_tree_actions::action_availability(
                super::file_tree_actions::FileTreeScope::Explorer,
                super::file_tree_actions::FileTreeAction::Rename,
                context.facts,
            )
        {
            self.notify_action_unavailable(reason, cx);
            return;
        }
        self.explorer_begin_inline_edit(&context.path, window, cx);
    }

    /// 显式提交才产生文件操作意图；非法名称保留输入并显示封闭提示。
    pub(super) fn explorer_commit_inline_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let Some(input) = runtime.inline_edit.as_ref().map(|edit| edit.input.clone()) else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        if crate::platform::file_operations::validate_entry_name(&name).is_err() {
            runtime.notice = Some(Message::ExplorerInvalidName);
            cx.notify();
            return;
        }
        runtime.notice = None;
        let Some(edit) = runtime.inline_edit.take() else {
            return;
        };
        let project_id = runtime.project;
        let root = runtime.tree.root_path().clone();
        let intent = match edit.kind {
            ExplorerInputKind::NewFile | ExplorerInputKind::NewFolder => {
                ExplorerIntent::CreateEntry {
                    project_id,
                    root,
                    directory: edit.directory.clone(),
                    name,
                    directory_entry: edit.kind == ExplorerInputKind::NewFolder,
                }
            }
            ExplorerInputKind::Rename => {
                let Some(target) = edit.target.clone() else {
                    cx.notify();
                    return;
                };
                let Ok(to) = CanonicalPath::new(edit.directory.as_path().join(&name)) else {
                    cx.notify();
                    return;
                };
                if to == target {
                    cx.notify();
                    return;
                }
                ExplorerIntent::RenameFile {
                    project_id,
                    root,
                    from: target,
                    to,
                }
            }
        };
        self.dispatch_explorer_intent(intent, window, cx);
        cx.notify();
    }

    /// 显式取消或失焦放弃；不触碰任何持久事实。
    pub(super) fn explorer_cancel_inline_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if runtime.inline_edit.take().is_some() {
            cx.notify();
        }
    }

    /// 文件操作成功后重读目录；根外与未加载目录不扩读。
    pub(super) fn explorer_refresh_directory(
        &mut self,
        directory: &CanonicalPath,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        if !directory
            .as_path()
            .starts_with(runtime.tree.root_path().as_path())
        {
            return;
        }
        if !runtime
            .tree
            .kind_of(directory)
            .is_some_and(|kind| kind.is_directory())
        {
            return;
        }
        match runtime.tree.refresh(directory) {
            Ok(Some(request)) => runtime.pending_reads.push_back(request),
            Ok(None) => {}
            Err(_) => return,
        }
        self.explorer_invalidate_filter_index(cx);
        self.start_explorer_reads(cx);
        cx.notify();
    }

    /// 在终端打开目录（文件行取父目录）；真实位置与授权由 AppRoot 后台预检。
    pub(super) fn explorer_open_terminal_at(
        &mut self,
        path: &CanonicalPath,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = &mut self.explorer else {
            return;
        };
        let Some(kind) = runtime.tree.kind_of(path) else {
            return;
        };
        let cwd = match kind {
            FileTreeEntryKind::Directory | FileTreeEntryKind::LinkDirectory => path.clone(),
            FileTreeEntryKind::File | FileTreeEntryKind::LinkFile => {
                let Some(parent) = path.as_path().parent() else {
                    return;
                };
                let Ok(parent) = CanonicalPath::new(parent.to_path_buf()) else {
                    return;
                };
                parent
            }
            FileTreeEntryKind::BrokenLink => return,
        };
        let intent = ExplorerIntent::OpenTerminal {
            project_id: runtime.project,
            root: runtime.tree.root_path().clone(),
            cwd,
        };
        self.dispatch_explorer_intent(intent, window, cx);
    }

    /// 广播结束后再交给 AppRoot，避免快照 reconcile 重入当前实体。
    fn dispatch_explorer_intent(
        &mut self,
        intent: ExplorerIntent,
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
                    root.handle_explorer_intent(intent, window, cx);
                });
            });
        });
    }
}

#[cfg(test)]
mod explorer_ignored_tests {
    use super::*;

    /// 忽略目录的后代继承忽略状态；自身非忽略状态优先，兄弟前缀不误伤。
    #[test]
    fn ignored_status_marks_directory_descendants_and_respects_own_status() {
        let root = CanonicalPath::new("C:/repo").unwrap();
        let build = CanonicalPath::new("C:/repo/build").unwrap();
        let nested = CanonicalPath::new("C:/repo/build/sub/file.txt").unwrap();
        let sibling = CanonicalPath::new("C:/repo/build2/file.txt").unwrap();
        let tracked = CanonicalPath::new("C:/repo/build/tracked.txt").unwrap();
        let ignored_file = CanonicalPath::new("C:/repo/ignored.txt").unwrap();
        let status = std::collections::BTreeMap::from([
            (build.clone(), ('I', true)),
            (tracked.clone(), ('M', false)),
            (ignored_file.clone(), ('I', true)),
        ]);

        assert!(path_is_ignored(&status, &build));
        assert!(path_is_ignored(&status, &nested));
        assert!(path_is_ignored(&status, &ignored_file));
        assert!(!path_is_ignored(&status, &sibling));
        assert!(
            !path_is_ignored(&status, &tracked),
            "自身非忽略条目覆盖祖先忽略继承"
        );
        assert!(!path_is_ignored(&status, &root));
    }
}

#[cfg(test)]
mod explorer_scale_tests {
    use super::explorer_render_window;

    /// 可见行窗口按缩放后的真实行高换算，占位与滚动范围不得漂移。
    #[test]
    fn render_window_uses_the_scaled_row_height() {
        crate::app_shell::ui_scale::set_ui_scale(1.0);
        assert_eq!(explorer_render_window(100, 0.0, 660.0), 0..70);
        crate::app_shell::ui_scale::set_ui_scale(1.5);
        assert_eq!(explorer_render_window(100, 0.0, 660.0), 0..60);
        crate::app_shell::ui_scale::set_ui_scale(1.0);
    }
}

#[cfg(test)]
mod explorer_link_tests {
    use super::{read_directory, verify_terminal_cwd};
    use slterm_path::CanonicalPath;

    fn create_junction(link: &std::path::Path, target: &std::path::Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "必须真实创建 NTFS junction");
    }

    /// 链接目录目标包含自身祖先时读取收敛为循环状态，不递归、不耗尽栈。
    #[test]
    fn directory_link_cycle_is_reported_without_reading() {
        let temp = tempfile::tempdir().unwrap();
        let root_path = temp.path().join("root");
        std::fs::create_dir(&root_path).unwrap();
        create_junction(&root_path.join("loop"), &root_path);

        let link = CanonicalPath::new(root_path.join("loop")).unwrap();
        let outcome = read_directory(&link).unwrap();
        assert!(outcome.cycle, "链接目标命中祖先必须报告循环");
        assert!(outcome.entries.is_empty(), "循环目录不得继续读取");
    }

    /// 硬链接不是 reparse point：按普通文件显示，编辑共享同一磁盘内容。
    #[test]
    fn hardlinks_are_regular_files_that_share_content() {
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("project");
        std::fs::create_dir(&project_path).unwrap();
        let original = project_path.join("original.txt");
        std::fs::write(&original, b"shared").unwrap();
        let hardlink = project_path.join("hardlink.txt");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/H"])
            .arg(&hardlink)
            .arg(&original)
            .status()
            .unwrap();
        assert!(status.success(), "必须真实创建 NTFS 硬链接");

        let root = CanonicalPath::new(dunce::canonicalize(&project_path).unwrap()).unwrap();
        let outcome = read_directory(&root).unwrap();
        let entry = outcome
            .entries
            .iter()
            .find(|entry| entry.path.as_path().ends_with("hardlink.txt"))
            .unwrap();
        assert_eq!(entry.kind, slterm_sidebar::FileTreeEntryKind::File);
        assert!(entry.link_target.is_none());

        std::fs::write(&hardlink, b"edited").unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"edited");
    }

    /// 终端 cwd 不随链接授权扩张：根外目标明确拒绝。
    #[test]
    fn terminal_cwd_through_a_link_outside_the_root_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("project");
        let outside_path = temp.path().join("outside");
        std::fs::create_dir(&project_path).unwrap();
        std::fs::create_dir(&outside_path).unwrap();
        create_junction(&project_path.join("linked"), &outside_path);

        let root = CanonicalPath::new(dunce::canonicalize(&project_path).unwrap()).unwrap();
        let cwd = CanonicalPath::new(project_path.join("linked")).unwrap();
        let resolver: std::sync::Arc<dyn crate::platform::document_paths::DocumentPathResolver> =
            std::sync::Arc::new(crate::platform::document_paths::SystemDocumentPathResolver);
        assert!(
            verify_terminal_cwd(&resolver, &root, &cwd).is_err(),
            "终端 cwd 不得经链接逃逸项目根"
        );
    }
}
