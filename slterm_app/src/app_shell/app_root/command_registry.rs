//! 应用命令目录：请求、上下文快照与统一执行入口。

use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    Action, App, Context, DummyKeyboardMapper, KeyBinding, KeyBindingContextPredicate, Pixels,
    Point, Window,
};
use slterm_document::DocumentId;
use slterm_path::CanonicalPath;
use slterm_sidebar::{ButtonMovement, ButtonPlacement, SideSlot};
use slterm_split::SplitDirection;
use slterm_workspace::{
    CloseDecision, LogicalSize, PanelGroupId, PanelId, ProjectId, SideViewId, TerminalId,
    TerminalRecord, ViewKey,
};

use super::super::text_view::{
    CompleteEditor, FindEditor, FindNextEditor, FindPreviousEditor, GoToLineEditor, SaveAsFile,
    SaveFile, TEXT_VIEW_CONTEXT, TEXT_VIEW_SEARCH_CONTEXT, ToggleFoldEditor,
};
use super::agent_history::AgentHistoryRefresh;
use super::explorer::{
    ExplorerCancelInlineEdit, ExplorerCollapse, ExplorerCopySelected, ExplorerCutSelected,
    ExplorerDeleteSelected, ExplorerExpand, ExplorerOpenSelected, ExplorerPasteSelected,
    ExplorerRefresh, ExplorerRenameSelected, ExplorerSelectAll, ExplorerSelectFirst,
    ExplorerSelectLast, ExplorerSelectNext, ExplorerSelectPrevious,
};
use super::{
    ActivateAgentFiles, ActivateAgentHistory, ActivateCommit, ActivateExplorer, ActivateNav,
    ActivateSideButton, AddProject, AdjustSidebarRatioDown, AdjustSidebarRatioDownLarge,
    AdjustSidebarRatioUp, AdjustSidebarRatioUpLarge, AdjustSidebarWidthLeft,
    AdjustSidebarWidthLeftLarge, AdjustSidebarWidthRight, AdjustSidebarWidthRightLarge,
    AdjustSplitDown, AdjustSplitLeft, AdjustSplitRight, AdjustSplitUp, AppRoot, CloseActivePanel,
    CloseActiveTerminal, FocusActivityBar, FocusFirstSideButton, FocusLastSideButton,
    FocusNextPanel, FocusNextSideButton, FocusPreviousPanel, FocusPreviousSideButton, MoveProject,
    NewTerminal, OpenLayoutMenu, OpenSettings, OpenSideButtonMenu, ReconnectTerminal,
    RenameProject, ResetSidebarRatio, ResetSidebarWidth, ShowProjectInExplorer, SplitDown,
    SplitRight, ToggleSidebar, ZoomUiIn, ZoomUiOut, ZoomUiReset,
    commands::AppRootError,
    focus_manager::FocusError,
    sidebar::{SideButtonCommand, SideButtonNavigation, SidebarGeometryCommand},
};
use gpui_component::input::{
    Copy as InputCopy, Paste as InputPaste, Redo as InputRedo, SelectAll as InputSelectAll,
    Undo as InputUndo,
};

macro_rules! command_ids {
    ($($variant:ident => $slug:literal),+ $(,)?) => {
        /// 统一目录中的封闭命令。
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
        pub(crate) enum CommandId {
            $( $variant, )+
        }

        impl CommandId {
            pub(crate) const ALL: [Self; [$(stringify!($variant)),+].len()] =
                [ $( Self::$variant, )+ ];

            /// 持久键位使用的稳定 slug；不得随枚举顺序变化。
            pub(crate) const fn slug(self) -> &'static str {
                match self {
                    $( Self::$variant => $slug, )+
                }
            }

            pub(crate) fn from_slug(slug: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|id| id.slug() == slug)
            }
        }
    };
}

#[rustfmt::skip]
command_ids! {
    NewTerminal => "command.new-terminal",
    SplitRight => "command.split-right",
    SplitDown => "command.split-down",
    CloseActiveTerminal => "command.close-active-terminal",
    CloseActivePanel => "command.close-active-panel",
    ReconnectTerminal => "command.reconnect-terminal",
    CloseOtherViews => "command.close-other-views",
    CloseAllViews => "command.close-all-views",
    FocusNextPanel => "command.focus-next-panel",
    FocusPreviousPanel => "command.focus-previous-panel",
    OpenLayoutMenu => "command.open-layout-menu",
    OpenSettings => "command.open-settings",
    ZoomUiIn => "command.zoom-ui-in",
    ZoomUiOut => "command.zoom-ui-out",
    ZoomUiReset => "command.zoom-ui-reset",
    AddProject => "command.add-project",
    MoveView => "command.move-view",
    MergeGroups => "command.merge-groups",
    SplitView => "command.split-view",
    ResizeSplitLeft => "command.resize-split-left",
    ResizeSplitRight => "command.resize-split-right",
    ResizeSplitUp => "command.resize-split-up",
    ResizeSplitDown => "command.resize-split-down",
    FocusSplitDivider => "command.focus-split-divider",
    RemoveProject => "command.remove-project",
    RenameProject => "command.rename-project",
    MoveProject => "command.move-project",
    ShowProjectInExplorer => "command.show-project-in-explorer",
    ActivateNavView => "command.activate-nav-view",
    ActivateExplorerView => "command.activate-explorer-view",
    ActivateCommitView => "command.activate-commit-view",
    ActivateAgentHistoryView => "command.activate-agent-history-view",
    ActivateAgentFilesView => "command.activate-agent-files-view",
    ToggleSidebar => "command.toggle-sidebar",
    FocusActivityBar => "command.focus-activity-bar",
    FocusNextSideButton => "command.focus-next-side-button",
    FocusPreviousSideButton => "command.focus-previous-side-button",
    FocusFirstSideButton => "command.focus-first-side-button",
    FocusLastSideButton => "command.focus-last-side-button",
    ActivateSideButton => "command.activate-side-button",
    OpenSideButtonMenu => "command.open-side-button-menu",
    AdjustSidebarWidthLeft => "command.adjust-sidebar-width-left",
    AdjustSidebarWidthRight => "command.adjust-sidebar-width-right",
    AdjustSidebarWidthLeftLarge => "command.adjust-sidebar-width-left-large",
    AdjustSidebarWidthRightLarge => "command.adjust-sidebar-width-right-large",
    ResetSidebarWidth => "command.reset-sidebar-width",
    AdjustSidebarRatioUp => "command.adjust-sidebar-ratio-up",
    AdjustSidebarRatioDown => "command.adjust-sidebar-ratio-down",
    AdjustSidebarRatioUpLarge => "command.adjust-sidebar-ratio-up-large",
    AdjustSidebarRatioDownLarge => "command.adjust-sidebar-ratio-down-large",
    ResetSidebarRatio => "command.reset-sidebar-ratio",
    ReorderSideButton => "command.reorder-side-button",
    MoveSideButtonToOtherSlot => "command.move-side-button-to-other-slot",
    MoveSideButtonToSlot => "command.move-side-button-to-slot",
    RestoreHiddenSideButtons => "command.restore-hidden-side-buttons",
    HideSideButton => "command.hide-side-button",
    ResetSideButtonOrder => "command.reset-side-button-order",
    EditorSave => "command.editor-save",
    EditorSaveAs => "command.editor-save-as",
    EditorFind => "command.editor-find",
    EditorFindNext => "command.editor-find-next",
    EditorFindPrevious => "command.editor-find-previous",
    EditorCopy => "command.editor-copy",
    EditorPaste => "command.editor-paste",
    EditorUndo => "command.editor-undo",
    EditorRedo => "command.editor-redo",
    EditorSelectAll => "command.editor-select-all",
    EditorGoToLine => "command.editor-go-to-line",
    EditorToggleFold => "command.editor-toggle-fold",
    EditorComplete => "command.editor-complete",
    ExplorerRename => "command.explorer-rename",
    ExplorerOpen => "command.explorer-open",
    ExplorerCancelEdit => "command.explorer-cancel-edit",
    ExplorerDelete => "command.explorer-delete",
    ExplorerRefresh => "command.explorer-refresh",
    ExplorerCopy => "command.explorer-copy",
    ExplorerCut => "command.explorer-cut",
    ExplorerPaste => "command.explorer-paste",
    ExplorerSelectAll => "command.explorer-select-all",
    ExplorerSelectPrevious => "command.explorer-select-previous",
    ExplorerSelectNext => "command.explorer-select-next",
    ExplorerSelectFirst => "command.explorer-select-first",
    ExplorerSelectLast => "command.explorer-select-last",
    ExplorerCollapse => "command.explorer-collapse",
    ExplorerExpand => "command.explorer-expand",
    AgentHistoryRefresh => "command.agent-history-refresh",
}

