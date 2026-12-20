//! 文件树动作可用态策略：Explorer 与 Agent Files 共用同一判定与原因优先级。

use std::collections::BTreeSet;

use slterm_path::CanonicalPath;
use slterm_sidebar::FileTreeEntryKind;

use super::super::file_tree_actions::{
    FileTreeAction, FileTreeActionFacts, FileTreeScope, action_availability, is_multi_selection,
};
use super::super::menu::MenuAvailability;
use crate::i18n::Message;

fn facts() -> FileTreeActionFacts {
    FileTreeActionFacts {
        kind: FileTreeEntryKind::File,
        is_root: false,
        multi: false,
        directory_available: true,
        targets_empty: false,
        clipboard_ready: true,
        busy: false,
    }
}

fn explorer(facts: FileTreeActionFacts, action: FileTreeAction) -> MenuAvailability {
    action_availability(FileTreeScope::Explorer, action, facts)
}

fn agent(
    facts: FileTreeActionFacts,
    action: FileTreeAction,
    write: bool,
    terminal: bool,
) -> MenuAvailability {
    action_availability(
        FileTreeScope::Agent {
            write_allowed: write,
            terminal_allowed: terminal,
        },
        action,
        facts,
    )
}

#[test]
fn explorer_single_file_policy_matches_the_action_matrix() {
    let facts = facts();
    for action in [
        FileTreeAction::Activate,
        FileTreeAction::Open,
        FileTreeAction::OpenTerminal,
        FileTreeAction::NewFile,
        FileTreeAction::NewFolder,
        FileTreeAction::Rename,
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
        FileTreeAction::Paste,
        FileTreeAction::CopyAbsolutePath,
        FileTreeAction::CopyRelativePath,
        FileTreeAction::Refresh,
    ] {
        assert_eq!(
            explorer(facts, action),
            MenuAvailability::Available,
            "Explorer 正常单选文件时动作必须可用: {action:?}"
        );
    }
}

#[test]
fn explorer_directory_and_broken_link_disable_open_only() {
    for kind in [
        FileTreeEntryKind::Directory,
        FileTreeEntryKind::LinkDirectory,
        FileTreeEntryKind::BrokenLink,
    ] {
        let mut facts = facts();
        facts.kind = kind;
        assert_eq!(
            explorer(facts, FileTreeAction::Open),
            MenuAvailability::Unavailable(Message::ExplorerMenuDisabled),
            "目录与损坏链接不得“打开”: {kind:?}"
        );
        assert_eq!(
            explorer(facts, FileTreeAction::OpenTerminal),
            MenuAvailability::Available,
            "单选在终端中打开保持可用: {kind:?}"
        );
        assert_eq!(
            explorer(facts, FileTreeAction::Rename),
            MenuAvailability::Available
        );
        assert_eq!(
            explorer(facts, FileTreeAction::Delete),
            MenuAvailability::Available
        );
    }
}

#[test]
fn explorer_multi_selection_blocks_single_target_actions() {
    let mut facts = facts();
    facts.multi = true;
    for action in [
        FileTreeAction::Open,
        FileTreeAction::OpenTerminal,
        FileTreeAction::Rename,
        FileTreeAction::Activate,
    ] {
        assert_eq!(
            explorer(facts, action),
            MenuAvailability::Unavailable(Message::ExplorerMenuDisabled),
            "多选态必须禁用单目标动作: {action:?}"
        );
    }
    for action in [
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
        FileTreeAction::Paste,
        FileTreeAction::CopyAbsolutePath,
        FileTreeAction::CopyRelativePath,
        FileTreeAction::NewFile,
    ] {
        assert_eq!(
            explorer(facts, action),
            MenuAvailability::Available,
            "多选态批量动作必须可用: {action:?}"
        );
    }
}

#[test]
fn explorer_busy_disables_write_and_clipboard_actions_with_priority() {
    let mut facts = facts();
    facts.busy = true;
    for action in [
        FileTreeAction::NewFile,
        FileTreeAction::NewFolder,
        FileTreeAction::Rename,
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
        FileTreeAction::Paste,
    ] {
        assert_eq!(
            explorer(facts, action),
            MenuAvailability::Unavailable(Message::SidebarFileOperationBusy),
            "忙碌优先于其他原因: {action:?}"
        );
    }
    assert_eq!(
        explorer(facts, FileTreeAction::Open),
        MenuAvailability::Available
    );
    assert_eq!(
        explorer(facts, FileTreeAction::OpenTerminal),
        MenuAvailability::Available
    );
    assert_eq!(
        explorer(facts, FileTreeAction::CopyAbsolutePath),
        MenuAvailability::Available
    );
    assert_eq!(
        explorer(facts, FileTreeAction::Refresh),
        MenuAvailability::Available
    );
}

