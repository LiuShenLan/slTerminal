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
    /// 键盘 Enter 对单选行的激活（文件打开、目录展开、损坏链接提示）。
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
    let open_kind_allowed = matches!(
        facts.kind,
        FileTreeEntryKind::File | FileTreeEntryKind::LinkFile
    );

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