/// 命令来源只用于表达入口，不改变领域规则。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CommandSource {
    Keyboard,
    Application,
    Pointer,
    Menu,
}

/// 当前终端命令都作用于执行时的聚焦上下文。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum CommandTarget {
    Focused,
    #[allow(dead_code)] // 导航与快捷入口按稳定身份构造该目标。
    Project(ProjectId),
    SideView(SideViewId),
    SideButton(SideViewId),
    SidebarWidthDivider,
    SidebarRatioDivider,
}

/// 执行前冻结的上下文；不作为第二份布局或焦点事实源。
#[derive(Clone, Debug)]
pub(crate) struct CommandContext {
    pub(crate) active_project: Option<ProjectId>,
    pub(crate) focused_view: Option<ViewKey>,
    pub(crate) focused_terminal: Option<TerminalId>,
    pub(crate) focused_side_button: Option<SideViewId>,
    pub(crate) modal: bool,
}

/// 可选命令参数；无参数命令必须拒绝非空载荷。
#[derive(Clone, Debug)]
pub(crate) enum CommandParameters {
    NewTerminal {
        shell: CanonicalPath,
        project_root: Option<CanonicalPath>,
        cwd: Option<CanonicalPath>,
    },
    Split {
        ratio: f32,
        viewport: LogicalSize,
        shell: CanonicalPath,
    },
    MoveView {
        view: ViewKey,
        target_group: PanelGroupId,
        target_index: usize,
    },
    MergeGroups {
        source_group: PanelGroupId,
        target_group: PanelGroupId,
    },
    SplitView {
        view: ViewKey,
        target_group: PanelGroupId,
        direction: SplitDirection,
        ratio: f32,
        viewport: LogicalSize,
    },
    ResizeSplit {
        path: Vec<bool>,
        ratio: f32,
        viewport: LogicalSize,
    },
    FocusSplitDivider {
        path: Vec<bool>,
    },
    CloseGroup {
        group_id: PanelGroupId,
        document_decisions: BTreeMap<DocumentId, CloseDecision>,
    },
    #[allow(dead_code)] // 导航树选中项入口由导航视图接线。
    RenameProject {
        name: String,
    },
    #[allow(dead_code)] // 导航树选中项入口由导航视图接线。
    MoveProject {
        new_index: usize,
    },
    SideButtonMovement(ButtonMovement),
    SideButtonPlacement {
        slot: SideSlot,
        placement: ButtonPlacement,
        open_if_empty: bool,
    },
    SideButtonMenuPosition(Point<Pixels>),
}

/// 菜单、键盘与设置共用的命令请求。
#[derive(Clone, Debug)]
pub(crate) struct CommandRequest {
    pub(crate) id: CommandId,
    pub(crate) source: CommandSource,
    pub(crate) target: CommandTarget,
    pub(crate) context: CommandContext,
    pub(crate) parameters: Option<CommandParameters>,
}

/// 命令执行结果保留各命令的既有返回身份。
#[derive(Clone, Debug)]
pub(crate) enum CommandOutcome {
    TerminalPanel(PanelId),
    TerminalClosed(TerminalRecord),
    Completed,
}

pub(crate) struct CommandRegistry;

/// 命令的默认绑定与 GPUI action 映射只在目录登记一次。
pub(crate) struct CommandDefinition {
    pub(crate) id: CommandId,
    pub(crate) target: CommandTarget,
    pub(crate) keystroke: &'static str,
    pub(crate) context: Option<&'static str>,
    action: fn() -> Box<dyn Action>,
}

macro_rules! command_def {
    ($id:expr, $target:expr, $keystroke:literal, $context:expr, $action:ident) => {
        CommandDefinition {
            id: $id,
            target: $target,
            keystroke: $keystroke,
            context: $context,
            action: || Box::new($action),
        }
    };
}

#[rustfmt::skip]
const APPLICATION_DEFINITIONS: [CommandDefinition; 8] = [
    command_def!(CommandId::OpenSettings, CommandTarget::Focused, "ctrl-,", None, OpenSettings),
    command_def!(CommandId::ZoomUiIn, CommandTarget::Focused, "ctrl-=", None, ZoomUiIn),
    command_def!(CommandId::ZoomUiOut, CommandTarget::Focused, "ctrl--", None, ZoomUiOut),
    command_def!(CommandId::ZoomUiReset, CommandTarget::Focused, "ctrl-0", None, ZoomUiReset),
    command_def!(CommandId::AddProject, CommandTarget::Focused, "ctrl-alt-o", None, AddProject),
    // 无默认键：仅进入命令目录供用户显式绑定。
    command_def!(CommandId::RenameProject, CommandTarget::Focused, "", None, RenameProject),
    command_def!(CommandId::MoveProject, CommandTarget::Focused, "", None, MoveProject),
    command_def!(CommandId::ShowProjectInExplorer, CommandTarget::Focused, "", None, ShowProjectInExplorer),
];

#[rustfmt::skip]
const TERMINAL_DEFINITIONS: [CommandDefinition; 6] = [
    command_def!(CommandId::NewTerminal, CommandTarget::Focused, "ctrl-shift-t", None, NewTerminal),
    command_def!(CommandId::SplitRight, CommandTarget::Focused, "ctrl-shift-d", None, SplitRight),
    command_def!(CommandId::SplitDown, CommandTarget::Focused, "ctrl-shift-s", None, SplitDown),
    command_def!(CommandId::CloseActiveTerminal, CommandTarget::Focused, "ctrl-shift-w", None, CloseActiveTerminal),
    command_def!(CommandId::CloseActivePanel, CommandTarget::Focused, "ctrl-w", None, CloseActivePanel),
    command_def!(CommandId::ReconnectTerminal, CommandTarget::Focused, "ctrl-shift-r", None, ReconnectTerminal),
];

#[rustfmt::skip]
const PANEL_DEFINITIONS: [CommandDefinition; 2] = [
    command_def!(CommandId::FocusNextPanel, CommandTarget::Focused, "ctrl-tab", None, FocusNextPanel),
    command_def!(CommandId::FocusPreviousPanel, CommandTarget::Focused, "ctrl-shift-tab", None, FocusPreviousPanel),
];

#[rustfmt::skip]
const LAYOUT_DEFINITIONS: [CommandDefinition; 5] = [
    command_def!(CommandId::OpenLayoutMenu, CommandTarget::Focused, "shift-f10", Some(super::layout::PROJECT_LAYOUT_KEY_CONTEXT), OpenLayoutMenu),
    command_def!(CommandId::ResizeSplitLeft, CommandTarget::Focused, "left", Some(super::layout::SPLIT_DIVIDER_KEY_CONTEXT), AdjustSplitLeft),
    command_def!(CommandId::ResizeSplitRight, CommandTarget::Focused, "right", Some(super::layout::SPLIT_DIVIDER_KEY_CONTEXT), AdjustSplitRight),
    command_def!(CommandId::ResizeSplitUp, CommandTarget::Focused, "up", Some(super::layout::SPLIT_DIVIDER_KEY_CONTEXT), AdjustSplitUp),
    command_def!(CommandId::ResizeSplitDown, CommandTarget::Focused, "down", Some(super::layout::SPLIT_DIVIDER_KEY_CONTEXT), AdjustSplitDown),
];

