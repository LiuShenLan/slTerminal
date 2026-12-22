//! 文件树动作可用态策略：Explorer 与 Agent Files 共用同一判定与原因优先级。

use slterm_sidebar::FileTreeEntryKind;

use super::super::file_tree_actions::{
    FileTreeAction, FileTreeActionFacts, FileTreeScope, action_availability,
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
