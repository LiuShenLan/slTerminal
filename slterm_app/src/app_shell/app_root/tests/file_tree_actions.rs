//! 文件树动作可用态策略：Explorer 与 Agent Files 共用同一判定与原因优先级。

use std::collections::BTreeSet;
use std::str::FromStr;

use slterm_path::CanonicalPath;
use slterm_sidebar::{
    FileClipboardItem, FileClipboardMode, FileTreeEntryKind, FileTreeRoot, PasteItem,
    PasteRejection, PasteRejectionReason,
};

use super::super::explorer::{
    FileTreeDomain, apply_cut_clipboard, operation_failure_message, paste_refresh_directories,
    push_parent_directory, summarize_paste_report,
};
use super::super::file_tree_actions::{
    FileTreeAction, FileTreeActionFacts, FileTreeScope, action_availability,
    action_unavailable_reason, is_multi_selection, is_openable_file, reconcile_multi_selection,
    retain_multi_selection_on_target, row_is_multi, select_all_visible, selection_targets,
    target_directory, toggle_multi_member,
};
use super::super::menu::MenuAvailability;
use crate::app_shell::file_operation_service::{FileOperationError, FileOperationFailure};
use crate::app_shell::paste_service::{PasteItemOutcome, PasteItemResult, PasteReport};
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

fn path(text: &str) -> CanonicalPath {
    CanonicalPath::new(text.to_owned()).unwrap()
}

/// 目标集合：多选全部参与且排序去重，单选只取当前行。
#[test]
fn selection_targets_follow_multi_definition_and_sort_unique() {
    let a = path("C:/tree/a");
    let b = path("C:/tree/b");
    let c = path("C:/tree/c");
    let single = BTreeSet::from([a.clone()]);
    assert!(!is_multi_selection(&single));
    assert_eq!(selection_targets(&single, Some(&a)), vec![a.clone()]);
    assert_eq!(
        selection_targets(&BTreeSet::new(), Some(&b)),
        vec![b.clone()]
    );
    assert!(selection_targets(&BTreeSet::new(), None).is_empty());

    let multi = BTreeSet::from([c.clone(), a.clone(), b.clone()]);
    assert!(is_multi_selection(&multi));
    assert_eq!(
        selection_targets(&multi, Some(&a)),
        vec![a.clone(), b.clone(), c.clone()]
    );
    assert!(row_is_multi(&multi, &a));
    assert!(!row_is_multi(&single, &a));
    assert!(!row_is_multi(&multi, &path("C:/tree/x")));
}

/// 可见性裁剪只保留可见成员，并把当前行切到首个可见成员。
#[test]
fn reconcile_multi_selection_prunes_hidden_and_restores_current_member() {
    let a = path("C:/tree/a");
    let b = path("C:/tree/b");
    let c = path("C:/tree/c");
    let d = path("C:/tree/d");
    let mut selection = BTreeSet::from([a.clone(), b.clone(), c.clone()]);
    let visible = vec![b.clone(), c.clone(), d.clone()];
    let next = reconcile_multi_selection(&mut selection, &visible, Some(&a));
    assert_eq!(selection, BTreeSet::from([b.clone(), c.clone()]));
    assert_eq!(next, Some(b.clone()));

    assert_eq!(
        reconcile_multi_selection(&mut selection, &visible, Some(&c)),
        None,
        "当前行已在集合内时不切换"
    );
    assert_eq!(
        reconcile_multi_selection(&mut selection, std::slice::from_ref(&d), Some(&c)),
        None
    );
    assert!(selection.is_empty());
}

/// Ctrl+A 选中全部可见行；当前行必须属于集合，否则落到首个可见行。
#[test]
fn select_all_visible_keeps_current_member_or_falls_back_to_first() {
    let a = path("C:/tree/a");
    let b = path("C:/tree/b");
    let c = path("C:/tree/c");
    let visible = vec![a.clone(), b.clone()];
    let (selection, current) = select_all_visible(&visible, Some(&b));
    assert_eq!(selection, BTreeSet::from([a.clone(), b.clone()]));
    assert_eq!(current, Some(b.clone()));

    let (_, current) = select_all_visible(&visible, Some(&c));
    assert_eq!(current, Some(a.clone()));
    let (_, current) = select_all_visible(&visible, None);
    assert_eq!(current, Some(a));
    let (selection, current) = select_all_visible(&[], Some(&c));
    assert!(selection.is_empty());
    assert_eq!(current, None);
}