#[test]
fn explorer_empty_targets_and_paste_reason_priority() {
    let mut facts = facts();
    facts.targets_empty = true;
    for action in [
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
        FileTreeAction::CopyAbsolutePath,
        FileTreeAction::CopyRelativePath,
    ] {
        assert_eq!(
            explorer(facts, action),
            MenuAvailability::Unavailable(Message::ExplorerMenuDisabled),
            "空目标集合必须显示通用不可用原因: {action:?}"
        );
    }

    let mut facts = self::facts();
    facts.clipboard_ready = false;
    facts.directory_available = false;
    assert_eq!(
        explorer(facts, FileTreeAction::Paste),
        MenuAvailability::Unavailable(Message::ExplorerClipboardEmpty),
        "剪贴板为空优先于目录不可用"
    );
    facts.busy = true;
    assert_eq!(
        explorer(facts, FileTreeAction::Paste),
        MenuAvailability::Unavailable(Message::SidebarFileOperationBusy),
        "忙碌优先于剪贴板为空"
    );
    facts.busy = false;
    facts.clipboard_ready = true;
    assert_eq!(
        explorer(facts, FileTreeAction::Paste),
        MenuAvailability::Unavailable(Message::ExplorerMenuDisabled)
    );

    facts.busy = true;
    facts.directory_available = false;
    assert_eq!(
        explorer(facts, FileTreeAction::NewFile),
        MenuAvailability::Unavailable(Message::SidebarFileOperationBusy)
    );
    facts.busy = false;
    assert_eq!(
        explorer(facts, FileTreeAction::NewFile),
        MenuAvailability::Unavailable(Message::ExplorerMenuDisabled)
    );

    let mut facts = self::facts();
    facts.is_root = true;
    assert_eq!(
        explorer(facts, FileTreeAction::Rename),
        MenuAvailability::Unavailable(Message::ExplorerMenuDisabled)
    );
    facts.busy = true;
    assert_eq!(
        explorer(facts, FileTreeAction::Rename),
        MenuAvailability::Unavailable(Message::SidebarFileOperationBusy),
        "根行重命名忙碌时仍优先忙碌原因"
    );
}

#[test]
fn agent_writable_single_file_policy_is_available() {
    let facts = facts();
    for action in [
        FileTreeAction::Activate,
        FileTreeAction::Open,
        FileTreeAction::OpenTerminal,
        FileTreeAction::NewFile,
        FileTreeAction::NewFolder,
        FileTreeAction::Rename,
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
        FileTreeAction::Paste,
        FileTreeAction::CopyAbsolutePath,
        FileTreeAction::CopyRelativePath,
        FileTreeAction::Refresh,
    ] {
        assert_eq!(
            agent(facts, action, true, true),
            MenuAvailability::Available,
            "Agent 正常写开启文件时动作必须可用: {action:?}"
        );
    }
}

#[test]
fn agent_read_only_root_and_terminal_capability_have_distinct_reasons() {
    let mut facts = facts();
    facts.kind = FileTreeEntryKind::Directory;
    for action in [
        FileTreeAction::NewFile,
        FileTreeAction::NewFolder,
        FileTreeAction::Rename,
        FileTreeAction::Delete,
        FileTreeAction::Paste,
    ] {
        assert_eq!(
            agent(facts, action, false, false),
            MenuAvailability::Unavailable(Message::SidebarAgentMenuWriteDenied),
            "只读根写动作必须显示未开启写入: {action:?}"
        );
    }
    for action in [FileTreeAction::Copy, FileTreeAction::Cut] {
        assert_eq!(
            agent(facts, action, false, false),
            MenuAvailability::Available,
            "只读根复制剪切仍可用: {action:?}"
        );
    }
    assert_eq!(
        agent(facts, FileTreeAction::OpenTerminal, false, false),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuTerminalDenied),
        "无终端能力必须显示终端拒绝"
    );
    assert_eq!(
        agent(facts, FileTreeAction::CopyAbsolutePath, false, false),
        MenuAvailability::Available,
        "复制绝对路径始终可用"
    );
    assert_eq!(
        agent(facts, FileTreeAction::CopyRelativePath, false, false),
        MenuAvailability::Available
    );
}