#[rustfmt::skip]
const SIDEBAR_DEFINITIONS: [CommandDefinition; 24] = [
    command_def!(CommandId::ToggleSidebar, CommandTarget::Focused, "ctrl-shift-b", None, ToggleSidebar),
    command_def!(CommandId::ActivateNavView, CommandTarget::SideView(SideViewId::Nav), "ctrl-shift-n", None, ActivateNav),
    command_def!(CommandId::ActivateExplorerView, CommandTarget::SideView(SideViewId::Explorer), "ctrl-shift-e", None, ActivateExplorer),
    command_def!(CommandId::ActivateCommitView, CommandTarget::SideView(SideViewId::Commit), "ctrl-shift-g", None, ActivateCommit),
    command_def!(CommandId::ActivateAgentHistoryView, CommandTarget::SideView(SideViewId::AgentHistory), "ctrl-shift-h", None, ActivateAgentHistory),
    command_def!(CommandId::ActivateAgentFilesView, CommandTarget::SideView(SideViewId::AgentFiles), "ctrl-shift-i", None, ActivateAgentFiles),
    command_def!(CommandId::FocusActivityBar, CommandTarget::Focused, "ctrl-shift-l", None, FocusActivityBar),
    command_def!(CommandId::FocusNextSideButton, CommandTarget::Focused, "down", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), FocusNextSideButton),
    command_def!(CommandId::FocusPreviousSideButton, CommandTarget::Focused, "up", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), FocusPreviousSideButton),
    command_def!(CommandId::FocusFirstSideButton, CommandTarget::Focused, "home", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), FocusFirstSideButton),
    command_def!(CommandId::FocusLastSideButton, CommandTarget::Focused, "end", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), FocusLastSideButton),
    command_def!(CommandId::OpenSideButtonMenu, CommandTarget::Focused, "shift-f10", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), OpenSideButtonMenu),
    command_def!(CommandId::ActivateSideButton, CommandTarget::Focused, "enter", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), ActivateSideButton),
    command_def!(CommandId::ActivateSideButton, CommandTarget::Focused, "space", Some(super::sidebar::ACTIVITY_BAR_KEY_CONTEXT), ActivateSideButton),
    command_def!(CommandId::AdjustSidebarWidthLeft, CommandTarget::SidebarWidthDivider, "left", Some(super::sidebar::SIDEBAR_WIDTH_KEY_CONTEXT), AdjustSidebarWidthLeft),
    command_def!(CommandId::AdjustSidebarWidthRight, CommandTarget::SidebarWidthDivider, "right", Some(super::sidebar::SIDEBAR_WIDTH_KEY_CONTEXT), AdjustSidebarWidthRight),
    command_def!(CommandId::AdjustSidebarWidthLeftLarge, CommandTarget::SidebarWidthDivider, "shift-left", Some(super::sidebar::SIDEBAR_WIDTH_KEY_CONTEXT), AdjustSidebarWidthLeftLarge),
    command_def!(CommandId::AdjustSidebarWidthRightLarge, CommandTarget::SidebarWidthDivider, "shift-right", Some(super::sidebar::SIDEBAR_WIDTH_KEY_CONTEXT), AdjustSidebarWidthRightLarge),
    command_def!(CommandId::ResetSidebarWidth, CommandTarget::SidebarWidthDivider, "enter", Some(super::sidebar::SIDEBAR_WIDTH_KEY_CONTEXT), ResetSidebarWidth),
    command_def!(CommandId::AdjustSidebarRatioUp, CommandTarget::SidebarRatioDivider, "up", Some(super::sidebar::SIDEBAR_RATIO_KEY_CONTEXT), AdjustSidebarRatioUp),
    command_def!(CommandId::AdjustSidebarRatioDown, CommandTarget::SidebarRatioDivider, "down", Some(super::sidebar::SIDEBAR_RATIO_KEY_CONTEXT), AdjustSidebarRatioDown),
    command_def!(CommandId::AdjustSidebarRatioUpLarge, CommandTarget::SidebarRatioDivider, "shift-up", Some(super::sidebar::SIDEBAR_RATIO_KEY_CONTEXT), AdjustSidebarRatioUpLarge),
    command_def!(CommandId::AdjustSidebarRatioDownLarge, CommandTarget::SidebarRatioDivider, "shift-down", Some(super::sidebar::SIDEBAR_RATIO_KEY_CONTEXT), AdjustSidebarRatioDownLarge),
    command_def!(CommandId::ResetSidebarRatio, CommandTarget::SidebarRatioDivider, "enter", Some(super::sidebar::SIDEBAR_RATIO_KEY_CONTEXT), ResetSidebarRatio),
];

/// 其他模块已注册的键位：只进入快捷键页与覆盖应用，不重复注册默认绑定。
#[rustfmt::skip]
const EXTERNAL_DEFINITIONS: [CommandDefinition; 35] = [
    command_def!(CommandId::EditorSave, CommandTarget::Focused, "ctrl-s", Some(TEXT_VIEW_CONTEXT), SaveFile),
    command_def!(CommandId::EditorSaveAs, CommandTarget::Focused, "ctrl-shift-s", Some(TEXT_VIEW_CONTEXT), SaveAsFile),
    command_def!(CommandId::EditorCopy, CommandTarget::Focused, "ctrl-c", Some(TEXT_VIEW_CONTEXT), InputCopy),
    command_def!(CommandId::EditorCopy, CommandTarget::Focused, "ctrl-shift-c", Some(TEXT_VIEW_CONTEXT), InputCopy),
    command_def!(CommandId::EditorPaste, CommandTarget::Focused, "ctrl-v", Some(TEXT_VIEW_CONTEXT), InputPaste),
    command_def!(CommandId::EditorPaste, CommandTarget::Focused, "ctrl-shift-v", Some(TEXT_VIEW_CONTEXT), InputPaste),
    command_def!(CommandId::EditorUndo, CommandTarget::Focused, "ctrl-z", Some(TEXT_VIEW_CONTEXT), InputUndo),
    command_def!(CommandId::EditorRedo, CommandTarget::Focused, "ctrl-y", Some(TEXT_VIEW_CONTEXT), InputRedo),
    command_def!(CommandId::EditorRedo, CommandTarget::Focused, "ctrl-shift-z", Some(TEXT_VIEW_CONTEXT), InputRedo),
    command_def!(CommandId::EditorSelectAll, CommandTarget::Focused, "ctrl-a", Some(TEXT_VIEW_CONTEXT), InputSelectAll),
    command_def!(CommandId::EditorFind, CommandTarget::Focused, "ctrl-f", Some(TEXT_VIEW_CONTEXT), FindEditor),
    command_def!(CommandId::EditorFind, CommandTarget::Focused, "ctrl-f", Some(TEXT_VIEW_SEARCH_CONTEXT), FindEditor),
    command_def!(CommandId::EditorFindNext, CommandTarget::Focused, "f3", Some(TEXT_VIEW_CONTEXT), FindNextEditor),
    command_def!(CommandId::EditorFindNext, CommandTarget::Focused, "f3", Some(TEXT_VIEW_SEARCH_CONTEXT), FindNextEditor),
    command_def!(CommandId::EditorFindPrevious, CommandTarget::Focused, "shift-f3", Some(TEXT_VIEW_CONTEXT), FindPreviousEditor),
    command_def!(CommandId::EditorFindPrevious, CommandTarget::Focused, "shift-f3", Some(TEXT_VIEW_SEARCH_CONTEXT), FindPreviousEditor),
    command_def!(CommandId::EditorGoToLine, CommandTarget::Focused, "ctrl-alt-g", Some(TEXT_VIEW_CONTEXT), GoToLineEditor),
    command_def!(CommandId::EditorToggleFold, CommandTarget::Focused, "ctrl-shift-[", Some(TEXT_VIEW_CONTEXT), ToggleFoldEditor),
    command_def!(CommandId::EditorComplete, CommandTarget::Focused, "ctrl-space", Some(TEXT_VIEW_CONTEXT), CompleteEditor),
    command_def!(CommandId::ExplorerRename, CommandTarget::Focused, "f2", Some(super::EXPLORER_KEY_CONTEXT), ExplorerRenameSelected),
    command_def!(CommandId::ExplorerOpen, CommandTarget::Focused, "enter", Some(super::EXPLORER_KEY_CONTEXT), ExplorerOpenSelected),
    command_def!(CommandId::ExplorerCancelEdit, CommandTarget::Focused, "escape", Some(super::EXPLORER_KEY_CONTEXT), ExplorerCancelInlineEdit),
    command_def!(CommandId::ExplorerDelete, CommandTarget::Focused, "delete", Some(super::EXPLORER_KEY_CONTEXT), ExplorerDeleteSelected),
    command_def!(CommandId::ExplorerRefresh, CommandTarget::Focused, "f5", Some(super::EXPLORER_KEY_CONTEXT), ExplorerRefresh),
    command_def!(CommandId::AgentHistoryRefresh, CommandTarget::Focused, "f5", Some(super::AGENT_HISTORY_KEY_CONTEXT), AgentHistoryRefresh),
    command_def!(CommandId::ExplorerCopy, CommandTarget::Focused, "ctrl-c", Some(super::EXPLORER_KEY_CONTEXT), ExplorerCopySelected),
    command_def!(CommandId::ExplorerCut, CommandTarget::Focused, "ctrl-x", Some(super::EXPLORER_KEY_CONTEXT), ExplorerCutSelected),
    command_def!(CommandId::ExplorerPaste, CommandTarget::Focused, "ctrl-v", Some(super::EXPLORER_KEY_CONTEXT), ExplorerPasteSelected),
    command_def!(CommandId::ExplorerSelectAll, CommandTarget::Focused, "ctrl-a", Some(super::EXPLORER_KEY_CONTEXT), ExplorerSelectAll),
    command_def!(CommandId::ExplorerSelectPrevious, CommandTarget::Focused, "up", Some(super::EXPLORER_KEY_CONTEXT), ExplorerSelectPrevious),
    command_def!(CommandId::ExplorerSelectNext, CommandTarget::Focused, "down", Some(super::EXPLORER_KEY_CONTEXT), ExplorerSelectNext),
    command_def!(CommandId::ExplorerSelectFirst, CommandTarget::Focused, "home", Some(super::EXPLORER_KEY_CONTEXT), ExplorerSelectFirst),
    command_def!(CommandId::ExplorerSelectLast, CommandTarget::Focused, "end", Some(super::EXPLORER_KEY_CONTEXT), ExplorerSelectLast),
    command_def!(CommandId::ExplorerCollapse, CommandTarget::Focused, "left", Some(super::EXPLORER_KEY_CONTEXT), ExplorerCollapse),
    command_def!(CommandId::ExplorerExpand, CommandTarget::Focused, "right", Some(super::EXPLORER_KEY_CONTEXT), ExplorerExpand),
];

