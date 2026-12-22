//! 文件树动作可用态策略：Explorer 与 Agent Files 共用同一判定与原因优先级。
//!
//! 优先级固定为：忙碌 > 能力拒绝 > 具体目标状态 > 通用不可用。
//! 策略只读内存事实，不访问磁盘、不读取剪贴板内容。

use std::collections::BTreeSet;

use slterm_path::CanonicalPath;
use slterm_sidebar::FileTreeEntryKind;

use super::menu::MenuAvailability;
use crate::i18n::Message;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileTreeAction {
    Activate,
    Open,
    OpenTerminal,
    NewFile,
    NewFolder,
    Rename,
    Delete,
    Copy,
    Cut,
    Paste,
    CopyAbsolutePath,
    CopyRelativePath,
    Refresh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FileTreeScope {
    Explorer,
    Agent {
        write_allowed: bool,
        terminal_allowed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileTreeActionFacts {
    pub kind: FileTreeEntryKind,
    pub is_root: bool,
    pub multi: bool,
    pub directory_available: bool,
    pub targets_empty: bool,
    pub clipboard_ready: bool,
    pub busy: bool,
}

/// 多选态唯一定义：选择集合大小严格大于 1。
pub(super) fn is_multi_selection(selection: &BTreeSet<CanonicalPath>) -> bool {
    selection.len() > 1
}

/// 行是否使用多选底色：仅多选态且属于集合。
pub(super) fn row_is_multi(selection: &BTreeSet<CanonicalPath>, path: &CanonicalPath) -> bool {
    is_multi_selection(selection) && selection.contains(path)
}

/// 可“打开”的文件类条目：普通文件与文件链接。
pub(super) fn is_openable_file(kind: FileTreeEntryKind) -> bool {
    matches!(kind, FileTreeEntryKind::File | FileTreeEntryKind::LinkFile)
}

/// 目标父目录：目录取自身，文件类取父级。
pub(super) fn target_directory(
    path: &CanonicalPath,
    kind: FileTreeEntryKind,
) -> Option<CanonicalPath> {
    if kind.is_directory() {
        Some(path.clone())
    } else {
        path.as_path()
            .parent()
            .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
    }
}

impl FileTreeActionFacts {
    /// 目标事实构造：目录可用性与目标集合是否为空统一派生。
    pub(super) fn for_target(
        kind: FileTreeEntryKind,
        is_root: bool,
        multi: bool,
        targets: &[CanonicalPath],
        directory: Option<&CanonicalPath>,
        clipboard_ready: bool,
        busy: bool,
    ) -> Self {
        Self {
            kind,
            is_root,
            multi,
            directory_available: directory.is_some(),
            targets_empty: targets.is_empty(),
            clipboard_ready,
            busy,
        }
    }

    /// 策略闭包：菜单逐项查询可用态时复用同一事实快照。
    pub(super) fn availability(
        self,
        scope: FileTreeScope,
    ) -> impl Fn(FileTreeAction) -> MenuAvailability {
        move |action| action_availability(scope, action, self)
    }
}

/// 动作不可用原因；可用时返回 None。
pub(super) fn action_unavailable_reason(
    scope: FileTreeScope,
    action: FileTreeAction,
    facts: FileTreeActionFacts,
) -> Option<Message> {
    match action_availability(scope, action, facts) {
        MenuAvailability::Available => None,
        MenuAvailability::Unavailable(reason) => Some(reason),
    }
}

/// 动作目标集合：多选态取完整集合并排序去重，单选态取当前行。
pub(super) fn selection_targets(
    selection: &BTreeSet<CanonicalPath>,
    selected: Option<&CanonicalPath>,
) -> Vec<CanonicalPath> {
    let mut targets: Vec<CanonicalPath> = if is_multi_selection(selection) {
        selection.iter().cloned().collect()
    } else {
        selected.cloned().into_iter().collect()
    };
    targets.sort();
    targets.dedup();
    targets
}

/// 右键命中规则：多选态命中集合内保留集合，集合外或非多选清空并收敛单选。
pub(super) fn retain_multi_selection_on_target(
    selection: &mut BTreeSet<CanonicalPath>,
    path: &CanonicalPath,
) {
    let keep_multi = is_multi_selection(selection) && selection.contains(path);
    if !keep_multi {
        selection.clear();
    }
}

/// Ctrl+单击切换成员；返回是否从集合中移除。
pub(super) fn toggle_multi_member(
    selection: &mut BTreeSet<CanonicalPath>,
    path: &CanonicalPath,
) -> bool {
    let removed = selection.remove(path);
    if !removed {
        selection.insert(path.clone());
    }
    removed
}

/// 可见行变化后裁剪多选集合并给出需要切换的当前行。
pub(super) fn reconcile_multi_selection(
    selection: &mut BTreeSet<CanonicalPath>,
    visible: &[CanonicalPath],
    current: Option<&CanonicalPath>,
) -> Option<CanonicalPath> {
    let visible_set = visible.iter().cloned().collect::<BTreeSet<_>>();
    selection.retain(|path| visible_set.contains(path));
    if selection.is_empty() {
        return None;
    }
    let current_member = current.is_some_and(|selected| selection.contains(selected));
    if current_member {
        return None;
    }
    visible
        .iter()
        .find(|path| selection.contains(*path))
        .cloned()
}

/// Ctrl+A：选中全部可见行；当前行必须属于集合，否则落到首个可见成员。
pub(super) fn select_all_visible(
    visible: &[CanonicalPath],
    current: Option<&CanonicalPath>,
) -> (BTreeSet<CanonicalPath>, Option<CanonicalPath>) {
    let selection = visible.iter().cloned().collect::<BTreeSet<_>>();
    let current = current
        .filter(|selected| selection.contains(*selected))
        .cloned()
        .or_else(|| {
            visible
                .iter()
                .find(|path| selection.contains(*path))
                .cloned()
        });
    (selection, current)
}

pub(super) fn action_availability(
    scope: FileTreeScope,
    action: FileTreeAction,
    facts: FileTreeActionFacts,
) -> MenuAvailability {
    use FileTreeAction as A;
    use MenuAvailability::{Available, Unavailable};

    let (explorer, write_allowed, terminal_allowed) = match scope {
        FileTreeScope::Explorer => (true, true, true),
        FileTreeScope::Agent {
            write_allowed,
            terminal_allowed,
        } => (false, write_allowed, terminal_allowed),
    };
    let generic = if explorer {
        Unavailable(Message::ExplorerMenuDisabled)
    } else {
        Unavailable(Message::SidebarAgentMenuDisabled)
    };
    let busy = Unavailable(Message::SidebarFileOperationBusy);
    let write_denied = Unavailable(Message::SidebarAgentMenuWriteDenied);
    let open_kind_allowed = is_openable_file(facts.kind);

    match action {
        A::Activate => {
            if facts.multi {
                generic
            } else {
                Available
            }
        }
        A::Open => {
            if facts.multi || !open_kind_allowed {
                generic
            } else {
                Available
            }
        }
        A::OpenTerminal => {
            if explorer {
                if facts.multi { generic } else { Available }
            } else if !terminal_allowed {
                Unavailable(Message::SidebarAgentMenuTerminalDenied)
            } else if facts.multi || !facts.directory_available {
                generic
            } else {
                Available
            }
        }
        A::NewFile | A::NewFolder => {
            if facts.busy {
                busy
            } else if !write_allowed {
                write_denied
            } else if (!explorer && facts.is_root) || !facts.directory_available {
                generic
            } else {
                Available
            }
        }
        A::Rename => {
            if facts.busy {
                busy
            } else if !write_allowed {
                write_denied
            } else if facts.multi || facts.is_root {
                generic
            } else {
                Available
            }
        }
        A::Delete => {
            if facts.busy {
                busy
            } else if !write_allowed {
                write_denied
            } else if facts.is_root || facts.targets_empty {
                generic
            } else {
                Available
            }
        }
        A::Copy | A::Cut => {
            if facts.busy {
                busy
            } else if facts.targets_empty {
                generic
            } else {
                Available
            }
        }
        A::Paste => {
            if facts.busy {
                busy
            } else if !write_allowed {
                write_denied
            } else if !explorer && facts.is_root {
                generic
            } else if !facts.clipboard_ready {
                if explorer {
                    Unavailable(Message::ExplorerClipboardEmpty)
                } else {
                    Unavailable(Message::SidebarAgentClipboardEmpty)
                }
            } else if !facts.directory_available {
                generic
            } else {
                Available
            }
        }
        A::CopyAbsolutePath => {
            if explorer && facts.targets_empty {
                generic
            } else {
                Available
            }
        }
        A::CopyRelativePath => {
            if explorer {
                if facts.targets_empty {
                    generic
                } else {
                    Available
                }
            } else if facts.is_root {
                Unavailable(Message::SidebarAgentMenuCopyRelativeDisabled)
            } else {
                Available
            }
        }
        A::Refresh => Available,
    }
}