/// 右键命中规则：仅多选态命中集合内保留集合，其余收敛单选。
#[test]
fn right_click_selection_retains_multi_only_for_inside_target() {
    let a = path("C:/tree/a");
    let b = path("C:/tree/b");
    let c = path("C:/tree/c");
    let mut selection = BTreeSet::from([a.clone(), b.clone()]);
    retain_multi_selection_on_target(&mut selection, &a);
    assert_eq!(selection, BTreeSet::from([a.clone(), b.clone()]));

    retain_multi_selection_on_target(&mut selection, &c);
    assert!(selection.is_empty(), "集合外右键收敛单选");

    let mut single = BTreeSet::from([a.clone()]);
    retain_multi_selection_on_target(&mut single, &a);
    assert!(single.is_empty(), "集合大小为 1 不属于多选态");
}

/// Ctrl 单击切换成员并返回是否移除。
#[test]
fn toggle_multi_member_inserts_then_removes() {
    let a = path("C:/tree/a");
    let mut selection = BTreeSet::new();
    assert!(!toggle_multi_member(&mut selection, &a));
    assert!(selection.contains(&a));
    assert!(toggle_multi_member(&mut selection, &a));
    assert!(selection.is_empty());
}

/// 目录目标取自身、文件目标取父目录；打开动作仅文件类可用。
#[test]
fn target_directory_and_openable_kind_match_tree_semantics() {
    let file = path("C:/tree/a.txt");
    let directory = path("C:/tree/dir");
    assert_eq!(
        target_directory(&file, FileTreeEntryKind::File),
        Some(path("C:/tree"))
    );
    assert_eq!(
        target_directory(&file, FileTreeEntryKind::LinkFile),
        Some(path("C:/tree"))
    );
    assert_eq!(
        target_directory(&directory, FileTreeEntryKind::Directory),
        Some(directory.clone())
    );
    assert_eq!(
        target_directory(&directory, FileTreeEntryKind::LinkDirectory),
        Some(directory)
    );
    for kind in [
        FileTreeEntryKind::File,
        FileTreeEntryKind::LinkFile,
        FileTreeEntryKind::Directory,
        FileTreeEntryKind::LinkDirectory,
        FileTreeEntryKind::BrokenLink,
    ] {
        assert_eq!(
            is_openable_file(kind),
            matches!(kind, FileTreeEntryKind::File | FileTreeEntryKind::LinkFile)
        );
    }
}

/// 事实构造派生目录可用性与目标空集，并给出与可用态一致的原因。
#[test]
fn action_facts_and_unavailable_reason_stay_single_source() {
    let facts = FileTreeActionFacts::for_target(
        FileTreeEntryKind::Directory,
        true,
        false,
        &[],
        None,
        true,
        false,
    );
    assert!(!facts.directory_available);
    assert!(facts.targets_empty);
    assert_eq!(
        action_unavailable_reason(FileTreeScope::Explorer, FileTreeAction::Open, facts),
        Some(Message::ExplorerMenuDisabled)
    );
    assert_eq!(
        action_unavailable_reason(FileTreeScope::Explorer, FileTreeAction::Refresh, facts),
        None
    );
}

/// 失败类别到两树文案的映射不携带底层错误文本。
#[test]
fn operation_failure_messages_map_both_domains() {
    use FileOperationFailure as F;
    let cases = [
        (
            F::Unauthorized,
            Message::ExplorerOpFailedPermission,
            Message::SidebarAgentOpFailedPermission,
        ),
        (
            F::PermissionDenied,
            Message::ExplorerOpFailedPermission,
            Message::SidebarAgentOpFailedPermission,
        ),
        (
            F::Changed,
            Message::ExplorerOpFailedChanged,
            Message::SidebarAgentOpFailedChanged,
        ),
        (
            F::Journal,
            Message::ExplorerOpFailedJournal,
            Message::SidebarAgentOpFailedJournal,
        ),
        (
            F::Unsupported,
            Message::ExplorerOpFailedUnsupported,
            Message::SidebarAgentOpFailedUnsupported,
        ),
        (
            F::RecycleBin,
            Message::ExplorerOpFailedRecycleBin,
            Message::SidebarAgentOpFailedRecycleBin,
        ),
        (
            F::Locked,
            Message::ExplorerOpFailedLocked,
            Message::SidebarAgentOpFailedLocked,
        ),
        (
            F::DiskFull,
            Message::ExplorerOpFailedDiskFull,
            Message::SidebarAgentOpFailedDiskFull,
        ),
        (
            F::PathMissing,
            Message::ExplorerOpFailedNotFound,
            Message::SidebarAgentOpFailedNotFound,
        ),
        (
            F::Other,
            Message::ExplorerOpFailed,
            Message::SidebarAgentOpFailed,
        ),
    ];
    for (failure, explorer, agent) in cases {
        assert_eq!(
            operation_failure_message(failure, FileTreeDomain::Explorer),
            explorer
        );
        assert_eq!(
            operation_failure_message(failure, FileTreeDomain::AgentFiles),
            agent
        );
    }
}