/// 快捷键页分组；只表达目录来源，不是持久身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutGroup {
    Global,
    Terminal,
    Layout,
    Sidebar,
    Editor,
    Files,
}

impl ShortcutGroup {
    pub(crate) const ALL: [Self; 6] = [
        Self::Global,
        Self::Terminal,
        Self::Layout,
        Self::Sidebar,
        Self::Editor,
        Self::Files,
    ];

    pub(crate) const fn message(self) -> crate::i18n::Message {
        use crate::i18n::Message;
        match self {
            Self::Global => Message::SettingsShortcutsGroupGlobal,
            Self::Terminal => Message::SettingsShortcutsGroupTerminal,
            Self::Layout => Message::SettingsShortcutsGroupLayout,
            Self::Sidebar => Message::SettingsShortcutsGroupSidebar,
            Self::Editor => Message::SettingsShortcutsGroupEditor,
            Self::Files => Message::SettingsShortcutsGroupFiles,
        }
    }
}

impl CommandId {
    /// 命令显示名经 typed i18n；快捷键页与后续录制共用同一标签。
    pub(crate) const fn label_message(self) -> Option<crate::i18n::Message> {
        use crate::i18n::Message;
        match self {
            Self::OpenSettings => Some(Message::SettingsShortcutsOpenSettings),
            Self::ZoomUiIn => Some(Message::SettingsShortcutsZoomUiIn),
            Self::ZoomUiOut => Some(Message::SettingsShortcutsZoomUiOut),
            Self::ZoomUiReset => Some(Message::SettingsShortcutsZoomUiReset),
            Self::AddProject => Some(Message::SettingsShortcutsAddProject),
            Self::RenameProject => Some(Message::SettingsShortcutsRenameProject),
            Self::MoveProject => Some(Message::SettingsShortcutsMoveProject),
            Self::ShowProjectInExplorer => Some(Message::SettingsShortcutsShowProjectInExplorer),
            Self::NewTerminal => Some(Message::SettingsShortcutsNewTerminal),
            Self::SplitRight => Some(Message::SettingsShortcutsSplitRight),
            Self::SplitDown => Some(Message::SettingsShortcutsSplitDown),
            Self::CloseActiveTerminal => Some(Message::SettingsShortcutsCloseActiveTerminal),
            Self::CloseActivePanel => Some(Message::SettingsShortcutsCloseActivePanel),
            Self::ReconnectTerminal => Some(Message::SettingsShortcutsReconnectTerminal),
            Self::FocusNextPanel => Some(Message::SettingsShortcutsFocusNextPanel),
            Self::FocusPreviousPanel => Some(Message::SettingsShortcutsFocusPreviousPanel),
            Self::OpenLayoutMenu => Some(Message::SettingsShortcutsOpenLayoutMenu),
            Self::ResizeSplitLeft => Some(Message::SettingsShortcutsResizeSplitLeft),
            Self::ResizeSplitRight => Some(Message::SettingsShortcutsResizeSplitRight),
            Self::ResizeSplitUp => Some(Message::SettingsShortcutsResizeSplitUp),
            Self::ResizeSplitDown => Some(Message::SettingsShortcutsResizeSplitDown),
            Self::ToggleSidebar => Some(Message::SettingsShortcutsToggleSidebar),
            Self::ActivateNavView => Some(Message::SidebarViewNav),
            Self::ActivateExplorerView => Some(Message::SidebarViewExplorer),
            Self::ActivateCommitView => Some(Message::SidebarViewCommit),
            Self::ActivateAgentHistoryView => Some(Message::SidebarViewAgentHistory),
            Self::ActivateAgentFilesView => Some(Message::SidebarViewAgentFiles),
            Self::FocusActivityBar => Some(Message::SettingsShortcutsFocusActivityBar),
            Self::FocusNextSideButton => Some(Message::SettingsShortcutsFocusNextSideButton),
            Self::FocusPreviousSideButton => {
                Some(Message::SettingsShortcutsFocusPreviousSideButton)
            }
            Self::FocusFirstSideButton => Some(Message::SettingsShortcutsFocusFirstSideButton),
            Self::FocusLastSideButton => Some(Message::SettingsShortcutsFocusLastSideButton),
            Self::OpenSideButtonMenu => Some(Message::SettingsShortcutsOpenSideButtonMenu),
            Self::ActivateSideButton => Some(Message::SettingsShortcutsActivateSideButton),
            Self::AdjustSidebarWidthLeft => Some(Message::SettingsShortcutsAdjustSidebarWidthLeft),
            Self::AdjustSidebarWidthRight => {
                Some(Message::SettingsShortcutsAdjustSidebarWidthRight)
            }
            Self::AdjustSidebarWidthLeftLarge => {
                Some(Message::SettingsShortcutsAdjustSidebarWidthLeftLarge)
            }
            Self::AdjustSidebarWidthRightLarge => {
                Some(Message::SettingsShortcutsAdjustSidebarWidthRightLarge)
            }
            Self::ResetSidebarWidth => Some(Message::SettingsShortcutsResetSidebarWidth),
            Self::AdjustSidebarRatioUp => Some(Message::SettingsShortcutsAdjustSidebarRatioUp),
            Self::AdjustSidebarRatioDown => Some(Message::SettingsShortcutsAdjustSidebarRatioDown),
            Self::AdjustSidebarRatioUpLarge => {
                Some(Message::SettingsShortcutsAdjustSidebarRatioUpLarge)
            }
            Self::AdjustSidebarRatioDownLarge => {
                Some(Message::SettingsShortcutsAdjustSidebarRatioDownLarge)
            }
            Self::ResetSidebarRatio => Some(Message::SettingsShortcutsResetSidebarRatio),
            Self::EditorSave => Some(Message::SettingsShortcutsEditorSave),
            Self::EditorSaveAs => Some(Message::SettingsShortcutsEditorSaveAs),
            Self::EditorFind => Some(Message::SettingsShortcutsEditorFind),
            Self::EditorFindNext => Some(Message::SettingsShortcutsEditorFindNext),
            Self::EditorFindPrevious => Some(Message::SettingsShortcutsEditorFindPrevious),
            Self::EditorCopy => Some(Message::SettingsShortcutsEditorCopy),
            Self::EditorPaste => Some(Message::SettingsShortcutsEditorPaste),
            Self::EditorUndo => Some(Message::SettingsShortcutsEditorUndo),
            Self::EditorRedo => Some(Message::SettingsShortcutsEditorRedo),
            Self::EditorSelectAll => Some(Message::SettingsShortcutsEditorSelectAll),
            Self::EditorGoToLine => Some(Message::SettingsShortcutsEditorGoToLine),
            Self::EditorToggleFold => Some(Message::SettingsShortcutsEditorToggleFold),
            Self::EditorComplete => Some(Message::SettingsShortcutsEditorComplete),
            Self::ExplorerRename => Some(Message::SettingsShortcutsExplorerRename),
            Self::ExplorerOpen => Some(Message::SettingsShortcutsExplorerOpen),
            Self::ExplorerCancelEdit => Some(Message::SettingsShortcutsExplorerCancelEdit),
            Self::ExplorerDelete => Some(Message::SettingsShortcutsExplorerDelete),
            Self::ExplorerRefresh => Some(Message::SettingsShortcutsExplorerRefresh),
            Self::AgentHistoryRefresh => Some(Message::AgentHistoryRefresh),
            Self::ExplorerCopy => Some(Message::SettingsShortcutsExplorerCopy),
            Self::ExplorerCut => Some(Message::SettingsShortcutsExplorerCut),
            Self::ExplorerPaste => Some(Message::SettingsShortcutsExplorerPaste),
            Self::ExplorerSelectAll => Some(Message::SettingsShortcutsExplorerSelectAll),
            Self::ExplorerSelectPrevious => Some(Message::SettingsShortcutsExplorerSelectPrevious),
            Self::ExplorerSelectNext => Some(Message::SettingsShortcutsExplorerSelectNext),
            Self::ExplorerSelectFirst => Some(Message::SettingsShortcutsExplorerSelectFirst),
            Self::ExplorerSelectLast => Some(Message::SettingsShortcutsExplorerSelectLast),
            Self::ExplorerCollapse => Some(Message::SettingsShortcutsExplorerCollapse),
            Self::ExplorerExpand => Some(Message::SettingsShortcutsExplorerExpand),
            // 其余命令尚未并入快捷键目录；不得借用其他命令的标签。
            _ => None,
        }
    }
}