#[test]
fn agent_rename_delete_root_and_multi_use_generic_reason_after_capability() {
    let mut facts = facts();
    facts.is_root = true;
    for action in [FileTreeAction::Rename, FileTreeAction::Delete] {
        assert_eq!(
            agent(facts, action, true, true),
            MenuAvailability::Unavailable(Message::SidebarAgentMenuDisabled),
            "写开启的根行不得误报未开启写入: {action:?}"
        );
        assert_eq!(
            agent(facts, action, false, true),
            MenuAvailability::Unavailable(Message::SidebarAgentMenuWriteDenied),
            "未开启写入优先于通用原因: {action:?}"
        );
        facts.busy = true;
        assert_eq!(
            agent(facts, action, false, true),
            MenuAvailability::Unavailable(Message::SidebarFileOperationBusy),
            "忙碌优先于能力拒绝: {action:?}"
        );
        facts.busy = false;
    }

    let mut facts = self::facts();
    facts.is_root = true;
    assert_eq!(
        agent(facts, FileTreeAction::CopyRelativePath, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuCopyRelativeDisabled),
        "根行复制相对路径保持既有原因"
    );

    let mut facts = self::facts();
    facts.multi = true;
    assert_eq!(
        agent(facts, FileTreeAction::Rename, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuDisabled),
        "多选态重命名显示通用不可用"
    );
    assert_eq!(
        agent(facts, FileTreeAction::Open, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuDisabled)
    );
    assert_eq!(
        agent(facts, FileTreeAction::OpenTerminal, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuDisabled)
    );
    assert_eq!(
        agent(facts, FileTreeAction::Delete, true, true),
        MenuAvailability::Available,
        "多选删除仍可用"
    );
    assert_eq!(
        agent(facts, FileTreeAction::Copy, true, true),
        MenuAvailability::Available
    );
}

#[test]
fn agent_paste_priority_and_busy_rules_match_the_matrix() {
    let mut facts = facts();
    facts.directory_available = false;
    facts.clipboard_ready = false;
    assert_eq!(
        agent(facts, FileTreeAction::Paste, false, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuWriteDenied),
        "未开启写入优先于剪贴板为空"
    );
    assert_eq!(
        agent(facts, FileTreeAction::Paste, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentClipboardEmpty),
        "写开启且剪贴板为空必须显示剪贴板为空"
    );
    facts.clipboard_ready = true;
    assert_eq!(
        agent(facts, FileTreeAction::Paste, true, true),
        MenuAvailability::Unavailable(Message::SidebarAgentMenuDisabled)
    );
    facts.busy = true;
    assert_eq!(
        agent(facts, FileTreeAction::Paste, false, true),
        MenuAvailability::Unavailable(Message::SidebarFileOperationBusy)
    );
    for action in [
        FileTreeAction::NewFile,
        FileTreeAction::NewFolder,
        FileTreeAction::Rename,
        FileTreeAction::Delete,
        FileTreeAction::Copy,
        FileTreeAction::Cut,
    ] {
        assert_eq!(
            agent(facts, action, true, true),
            MenuAvailability::Unavailable(Message::SidebarFileOperationBusy),
            "Agent 忙碌必须优先: {action:?}"
        );
    }
    assert_eq!(
        agent(facts, FileTreeAction::CopyAbsolutePath, false, true),
        MenuAvailability::Available,
        "Agent 复制绝对路径始终可用"
    );
    assert_eq!(
        agent(facts, FileTreeAction::CopyRelativePath, false, true),
        MenuAvailability::Available,
        "非根复制相对路径始终可用"
    );
    assert_eq!(
        agent(facts, FileTreeAction::Refresh, false, false),
        MenuAvailability::Available
    );
}

#[test]
fn multi_selection_definition_is_strictly_greater_than_one() {
    let mut selection = BTreeSet::new();
    assert!(!is_multi_selection(&selection));
    selection.insert(CanonicalPath::new("C:/work/a.txt").unwrap());
    assert!(!is_multi_selection(&selection));
    selection.insert(CanonicalPath::new("C:/work/b.txt").unwrap());
    assert!(is_multi_selection(&selection));
}
