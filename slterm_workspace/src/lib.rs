//! `slterm_workspace` 提供稳定 ID、`ViewKey`、`ViewState`、布局 DTO 与关闭恢复的纯状态机。

#![forbid(unsafe_code)]

mod close;
#[cfg(test)]
mod close_tests;
mod diff_binding;
mod document_close;
mod identity;
mod panel;
mod project_layout;
#[cfg(test)]
mod project_layout_tests;
mod project_registry;
#[cfg(test)]
mod project_registry_tests;
mod project_snapshot;
#[cfg(test)]
mod project_snapshot_tests;
mod repository_dto;
mod side_view;
pub mod strict_json;
mod terminal_record;
mod view_key;
mod view_state;
pub use close::{
    CloseAbandonWarning, CloseAttempt, CloseCoordinator, CloseDecision, CloseEffect, CloseError,
    CloseIntent, CloseObject, CloseOutcome, ClosePhase, CloseScope, CloseStage, CloseTarget,
    validate_close_intent_scope,
};
pub use diff_binding::{
    DiffBindingError, diff_binding_from_canonical_json, diff_binding_to_canonical_json,
};
pub use document_close::{
    CloseViewsError, DocumentCloseError, close_views_and_collect, collect_document_close,
    documents_in_views, last_reference_dirty_documents,
};
pub use identity::{PanelGroupId, ProjectId, StableIdError, TerminalId};
pub use panel::{PanelId, PanelIdAllocator, PanelIdExhausted};
pub use project_layout::{
    LayoutDtoError, LayoutError, LogicalSize, PROJECT_LAYOUT_DTO_VERSION, PanelGroup, ProjectLayout,
};
pub use project_registry::{
    AddProjectOutcome, Project, ProjectLayoutEditError, ProjectRegistry, ProjectRegistryError,
    ProjectRootStatus,
};
pub use project_snapshot::{
    ClosedViews, NewTerminalSpec, ProjectCommandError, ProjectSnapshot, ProjectSnapshotError,
    SplitTerminalSpec,
};
pub use side_view::{SideViewId, UnknownSideViewId};
pub use terminal_record::{RunIntent, TerminalMetadata, TerminalRecord, TerminalRecordError};
pub use view_key::{ViewKey, ViewKeyError, ViewKeyKind};
pub use view_state::{
    InvalidViewState, ViewState, ViewStateDecodeError, ViewStateError, ViewStateRecovery,
    ViewStateRegistry, ViewStateRegistryError, ViewStateSchema, ViewStateScope,
};