#[cfg(test)]
mod shortcut_label_tests {
    use super::{CommandRegistry, ShortcutGroup};

    /// 目录内每个命令都必须有 typed 标签，页面才可能完整渲染。
    #[test]
    fn every_shortcut_directory_command_has_a_label() {
        for group in ShortcutGroup::ALL {
            for definition in CommandRegistry::shortcut_definitions(group) {
                assert!(
                    definition.id.label_message().is_some(),
                    "快捷键目录命令缺少标签: {:?}",
                    definition.id
                );
            }
        }
    }
}

impl CommandRegistry {
    /// 某一分组的默认定义；快捷键页只读消费，不复制键位表。
    pub(crate) fn shortcut_definitions(group: ShortcutGroup) -> Vec<&'static CommandDefinition> {
        match group {
            ShortcutGroup::Global => APPLICATION_DEFINITIONS.iter().collect(),
            ShortcutGroup::Terminal => TERMINAL_DEFINITIONS
                .iter()
                .chain(PANEL_DEFINITIONS.iter())
                .collect(),
            ShortcutGroup::Layout => LAYOUT_DEFINITIONS.iter().collect(),
            ShortcutGroup::Sidebar => SIDEBAR_DEFINITIONS.iter().collect(),
            ShortcutGroup::Editor => EXTERNAL_DEFINITIONS
                .iter()
                .filter(|definition| {
                    matches!(
                        definition.id,
                        CommandId::EditorSave
                            | CommandId::EditorSaveAs
                            | CommandId::EditorCopy
                            | CommandId::EditorPaste
                            | CommandId::EditorUndo
                            | CommandId::EditorRedo
                            | CommandId::EditorSelectAll
                            | CommandId::EditorFind
                            | CommandId::EditorFindNext
                            | CommandId::EditorFindPrevious
                            | CommandId::EditorGoToLine
                            | CommandId::EditorToggleFold
                            | CommandId::EditorComplete
                    )
                })
                .collect(),
            ShortcutGroup::Files => EXTERNAL_DEFINITIONS
                .iter()
                .filter(|definition| {
                    matches!(
                        definition.id,
                        CommandId::ExplorerRename
                            | CommandId::ExplorerOpen
                            | CommandId::ExplorerCancelEdit
                            | CommandId::ExplorerSelectPrevious
                            | CommandId::ExplorerSelectNext
                            | CommandId::ExplorerSelectFirst
                            | CommandId::ExplorerSelectLast
                            | CommandId::ExplorerCollapse
                            | CommandId::ExplorerExpand
                    )
                })
                .collect(),
        }
    }

    /// 全部命令定义（含未显示标签的目录项）；键位覆盖与派发共用同一来源。
    pub(crate) fn all_definitions() -> impl Iterator<Item = &'static CommandDefinition> {
        APPLICATION_DEFINITIONS
            .iter()
            .chain(TERMINAL_DEFINITIONS.iter())
            .chain(PANEL_DEFINITIONS.iter())
            .chain(LAYOUT_DEFINITIONS.iter())
            .chain(SIDEBAR_DEFINITIONS.iter())
            .chain(EXTERNAL_DEFINITIONS.iter())
    }

    /// 构造命令的 GPUI action，用于用户覆盖绑定。
    pub(crate) fn action_for(id: CommandId) -> Option<Box<dyn Action>> {
        Self::all_definitions()
            .find(|definition| definition.id == id)
            .map(|definition| (definition.action)())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn terminal_definitions() -> &'static [CommandDefinition] {
        &TERMINAL_DEFINITIONS
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn panel_cycle_bindings_for_test() -> Vec<KeyBinding> {
        PANEL_DEFINITIONS
            .iter()
            .map(|definition| {
                KeyBinding::load(
                    definition.keystroke,
                    (definition.action)(),
                    definition
                        .context
                        .map(|context| KeyBindingContextPredicate::parse(context).unwrap().into()),
                    false,
                    None,
                    &DummyKeyboardMapper,
                )
                .expect("面板循环键位必须有效")
            })
            .collect()
    }

    pub(crate) fn register_bindings(cx: &mut App) {
        let mut definitions = BTreeSet::new();
        let mut bindings = BTreeSet::new();
        for definition in APPLICATION_DEFINITIONS
            .iter()
            .chain(TERMINAL_DEFINITIONS.iter())
            .chain(PANEL_DEFINITIONS.iter())
            .chain(LAYOUT_DEFINITIONS.iter())
            .chain(SIDEBAR_DEFINITIONS.iter())
            .chain(EXTERNAL_DEFINITIONS.iter())
        {
            assert!(
                definitions.insert((
                    definition.id,
                    definition.target,
                    definition.keystroke,
                    definition.context,
                )),
                "命令定义不得重复"
            );
            // 空组合表示无默认键：只作为命令目录条目，等待用户显式绑定。
            if definition.keystroke.is_empty() {
                continue;
            }
            assert!(
                bindings.insert((definition.keystroke, definition.context)),
                "默认键位与上下文不得重复"
            );
            cx.bind_keys([KeyBinding::load(
                definition.keystroke,
                (definition.action)(),
                definition
                    .context
                    .map(|context| KeyBindingContextPredicate::parse(context).unwrap().into()),
                false,
                None,
                &DummyKeyboardMapper,
            )
            .expect("命令目录键位必须有效")]);
        }
    }

    pub(crate) fn execute(
        request: CommandRequest,
        root: &mut AppRoot,
        window: &mut Window,
        cx: &mut Context<'_, AppRoot>,
    ) -> Result<CommandOutcome, AppRootError> {
        let CommandRequest {
            id,
            source,
            target,
            context,
            parameters,
        } = request;
        // 失败关闭态只放行设置入口：用户需要进入「未完成操作」重试或强制退出。
        let force_exiting = root.force_exit_prompt != super::close_failure::ForceExitPrompt::Normal;
        let settings_entry =
            id == CommandId::OpenSettings && root.application_close_failed() && !force_exiting;
        if (root.close_in_progress || root.application_close.is_some() || force_exiting)
            && !settings_entry
        {
            return Err(AppRootError::Closing);
        }
        debug_assert!(matches!(
            source,
            CommandSource::Keyboard
                | CommandSource::Application
                | CommandSource::Pointer
                | CommandSource::Menu
        ));
        let terminal_command = matches!(
            id,
            CommandId::NewTerminal
                | CommandId::SplitRight
                | CommandId::SplitDown
                | CommandId::CloseActiveTerminal
                | CommandId::CloseActivePanel
                | CommandId::ReconnectTerminal
                | CommandId::CloseOtherViews
                | CommandId::CloseAllViews
                | CommandId::FocusNextPanel
                | CommandId::FocusPreviousPanel
        );
        let layout_command = matches!(
            id,
            CommandId::OpenLayoutMenu
                | CommandId::MoveView
                | CommandId::MergeGroups
                | CommandId::SplitView
                | CommandId::ResizeSplitLeft
                | CommandId::ResizeSplitRight
                | CommandId::ResizeSplitUp
                | CommandId::ResizeSplitDown
                | CommandId::FocusSplitDivider
        );
        let project_metadata_command =
            matches!(id, CommandId::RenameProject | CommandId::MoveProject);
        if (terminal_command
            || layout_command
            || project_metadata_command
            || id == CommandId::RemoveProject)
            && context.modal
        {
            return Err(FocusError::ModalActive.into());
        }
        let failed_terminal_close_pending = id == CommandId::CloseActiveTerminal
            && root.oldest_unresolved_terminal_close_failure().is_some();
        let targeted_new_terminal = matches!(
            parameters.as_ref(),
            Some(CommandParameters::NewTerminal {
                project_root,
                cwd,
                ..
            }) if project_root.is_some() || cwd.is_some()
        );
        if (terminal_command || layout_command)
            && !targeted_new_terminal
            && context.active_project.is_none()
            && !failed_terminal_close_pending
        {
            return Err(AppRootError::ProjectNotActive);
        }
        if id == CommandId::CloseActiveTerminal
            && !failed_terminal_close_pending
            && !matches!(
                (&context.focused_view, context.focused_terminal),
                (Some(ViewKey::Terminal { .. }), Some(_))
            )
        {
            return Err(AppRootError::MissingPanel);
        }
        if project_metadata_command {
            let project_id = match target {
                CommandTarget::Project(project_id) => project_id,
                // 用户把无默认键命令绑定到键盘时作用于活跃项目。
                CommandTarget::Focused => root
                    .snapshot
                    .registry()
                    .active()
                    .ok_or(AppRootError::ProjectNotActive)?,
                _ => return Err(AppRootError::UnexpectedParameters),
            };
            return match (id, parameters) {
                (CommandId::RenameProject, Some(CommandParameters::RenameProject { name })) => root
                    .rename_project_from_request(project_id, name, cx)
                    .map(|()| CommandOutcome::Completed),
                (CommandId::RenameProject, None) => {
                    root.begin_nav_rename(project_id, window, cx)?;
                    Ok(CommandOutcome::Completed)
                }
                (CommandId::MoveProject, Some(CommandParameters::MoveProject { new_index })) => {
                    root.move_project_from_request(project_id, new_index, cx)
                        .map(|()| CommandOutcome::Completed)
                }
                (CommandId::MoveProject, None) => {
                    let current = root
                        .snapshot
                        .registry()
                        .projects()
                        .iter()
                        .position(|project| project.id() == project_id)
                        .ok_or(AppRootError::MissingPanel)?;
                    let target_index = current.saturating_sub(1);
                    if target_index == current {
                        Ok(CommandOutcome::Completed)
                    } else {
                        root.move_project_from_request(project_id, target_index, cx)
                            .map(|()| CommandOutcome::Completed)
                    }
                }
                _ => Err(AppRootError::UnexpectedParameters),
            };
        }
        if id == CommandId::ShowProjectInExplorer {
            if parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            let project_id = match target {
                CommandTarget::Project(project_id) => project_id,
                CommandTarget::Focused => root
                    .snapshot
                    .registry()
                    .active()
                    .ok_or(AppRootError::ProjectNotActive)?,
                _ => return Err(AppRootError::UnexpectedParameters),
            };
            return root
                .reveal_project_in_explorer(project_id, cx)
                .map(|()| CommandOutcome::Completed);
        }
        if id == CommandId::AddProject {
            if !matches!(target, CommandTarget::Focused) || parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            root.start_add_project(window, cx);
            return Ok(CommandOutcome::Completed);
        }
        if id == CommandId::RemoveProject {
            let CommandTarget::Project(project_id) = target else {
                return Err(AppRootError::UnexpectedParameters);
            };
            if parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            return root
                .remove_project(project_id, window, cx)
                .map(|()| CommandOutcome::Completed);
        }
        if id == CommandId::OpenSettings {
            if !matches!(target, CommandTarget::Focused) || parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            return root
                .open_settings_from_request(window, cx)
                .map(|()| CommandOutcome::Completed);
        }
        if matches!(
            id,
            CommandId::ZoomUiIn | CommandId::ZoomUiOut | CommandId::ZoomUiReset
        ) {
            if !matches!(target, CommandTarget::Focused) || parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            let current = root.settings.runtime().ui_scale;
            let next = match id {
                CommandId::ZoomUiIn => slterm_settings::normalize_ui_scale(
                    current + slterm_settings::UI_SCALE_STEP as f32,
                ),
                CommandId::ZoomUiOut => slterm_settings::normalize_ui_scale(
                    current - slterm_settings::UI_SCALE_STEP as f32,
                ),
                CommandId::ZoomUiReset => slterm_settings::UI_SCALE_DEFAULT,
                _ => unreachable!("缩放分支只含三个命令"),
            };
            root.apply_settings_field(
                "ui_scale",
                slterm_settings::json::Value::Number(f64::from(next)),
                cx,
            );
            return Ok(CommandOutcome::Completed);
        }
        if matches!(
            id,
            CommandId::ActivateNavView
                | CommandId::ActivateExplorerView
                | CommandId::ActivateCommitView
                | CommandId::ActivateAgentHistoryView
                | CommandId::ActivateAgentFilesView
        ) {
            let CommandTarget::SideView(view) = target else {
                return Err(AppRootError::UnexpectedParameters);
            };
            if parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            root.activate_side_view(view, window, cx)?;
            return Ok(CommandOutcome::Completed);
        }
        if id == CommandId::OpenLayoutMenu {
            if parameters.is_some() {
                return Err(AppRootError::UnexpectedParameters);
            }
            return root
                .open_layout_menu_from_request(window, cx)
                .map(|()| CommandOutcome::Completed);
        }
        if layout_command {
            let CommandTarget::Focused = target else {
                return Err(AppRootError::UnexpectedParameters);
            };
            return match (id, parameters) {
                (
                    CommandId::MoveView,
                    Some(CommandParameters::MoveView {
                        view,
                        target_group,
                        target_index,
                    }),
                ) => root
                    .move_view_from_request(view, target_group, target_index, window, cx)
                    .map(|()| CommandOutcome::Completed),
                (
                    CommandId::MergeGroups,
                    Some(CommandParameters::MergeGroups {
                        source_group,
                        target_group,
                    }),
                ) => root
                    .merge_groups_from_request(source_group, target_group, window, cx)
                    .map(|()| CommandOutcome::Completed),
                (
                    CommandId::SplitView,
                    Some(CommandParameters::SplitView {
                        view,
                        target_group,
                        direction,
                        ratio,
                        viewport,
                    }),
                ) => root
                    .split_view_from_request(
                        super::layout::SplitViewOptions {
                            view,
                            target_group,
                            direction,
                            ratio,
                            viewport,
                        },
                        window,
                        cx,
                    )
                    .map(|()| CommandOutcome::Completed),
                (
                    CommandId::ResizeSplitLeft
                    | CommandId::ResizeSplitRight
                    | CommandId::ResizeSplitUp
                    | CommandId::ResizeSplitDown,
                    Some(CommandParameters::ResizeSplit {
                        path,
                        ratio,
                        viewport,
                    }),
                ) => root
                    .resize_split_from_request(path, ratio, viewport, window, cx)
                    .map(|()| CommandOutcome::Completed),
                (
                    CommandId::FocusSplitDivider,
                    Some(CommandParameters::FocusSplitDivider { path }),
                ) => root
                    .focus_split_divider_from_request(path, window, cx)
                    .map(|()| CommandOutcome::Completed),
                _ => Err(AppRootError::UnexpectedParameters),
            };
        }
        if !terminal_command {
            return execute_sidebar_command(id, target, parameters, context, root, window, cx);
        }
        let CommandTarget::Focused = target else {
            return Err(AppRootError::UnexpectedParameters);
        };
        match (id, parameters) {
            (
                CommandId::NewTerminal,
                Some(CommandParameters::NewTerminal {
                    shell,
                    project_root,
                    cwd,
                }),
            ) => root
                .new_terminal_from_request(shell, project_root, cwd, window, cx)
                .map(CommandOutcome::TerminalPanel),
            (CommandId::SplitRight, parameters) => {
                let (ratio, viewport, shell) = split_options(parameters)?;
                root.split_terminal_from_request(
                    SplitDirection::LeftRight,
                    ratio,
                    viewport,
                    shell,
                    window,
                    cx,
                )
                .map(CommandOutcome::TerminalPanel)
            }
            (CommandId::SplitDown, parameters) => {
                let (ratio, viewport, shell) = split_options(parameters)?;
                root.split_terminal_from_request(
                    SplitDirection::TopBottom,
                    ratio,
                    viewport,
                    shell,
                    window,
                    cx,
                )
                .map(CommandOutcome::TerminalPanel)
            }
            (CommandId::CloseActiveTerminal, None) => {
                match root.close_focused_terminal_from_request(window, cx)? {
                    Some(record) => Ok(CommandOutcome::TerminalClosed(record)),
                    None => Ok(CommandOutcome::Completed),
                }
            }
            (CommandId::CloseActivePanel, None) => {
                let view = context
                    .focused_view
                    .clone()
                    .ok_or(AppRootError::MissingPanel)?;
                root.close_view_from_request(view, BTreeMap::new(), false, window, cx)?;
                Ok(CommandOutcome::Completed)
            }
            (CommandId::ReconnectTerminal, None) => root
                .reconnect_focused_terminal_from_request(window, cx)
                .map(|()| CommandOutcome::Completed),
            (CommandId::FocusNextPanel, None) => root
                .cycle_panel_from_request(super::navigation::PanelCycleDirection::Next, window, cx)
                .map(|()| CommandOutcome::Completed),
            (CommandId::FocusPreviousPanel, None) => root
                .cycle_panel_from_request(
                    super::navigation::PanelCycleDirection::Previous,
                    window,
                    cx,
                )
                .map(|()| CommandOutcome::Completed),
            (
                CommandId::CloseOtherViews,
                Some(CommandParameters::CloseGroup {
                    group_id,
                    document_decisions,
                }),
            ) => root
                .close_other_views_from_request(group_id, document_decisions, window, cx)
                .map(|()| CommandOutcome::Completed),
            (
                CommandId::CloseAllViews,
                Some(CommandParameters::CloseGroup {
                    group_id,
                    document_decisions,
                }),
            ) => root
                .close_all_views_from_request(group_id, document_decisions, window, cx)
                .map(|()| CommandOutcome::Completed),
            _ => Err(AppRootError::UnexpectedParameters),
        }
    }
}

