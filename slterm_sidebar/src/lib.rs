//! `slterm_sidebar` 提供纯文件树与侧栏状态。

#![forbid(unsafe_code)]

mod file_clipboard;
#[cfg(test)]
mod file_clipboard_tests;
mod file_tree;
#[cfg(test)]
mod file_tree_tests;
mod side_view_state;
#[cfg(test)]
mod side_view_state_tests;
mod sidebar_state;
#[cfg(test)]
mod sidebar_state_dto_tests;
#[cfg(test)]
mod sidebar_state_organization_tests;
#[cfg(test)]
mod sidebar_state_recovery_tests;
#[cfg(test)]
mod sidebar_state_tests;

pub use file_clipboard::{
    FileClipboard, FileClipboardItem, FileClipboardMode, PasteItem, PastePlan, PasteRejection,
    PasteRejectionReason, PasteTarget,
};
pub use file_tree::{
    DirectoryReadRequest, DirectoryStatus, FileTreeEntry, FileTreeEntryKind, FileTreeError,
    FileTreeModel, FileTreeRoot, FileTreeRow,
};
pub use side_view_state::{
    AGENT_FILES_STATE_VERSION, AgentFilesState, AgentHistoryProjectState, AgentHistoryState,
    AgentRootIdentity, AgentRootPath, CommitState, ExplorerProjectState, ExplorerState,
    SideViewPath, SideViewState, side_view_state_schema,
};
pub use sidebar_state::{
    ButtonMovement, ButtonPlacement, SideSlot, SidebarDtoError, SidebarError, SidebarRecovery,
    SidebarRecoveryError, SidebarRecoveryWarning, SidebarState, SidebarTransition,
};