fn clipboard_item(name: &str) -> FileClipboardItem {
    FileClipboardItem {
        root: FileTreeRoot::Project(
            slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap(),
        ),
        path: path(&format!("C:/tree/{name}")),
        kind: FileTreeEntryKind::File,
    }
}

/// 粘贴回执汇总：取消零修改；失败计数含预检拒绝；未移动项与拒绝项都回到剪贴板。
#[test]
fn paste_report_summary_tracks_failures_and_remaining_items() {
    let a = clipboard_item("a.txt");
    let b = clipboard_item("b.txt");
    let c = clipboard_item("c.txt");
    let d = clipboard_item("d.txt");
    let e = clipboard_item("e.txt");
    let f = clipboard_item("f.txt");
    let item = |source: FileClipboardItem| PasteItem {
        target: path(&format!(
            "C:/target/{}",
            source.path.as_path().file_name().unwrap().to_string_lossy()
        )),
        source,
    };
    let report = PasteReport {
        cancelled: false,
        items: vec![
            PasteItemResult {
                item: item(a.clone()),
                outcome: PasteItemOutcome::Copied,
            },
            PasteItemResult {
                item: item(b.clone()),
                outcome: PasteItemOutcome::Moved,
            },
            PasteItemResult {
                item: item(c.clone()),
                outcome: PasteItemOutcome::Failed(FileOperationError::Changed),
            },
            PasteItemResult {
                item: item(d.clone()),
                outcome: PasteItemOutcome::NeedsAttention,
            },
            PasteItemResult {
                item: item(e.clone()),
                outcome: PasteItemOutcome::Skipped,
            },
        ],
        rejections: vec![PasteRejection {
            source: f.clone(),
            reason: PasteRejectionReason::InvalidSource,
        }],
    };
    let summary = summarize_paste_report(&report, 2).expect("非取消回执必须结算");
    assert_eq!(summary.failures, 4);
    assert_eq!(
        summary
            .remaining
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>(),
        vec![
            a.path.clone(),
            c.path.clone(),
            d.path.clone(),
            e.path.clone(),
            f.path.clone(),
        ]
    );
    let cancelled = PasteReport {
        cancelled: true,
        items: Vec::new(),
        rejections: Vec::new(),
    };
    assert!(summarize_paste_report(&cancelled, 0).is_none());

    let mut clipboard = None;
    apply_cut_clipboard(&mut clipboard, FileClipboardMode::Copy, vec![a.clone()]);
    assert!(clipboard.is_none(), "复制不修改剪贴板");
    apply_cut_clipboard(&mut clipboard, FileClipboardMode::Cut, vec![a]);
    assert_eq!(
        clipboard.as_ref().map(slterm_sidebar::FileClipboard::mode),
        Some(FileClipboardMode::Cut)
    );
    apply_cut_clipboard(&mut clipboard, FileClipboardMode::Cut, Vec::new());
    assert!(clipboard.is_none(), "剪切项全部移动后清空剪贴板");
}

/// 刷新目录与父目录收集去重且保持首次出现顺序。
#[test]
fn refresh_and_parent_directories_are_deduplicated() {
    let root = path("C:/tree");
    let dir = path("C:/tree/a");
    let nested = path("C:/tree/a/b.txt");
    let mut dirs = Vec::new();
    push_parent_directory(&mut dirs, &nested);
    push_parent_directory(&mut dirs, &nested);
    assert_eq!(dirs, vec![dir.clone()]);
    let refresh = paste_refresh_directories(vec![dir.clone()], root.clone());
    assert_eq!(refresh, vec![dir.clone(), root]);
    let refresh = paste_refresh_directories(vec![dir.clone()], dir.clone());
    assert_eq!(refresh, vec![dir]);
}