fn execute_sidebar_command(
    id: CommandId,
    target: CommandTarget,
    parameters: Option<CommandParameters>,
    context: CommandContext,
    root: &mut AppRoot,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
) -> Result<CommandOutcome, AppRootError> {
    match (id, target, parameters) {
        (CommandId::ToggleSidebar, CommandTarget::Focused, None) => {
            root.toggle_sidebar(window, cx)?;
        }
        (CommandId::FocusActivityBar, CommandTarget::Focused, None) => {
            root.focus_activity_bar(window, cx)?;
        }
        (CommandId::FocusNextSideButton, CommandTarget::Focused, None) => {
            root.navigate_side_buttons(SideButtonNavigation::Next, window, cx)?;
        }
        (CommandId::FocusPreviousSideButton, CommandTarget::Focused, None) => {
            root.navigate_side_buttons(SideButtonNavigation::Previous, window, cx)?;
        }
        (CommandId::FocusFirstSideButton, CommandTarget::Focused, None) => {
            root.navigate_side_buttons(SideButtonNavigation::First, window, cx)?;
        }
        (CommandId::FocusLastSideButton, CommandTarget::Focused, None) => {
            root.navigate_side_buttons(SideButtonNavigation::Last, window, cx)?;
        }
        (CommandId::ActivateSideButton, target, None) => {
            let view = match target {
                CommandTarget::Focused => context.focused_side_button,
                CommandTarget::SideButton(view) => Some(view),
                _ => return Err(AppRootError::UnexpectedParameters),
            };
            if let Some(view) = view {
                root.click_side_view(view, window, cx)?;
            }
        }
        (CommandId::OpenSideButtonMenu, target, parameters) => {
            let view = match target {
                CommandTarget::Focused => context.focused_side_button,
                CommandTarget::SideButton(view) => Some(view),
                _ => return Err(AppRootError::UnexpectedParameters),
            };
            let position = match parameters {
                None => None,
                Some(CommandParameters::SideButtonMenuPosition(position)) => Some(position),
                _ => return Err(AppRootError::UnexpectedParameters),
            };
            if let Some(view) = view {
                root.open_side_button_menu(view, position, window, cx)?;
            }
        }
        (CommandId::AdjustSidebarWidthLeft, CommandTarget::SidebarWidthDivider, None) => {
            root.adjust_sidebar_width(-16.0, window, cx)?;
        }
        (CommandId::AdjustSidebarWidthRight, CommandTarget::SidebarWidthDivider, None) => {
            root.adjust_sidebar_width(16.0, window, cx)?;
        }
        (CommandId::AdjustSidebarWidthLeftLarge, CommandTarget::SidebarWidthDivider, None) => {
            root.adjust_sidebar_width(-64.0, window, cx)?;
        }
        (CommandId::AdjustSidebarWidthRightLarge, CommandTarget::SidebarWidthDivider, None) => {
            root.adjust_sidebar_width(64.0, window, cx)?;
        }
        (CommandId::ResetSidebarWidth, CommandTarget::SidebarWidthDivider, None) => {
            root.change_sidebar_geometry(SidebarGeometryCommand::ResetWidth, cx)?;
        }
        (CommandId::AdjustSidebarRatioUp, CommandTarget::SidebarRatioDivider, None) => {
            root.adjust_sidebar_ratio(-0.02, window, cx)?;
        }
        (CommandId::AdjustSidebarRatioDown, CommandTarget::SidebarRatioDivider, None) => {
            root.adjust_sidebar_ratio(0.02, window, cx)?;
        }
        (CommandId::AdjustSidebarRatioUpLarge, CommandTarget::SidebarRatioDivider, None) => {
            root.adjust_sidebar_ratio(-0.1, window, cx)?;
        }
        (CommandId::AdjustSidebarRatioDownLarge, CommandTarget::SidebarRatioDivider, None) => {
            root.adjust_sidebar_ratio(0.1, window, cx)?;
        }
        (CommandId::ResetSidebarRatio, CommandTarget::SidebarRatioDivider, None) => {
            root.change_sidebar_geometry(SidebarGeometryCommand::ResetRatio, cx)?;
        }
        (
            CommandId::ReorderSideButton,
            CommandTarget::SideButton(view),
            Some(CommandParameters::SideButtonMovement(movement)),
        ) => {
            root.organize_side_button(view, SideButtonCommand::Reorder(movement), window, cx)?;
        }
        (CommandId::MoveSideButtonToOtherSlot, CommandTarget::SideButton(view), None) => {
            root.organize_side_button(view, SideButtonCommand::MoveToOtherSlot, window, cx)?;
        }
        (
            CommandId::MoveSideButtonToSlot,
            CommandTarget::SideButton(view),
            Some(CommandParameters::SideButtonPlacement {
                slot,
                placement,
                open_if_empty,
            }),
        ) => {
            root.organize_side_button(
                view,
                SideButtonCommand::MoveToSlot {
                    slot,
                    placement,
                    open_if_empty,
                },
                window,
                cx,
            )?;
        }
        (CommandId::RestoreHiddenSideButtons, CommandTarget::SideButton(_), None) => {
            root.organize_side_button(
                SideViewId::Nav,
                SideButtonCommand::RestoreHidden,
                window,
                cx,
            )?;
        }
        (CommandId::HideSideButton, CommandTarget::SideButton(view), None) => {
            root.organize_side_button(view, SideButtonCommand::Hide, window, cx)?;
        }
        (CommandId::ResetSideButtonOrder, CommandTarget::SideButton(view), None) => {
            root.organize_side_button(view, SideButtonCommand::ResetOrder, window, cx)?;
        }
        _ => return Err(AppRootError::UnexpectedParameters),
    }
    Ok(CommandOutcome::Completed)
}

fn split_options(
    parameters: Option<CommandParameters>,
) -> Result<(f32, LogicalSize, CanonicalPath), AppRootError> {
    match parameters {
        Some(CommandParameters::Split {
            ratio,
            viewport,
            shell,
        }) => Ok((ratio, viewport, shell)),
        _ => Err(AppRootError::UnexpectedParameters),
    }
}

impl AppRoot {
    pub(crate) fn execute_command(
        &mut self,
        id: CommandId,
        source: CommandSource,
        target: CommandTarget,
        parameters: Option<CommandParameters>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<CommandOutcome, AppRootError> {
        let result = super::panel_render_guard::guard_panel_callback("command_dispatch", || {
            self.execute_command_inner(id, source, target, parameters, window, cx)
        })
        .unwrap_or(Err(AppRootError::CallbackPanicked));
        // 键盘、菜单与指针入口共用封闭失败原因；应用内部调用只返回错误。
        if let Err(error) = &result
            && !matches!(source, CommandSource::Application)
        {
            let language = cx.global::<crate::app_shell::config::Settings>().language;
            crate::notify::deliver_process_alert(
                &crate::notify::Notification::ProcessAlert {
                    text: language.text(command_failure_message(id, error)).to_owned(),
                    severity: crate::notify::AlertSeverity::Warning,
                },
                cx,
            );
        }
        result
    }

    fn execute_command_inner(
        &mut self,
        id: CommandId,
        source: CommandSource,
        target: CommandTarget,
        parameters: Option<CommandParameters>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<CommandOutcome, AppRootError> {
        #[cfg(all(test, feature = "gpui-test-support"))]
        if self.panic_next_command_for_test == Some(id) {
            self.panic_next_command_for_test = None;
            panic!("injected command callback panic");
        }
        let active_project = self.snapshot.registry().active();
        let focused_view = active_project.and_then(|project_id| {
            let panel_id = self.focused_panel(project_id, cx)?;
            self.projects
                .get(&project_id)?
                .read(cx)
                .panels
                .get(&panel_id)
                .map(|panel| panel.view_key.clone())
        });
        let focused_terminal = match &focused_view {
            Some(ViewKey::Terminal { terminal_id, .. }) => Some(*terminal_id),
            _ => None,
        };
        let context = CommandContext {
            active_project,
            focused_view,
            focused_terminal,
            focused_side_button: self.focused_side_button(window, cx),
            modal: self.focus_manager.modal_is_active(),
        };
        CommandRegistry::execute(
            CommandRequest {
                id,
                source,
                target,
                context,
                parameters,
            },
            self,
            window,
            cx,
        )
    }
}

/// 交互入口的封闭失败原因：不携带命令参数、路径或底层错误正文。
fn command_failure_message(id: CommandId, error: &AppRootError) -> crate::i18n::Message {
    use crate::i18n::Message;
    use AppRootError as E;
    if matches!(
        error,
        E::Closing
            | E::ProjectSnapshotCommitInFlight
            | E::ProjectRelocationInFlight
            | E::TerminalCloseRunning
            | E::ProjectCloseRunning
            | E::ProjectClosePending
            | E::WorkspaceEpochUnavailable
            | E::UpdateInstall
    ) {
        return Message::TerminalCommandFailureBusy;
    }
    if matches!(
        error,
        E::Launch(_) | E::Registry(_) | E::TerminalReconnect(_)
    ) {
        return Message::TerminalCommandFailureTerminal;
    }
    match id {
        CommandId::SplitRight
        | CommandId::SplitDown
        | CommandId::MoveView
        | CommandId::MergeGroups
        | CommandId::SplitView
        | CommandId::ResizeSplitLeft
        | CommandId::ResizeSplitRight
        | CommandId::ResizeSplitUp
        | CommandId::ResizeSplitDown
        | CommandId::FocusSplitDivider
        | CommandId::CloseOtherViews
        | CommandId::CloseAllViews
        | CommandId::FocusNextPanel
        | CommandId::FocusPreviousPanel => Message::TerminalCommandFailureLayout,
        CommandId::NewTerminal | CommandId::ReconnectTerminal | CommandId::CloseActiveTerminal => {
            Message::TerminalCommandFailureTerminal
        }
        _ => Message::TerminalCommandFailureOther,
    }
}

#[cfg(test)]
mod command_registry_tests {
    use super::*;

    /// 持久 slug 必须唯一且与反向解析互逆；未知 slug 不猜测。
    #[test]
    fn command_slugs_are_unique_and_round_trip() {
        let mut slugs = BTreeSet::new();
        for id in CommandId::ALL {
            assert!(slugs.insert(id.slug()), "slug 重复: {}", id.slug());
            assert_eq!(CommandId::from_slug(id.slug()), Some(id));
        }
        assert_eq!(slugs.len(), CommandId::ALL.len());
        assert_eq!(CommandId::from_slug("command.unknown"), None);
    }

    /// 命令目录不得占用 Ctrl+C 或 Ctrl+Shift+C：中断直通 PTY，复制归终端视图。
    #[test]
    fn command_registry_reserved_terminal_interrupt() {
        for definition in APPLICATION_DEFINITIONS
            .iter()
            .chain(TERMINAL_DEFINITIONS.iter())
            .chain(PANEL_DEFINITIONS.iter())
            .chain(LAYOUT_DEFINITIONS.iter())
            .chain(SIDEBAR_DEFINITIONS.iter())
        {
            let keystroke = definition.keystroke.to_ascii_lowercase();
            assert_ne!(keystroke, "ctrl-c", "命令目录不得占用终端中断键");
            assert_ne!(
                keystroke, "ctrl-shift-c",
                "复制语义归终端视图，不得进入命令目录"
            );
            assert_ne!(
                keystroke, "ctrl-shift-a",
                "全选语义归终端视图，不得进入命令目录"
            );
        }
        assert!(!TERMINAL_DEFINITIONS.is_empty());
    }
}
