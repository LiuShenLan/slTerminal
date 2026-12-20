//! 项目工作区运行根：唯一持有项目快照与全部项目面板实例。

mod agent_files;
mod agent_files_ops;
mod agent_files_render;
mod agent_files_roots;
mod agent_history;
mod agent_identity;
mod agent_screen;
mod application_close;
mod batch_close;
pub(crate) use application_close::{CloseRejectReason, CloseRequestResult};
mod build_directory_notice;
pub(crate) mod close_coordinator;
mod close_decision;
mod close_failure;
pub(crate) mod command_registry;
mod commands;
mod commit;
#[allow(dead_code)] // 消费点归 Editor 行标、Diff 启动恢复与可见性接线。
mod diff;
mod document_autosave_gate;
mod document_external;
mod document_reauthorization;
mod document_recovery;
mod documents;
mod editor_git;
mod encoding_prompt;
mod events;
mod explorer;
mod file_tree_actions;
mod file_tree_row;
mod focus_manager;
pub(crate) mod git_changes;
mod git_show;
mod hooks_page;
mod in_app_notices;
pub(crate) mod keybind_config;
pub(crate) mod keymap;
mod language_selector;
mod layout;
mod local_environment;
mod markdown_links;
mod menu;
mod menu_shortcuts;
mod modal_actions;
mod nav;
mod nav_actions;
mod nav_agents;
mod nav_header;
mod nav_history_delete;
mod nav_render;
pub(crate) mod navigation;
mod panel_host;
mod panel_render_guard;
mod path_copy;
mod project_close;
mod project_view;
mod projects;
mod render;
mod root_status;
mod save_conflict;
mod settings_about;
mod settings_agent_basic;
mod settings_agent_roots;
mod settings_agents;
mod settings_agents_hook_status;
mod settings_backup;
mod settings_cleanup;
mod settings_controls;
mod settings_diagnostics;
mod settings_export;
mod settings_import;
mod settings_overlay;
mod settings_page_header;
mod settings_plan_balance;
mod settings_reset;
mod settings_shell;
mod settings_shortcuts_page;
mod settings_sidebar_panel;
mod settings_startup_report;
mod settings_tasks_page;
mod settings_unfinished;
mod side_view;
mod sidebar_drag;
mod startup_maintenance;
pub(crate) use side_view::workspace_view_state_registry;
mod side_view_host;
mod side_view_reset;
mod sidebar;
mod sidebar_menu;
mod sidebar_ui;
mod snapshot;
mod tabs;
mod task_service;
mod terminal_close;
mod terminal_close_confirm;
mod terminal_context_menu;
mod terminal_events;
#[cfg(all(test, feature = "gpui-test-support"))]
mod tests;
mod titlebar;
pub(crate) use titlebar::TITLE_BAR_HEIGHT;
mod startup_notices;
mod update_install;
mod update_prompt;
mod window_geometry;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Pixels, Point, ScrollHandle, Subscription,
    Window,
};
use gpui_component::menu::PopupMenu;
use slterm_document::{DocumentPageCache, DocumentRegistry};
use slterm_path::{CanonicalPath, PathGrant};
use slterm_split::SplitDirection;
use slterm_workspace::{
    LogicalSize, PanelGroupId, PanelId, PanelIdAllocator, ProjectId, ProjectSnapshot, SideViewId,
    TerminalId, ViewKey,
};

use crate::app_shell::global_close::GlobalCloseClient;
use crate::gpui_terminal::registry::TerminalRegistry;
use crate::i18n::Message;
use crate::persistence::workspace_writer::WorkspaceWriterClient;
use crate::platform::project_paths::{ProjectPathResolver, SystemProjectPathResolver};

use focus_manager::{FocusManager, FocusRegistration, FocusSubscriptions};
use side_view::SideView;
pub(crate) use side_view::{AppRootPersistence, DomainRecoveryFailure};
use side_view_host::SideViewHost;
use task_service::{CancellationToken, TaskId, TaskService};
use terminal_close_confirm::{BusyTerminal, TerminalCloseResume};

pub(crate) use commands::TerminalPanelLauncher;

/// Explorer 文件树键盘上下文；快捷键目录与视图动作共用。
pub(crate) const EXPLORER_KEY_CONTEXT: &str = "ExplorerSideView";
pub(crate) const AGENT_HISTORY_KEY_CONTEXT: &str = "AgentHistorySideView";

/// 标题栏下方的内容区尺寸；侧栏高度与分屏校验都必须扣除标题栏。
pub(super) fn content_viewport_size(window: &Window) -> LogicalSize {
    let viewport = window.viewport_size();
    LogicalSize::new(
        f32::from(viewport.width),
        f32::from(viewport.height - crate::app_shell::ui_scale::px(TITLE_BAR_HEIGHT)).max(0.0),
    )
}

gpui::actions!(
    slterm_app_root,
    [
        NewTerminal,
        SplitRight,
        SplitDown,
        AdjustSplitLeft,
        AdjustSplitRight,
        AdjustSplitUp,
        AdjustSplitDown,
        CloseActiveTerminal,
        CloseActivePanel,
        ReconnectTerminal,
        FocusNextPanel,
        FocusPreviousPanel,
        ToggleSidebar,
        ActivateNav,
        ActivateExplorer,
        ActivateCommit,
        ActivateAgentHistory,
        ActivateAgentFiles,
        AddProject,
        RenameProject,
        MoveProject,
        ShowProjectInExplorer,
        FocusActivityBar,
        FocusNextSideButton,
        FocusPreviousSideButton,
        FocusFirstSideButton,
        FocusLastSideButton,
        ActivateSideButton,
        OpenSideButtonMenu,
        OpenLayoutMenu,
        OpenSettings,
        ZoomUiIn,
        ZoomUiOut,
        ZoomUiReset,
        AdjustSidebarWidthLeft,
        AdjustSidebarWidthRight,
        AdjustSidebarWidthLeftLarge,
        AdjustSidebarWidthRightLarge,
        ResetSidebarWidth,
        AdjustSidebarRatioUp,
        AdjustSidebarRatioDown,
        AdjustSidebarRatioUpLarge,
        AdjustSidebarRatioDownLarge,
        ResetSidebarRatio
    ]
);

/// 活动栏按钮的焦点句柄与弱注册；按钮生命周期独立于 SideView 实例。
struct SideButtonFocus {
    handle: FocusHandle,
    registration: FocusRegistration,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SidebarDivider {
    Width,
    Ratio,
}

/// 同一时刻仅保留一个侧栏布局手势，锚定按下时的指针和用户值。
#[derive(Clone, Copy)]
enum SidebarDrag {
    Width { start_x: f32, start_width: f32 },
    Ratio { start_y: f32, start_ratio: f32 },
}

/// 分隔栏按下时冻结的稳定目标；预览与提交都绑定同一项目路径。
struct SplitDragTarget {
    project_id: ProjectId,
    path: Vec<bool>,
    direction: SplitDirection,
    ratio: f32,
}

/// 活动栏按钮拖拽：超过阈值才进入落点状态，松手经统一组织命令提交。
struct SideButtonDrag {
    view: SideViewId,
    start: gpui::Point<gpui::Pixels>,
    pointer: gpui::Point<gpui::Pixels>,
    moved: bool,
    target: Option<sidebar::SideButtonDropTarget>,
}

/// 主区分隔栏拖拽：预览只改本帧几何，松手才经布局命令提交。
struct SplitDrag {
    project_id: ProjectId,
    path: Vec<bool>,
    direction: SplitDirection,
    viewport: slterm_split::Rect,
    start_position: f32,
    start_ratio: f32,
    preview: f32,
}

/// 分隔线焦点独立于 SideView 实例，显隐资格由实际槽位布局决定。
struct SideDividerFocus {
    handle: FocusHandle,
    registration: FocusRegistration,
}

/// 分割路径只作运行期焦点键；布局事实仍由 ProjectLayout 独占。
struct SplitDividerFocus {
    handle: FocusHandle,
    registration: FocusRegistration,
}

/// 当前按钮菜单与其锚点；菜单实体只由 AppRoot 持有。
struct SideButtonMenu {
    view: SideViewId,
    position: Option<Point<Pixels>>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 项目移除二次确认：先于脏文档决定面，取消零副作用。
struct NavRemoveConfirm {
    project_id: ProjectId,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

/// 终端页签右键菜单：只承载当前页签的重连与重命名动作。
struct TabContextMenu {
    view: ViewKey,
    group: PanelGroupId,
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
    /// 只有已退出终端启用重连项；菜单展示事实与命令预检共用该快照。
    #[allow(dead_code)] // 断言锚点：菜单项启用事实只由测试读取。
    reconnect_enabled: bool,
}

/// 终端内容右键菜单：复制、粘贴与搜索都回到该终端的同一视图动作。
struct TerminalContextMenu {
    terminal_id: TerminalId,
    position: Point<Pixels>,
    /// 菜单打开时的选区事实；复制项按此禁用。
    #[allow(dead_code)] // 断言锚点：菜单项启用事实只由测试读取。
    copy_enabled: bool,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 终端重命名输入面：标题只写自定义标题，不触碰布局、焦点或 PTY。
struct TerminalRenameDialog {
    terminal_id: TerminalId,
    input: Entity<gpui_component::input::InputState>,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
    _enter: Subscription,
    error: Option<Message>,
}

/// 运行中终端关闭确认：成员在打开时聚合，确认后回到原关闭链。
struct TerminalCloseConfirm {
    targets: Vec<BusyTerminal>,
    resume: TerminalCloseResume,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
    /// 动作顺序：取消、确认；默认取消。
    action_focus: modal_actions::ActionFocus,
}

/// 固定设置按钮的右键菜单；与活动栏按钮菜单共用同一组织命令。
struct SettingsButtonMenu {
    position: Option<Point<Pixels>>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 导航项目行菜单：只承载统一重定位入口，不复制项目命令语义。
struct NavProjectMenu {
    position: Option<Point<Pixels>>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 导航历史行菜单：只提供删除隔离入口，不复制删除或撤销语义。
struct NavHistoryMenu {
    position: Option<Point<Pixels>>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 当前布局菜单锚定组身份；菜单项只生成统一命令参数。
struct LayoutMenu {
    group: PanelGroupId,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 组内完整页签列表；菜单一并进入 FocusManager 模态链。
struct TabListMenu {
    group: PanelGroupId,
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    registration: FocusRegistration,
    _dismiss: Subscription,
}

/// 生产 AppRoot 的外部服务；全局关闭 client 不可省略。
pub(crate) struct AppRootServices {
    pub(crate) persistence: AppRootPersistence,
    pub(crate) global_close: GlobalCloseClient,
    /// Windows 集成端口：设置页对账与平台副作用只经此访问。
    pub(crate) windows:
        std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    /// 崩溃快照写线程 client；写线程本体留在 GPUI 外启动作用域。
    pub(crate) snapshot_client:
        Option<crate::persistence::document_snapshot::writer::DocumentSnapshotClient>,
    /// 本次运行的稳定身份，写入快照信封头。
    pub(crate) snapshot_run_id: String,
    /// 启动后台任务的壳事件投递端（自动更新检查结果回前台）。
    pub(crate) shell_events: std::sync::mpsc::SyncSender<crate::app_shell::SltermShellEvent>,
    /// 退出卸载端口；窗口关闭前停止自愈 watcher 并移除自有 CLI hooks。
    pub(crate) hooks_exit: Option<std::sync::Arc<dyn crate::ai_hook::HookExitPort>>,
    /// 启动维护对未完成关闭事实的分类计数。
    pub(crate) startup_close_report: crate::persistence::startup::CloseIntentReport,
    /// 启动期唯一一次解析得到的原始设置，设置状态不得再触盘分叉。
    pub(crate) raw_settings: slterm_settings::RawSettings,
}

/// 启动期运行端口：Windows 集成与退出卸载，不含持久化依赖。
pub(crate) struct AppRootPorts {
    pub(crate) windows:
        std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    /// 退出卸载端口；None 表示本次运行未启动 CLI 集成。
    pub(crate) hooks_exit: Option<std::sync::Arc<dyn crate::ai_hook::HookExitPort>>,
}

/// 单窗口运行根；`projects` 只是强实体引用表，不复制项目注册信息。
/// 测试注入的 AgentHooks 探测端口；生产恒走后台真实探测。
#[cfg(test)]
type AgentHooksInspectPort = fn() -> Vec<crate::ai_hook::integrations::AgentIntegration>;

/// 测试注入的 hook 安装端口；生产恒走后台真实安装。
#[cfg(test)]
type AgentHookApplyPort = fn(
    slterm_settings::AgentHook,
    bool,
) -> Result<(), crate::ai_hook::integrations::HookApplyFailure>;

/// 测试注入的安装审查端口；返回待确认命令或已应用。
#[cfg(test)]
type AgentHookOutcomePort = fn(
    slterm_settings::AgentHook,
    bool,
) -> Result<
    crate::ai_hook::integrations::ApplyOutcome,
    crate::ai_hook::integrations::HookApplyFailure,
>;

/// 测试注入的确认后重试端口；生产恒走后台真实安装。
#[cfg(test)]
type AgentHookConfirmPort =
    fn(
        slterm_settings::AgentHook,
    )
        -> Result<crate::ai_hook::HookCommitState, crate::ai_hook::integrations::HookApplyFailure>;

/// 测试注入的只清理端口；返回 true = 已无残留。
#[cfg(test)]
type AgentHookCleanupPort = fn(slterm_settings::AgentHook) -> bool;

pub(crate) struct AppRoot {
    snapshot: ProjectSnapshot,
    snapshot_generation: u64,
    /// 项目根运行期状态投影；不写回 `ProjectSnapshot`，复核失败保留上次值。
    root_status_runtime: std::collections::BTreeMap<
        ProjectId,
        (
            slterm_path::CanonicalPath,
            u64,
            slterm_workspace::ProjectRootStatus,
        ),
    >,
    /// Windows 集成端口：设置页对账与平台副作用只经此访问。
    windows: std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    /// 本机窗口几何的最近值与去抖保存任务；无 writer 时只观察不写盘。
    window_geometry: Option<crate::windowing::geometry::WindowGeometry>,
    window_geometry_save_task: Option<gpui::Task<()>>,
    window_geometry_subscription: Option<gpui::Subscription>,
    /// IME 组合期按键拦截：命令派发前停止传播，字符输入仍走事件路径。
    _ime_interceptor: Subscription,
    _keybind_interceptor: Subscription,
    machine_key: String,
    /// 更新安装的关闭守卫；关闭完成前不留下安装预约。
    update_install: Option<crate::update_download::handoff::UpdateInstallGuard>,
    /// 关闭决定期间保留的更新结果：取消关闭时恢复提示并撤销预约。
    update_install_resume: Option<crate::update_check::UpdateCheckResult>,
    /// 模态占用期间排队的更新结果：提示真正打开前不得写入 prompted。
    pending_update_prompt: Option<crate::update_check::UpdateCheckResult>,
    /// 最近一次打开过的更新提示结果：下载完成通知据此重开安装入口。
    last_update_result: Option<crate::update_check::UpdateCheckResult>,
    /// 测试注入的预约端口：只写待定文件，绕过分发形态检查。
    #[cfg(all(test, feature = "gpui-test-support"))]
    update_install_arm_for_test: Option<update_install::UpdateInstallArmHook>,
    /// 测试注入的 home：导航会话扫描不读进程环境。
    #[cfg(all(test, feature = "gpui-test-support"))]
    session_home_for_test: Option<std::path::PathBuf>,
    /// 测试注入：下一次指定命令在回调内 panic，验证命令边界隔离。
    #[cfg(all(test, feature = "gpui-test-support"))]
    panic_next_command_for_test: Option<command_registry::CommandId>,
    /// 虚拟窗口无法执行原生 NC 控制区；测试只记录标题栏命令。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) titlebar_commands: Vec<titlebar::TitleBarCommand>,
    /// 虚拟窗口没有原生系统菜单；测试只记录请求次数。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) titlebar_system_menu_requests: usize,
    /// 最近一次 Explorer 根同步对应的快照代次；渲染只在差异时延迟接线。
    side_view_roots_generation: Option<u64>,
    project_writer: Option<WorkspaceWriterClient>,
    startup_close_report: crate::persistence::startup::CloseIntentReport,
    startup_close_advance: Option<
        std::sync::mpsc::Receiver<
            Result<
                crate::persistence::close::StartupCloseAdvanceOutcome,
                crate::persistence::close::StartupCloseAdvanceError,
            >,
        >,
    >,
    /// 崩溃快照写线程 client 与本次运行身份；None = 只保留内存正文。
    snapshot_client: Option<crate::persistence::document_snapshot::writer::DocumentSnapshotClient>,
    snapshot_run_id: String,
    store_epoch: Option<String>,
    pending_final_project_snapshot: Option<ProjectSnapshot>,
    project_snapshot_recovery_failed: bool,
    close_in_progress: bool,
    close_completed: bool,
    application_close: Option<application_close::ApplicationClose>,
    pending_application_close: Option<gpui::AnyWindowHandle>,
    /// Deferred 应用关闭所携带的 Hooks 丢弃决定。
    pending_application_close_hooks_discard: bool,
    global_close: Option<GlobalCloseClient>,
    terminal_closes: BTreeMap<slterm_workspace::TerminalId, terminal_close::LocalTerminalClose>,
    terminal_close_batches: BTreeMap<uuid::Uuid, batch_close::LocalTerminalBatchClose>,
    pending_batch_commits: std::collections::BTreeSet<uuid::Uuid>,
    terminal_close_batch_members: BTreeMap<slterm_workspace::TerminalId, uuid::Uuid>,
    next_terminal_close_sequence: u64,
    project_closes: BTreeMap<ProjectId, project_close::LocalProjectClose>,
    projects: BTreeMap<ProjectId, Entity<ProjectView>>,
    pending_project_opens: VecDeque<ProjectOpenRequest>,
    active_project_open: Option<uuid::Uuid>,
    project_open_draining: bool,
    nav_project_menu: Option<NavProjectMenu>,
    nav_history_menu: Option<NavHistoryMenu>,
    /// 侧栏动作菜单：PopupMenu 实体、焦点模态与位置。
    sidebar_menu: Option<sidebar_menu::SidebarMenuState>,
    /// 导航投影跳过计数；仅诊断，不进入持久状态。
    nav_gate_skips: nav::NavGateSkips,
    /// 导航历史行：扫描结果与词法归属，不进入持久状态。
    agent_history: Vec<agent_history::AgentHistoryRow>,
    /// 历史视图可见性：只在首次可见时发起扫描，隐藏时取消在途扫描。
    agent_history_visible: bool,
    /// 历史归属派生缓存；项目快照代次变化即失效。
    agent_history_attribution: agent_history::AgentHistoryAttributionCache,
    nav_history_generation: u64,
    nav_restore_confirm: Option<nav::NavRestoreConfirm>,
    nav_remove_confirm: Option<NavRemoveConfirm>,
    terminal_close_confirm: Option<TerminalCloseConfirm>,
    tab_context_menu: Option<TabContextMenu>,
    terminal_rename_dialog: Option<TerminalRenameDialog>,
    terminal_context_menu: Option<TerminalContextMenu>,
    /// 测试注入的子进程探针：生产默认走 PTY 进程树快照。
    #[cfg(all(test, feature = "gpui-test-support"))]
    terminal_busy_probe_for_test: Option<Rc<dyn Fn(u32) -> bool>>,
    /// 行内重命名的输入框焦点注册；关闭编辑或失焦时注销。
    nav_rename_focus: Option<FocusRegistration>,
    build_directory_notice: Option<build_directory_notice::BuildDirectoryNotice>,
    /// 导航历史删除确认面：确认后才把来源移入系统回收站。
    nav_history_delete_confirm: Option<nav_history_delete::NavHistoryDeleteConfirm>,
    settings_import: Option<settings_import::PendingSettingsImport>,
    /// 加密备份导出对话框：类别、口令与导出进度。
    backup_dialog: Option<settings_backup::BackupDialog>,
    /// 诊断导出对话框：显式完整路径与导出进度。
    diagnostics_dialog: Option<settings_diagnostics::DiagnosticsDialog>,
    /// 清理对话框：分类候选预览与逐项执行结果。
    cleanup_dialog: Option<settings_cleanup::CleanupDialog>,
    /// AgentRoot 管理对话框：自定义根增删、改名、换目录与能力开关。
    agent_roots_dialog: Option<settings_agent_roots::AgentRootsDialog>,
    /// 屏幕看门狗与托盘快照的存活订阅：1 Hz `run_once` 通过订阅闸门。
    _watchdog_subscription: Option<crate::background_tasks::TaskSubscription>,
    /// 主窗原生 HWND 发布票据：随 AppRoot 销毁撤销，避免陈旧句柄残留。
    _window_hwnd_ticket: Option<crate::windowing::focus::WindowHwndTicket>,
    /// 套餐余量运行期协调器：状态机、凭据端口与注册表订阅。
    plan_balance: Option<settings_plan_balance::PlanBalanceRuntime>,
    /// 套餐凭据与结果对话框。
    plan_balance_dialog: Option<settings_plan_balance::PlanBalanceDialog>,
    /// AgentHooks 安装审查门命中的待确认原文；按 agent 分别保留。
    agent_hook_confirmations: Vec<settings_agents::AgentHookConfirmation>,
    /// 已提交但材料清理失败、等待只重试清理的 agent。
    agent_hook_cleanup_failures: std::collections::BTreeSet<slterm_settings::AgentHook>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    plan_balance_store_for_test:
        Option<std::sync::Arc<dyn crate::secrets::CredentialStore + Send + Sync>>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    plan_balance_fetch_for_test: Option<settings_plan_balance::PlanBalanceFetchHook>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    plan_balance_clock_for_test: Option<std::sync::Arc<dyn crate::plan_balance::service::Clock>>,
    /// 测试注入的自定义根保存端口；生产走统一设置写通道。
    #[cfg(all(test, feature = "gpui-test-support"))]
    agent_roots_save_for_test: Option<settings_agent_roots::AgentRootsSaveHook>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    builtin_agent_root_writes_save_for_test:
        Option<settings_agent_roots::BuiltinAgentRootWritesSaveHook>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    agent_roots_scan_for_test:
        Option<std::sync::Arc<dyn Fn() -> crate::agent_root_service::AgentRootsScan + Send + Sync>>,
    /// 测试注入的 Agent 基础配置保存端口；生产走统一设置写通道。
    #[cfg(all(test, feature = "gpui-test-support"))]
    agent_files_save_for_test: Option<settings_agents::AgentFilesConfigSaveHook>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    agent_files_load_for_test: Option<settings_agents::AgentFilesConfigLoadHook>,
    /// 测试模拟未加载态时阻止真实设置读取。
    #[cfg(all(test, feature = "gpui-test-support"))]
    agent_files_load_blocked_for_test: bool,
    update_prompt: Option<update_prompt::UpdatePrompt>,
    /// 重定位事务在途：候选根尚未被事务确认，其他快照命令不得覆盖。
    project_relocation_in_flight: Option<ProjectId>,
    /// 添加项目在途守卫：覆盖目录选择与打开 FIFO 提交两个阶段。
    project_add_in_flight: bool,
    /// 已选定新根、等待 Hooks 草稿处置的重定位目标。
    pending_project_relocation: Option<(ProjectId, CanonicalPath)>,
    /// 在途项目重定位提交成功后落地的 Hooks 丢弃决定。
    project_relocation_hooks_discard: bool,
    panel_ids: PanelIdAllocator,
    documents: DocumentRegistry,
    editor_git: BTreeMap<PanelId, editor_git::EditorGitState>,
    pending_commit_diffs: BTreeMap<CanonicalPath, commit::PendingCommitDiff>,
    /// Commit 破坏性写的唯一确认面；脏 Document 处置也在此完成。
    commit_confirmation: Option<commit::CommitConfirmation>,
    /// 保存完成后继续同一 Git 写；任一保存失败即取消。
    commit_write_after_save: Option<commit::CommitWriteAfterSave>,
    document_session_read_grants: BTreeMap<slterm_document::DocumentId, PathGrant>,
    /// 另存为成功后的精确单文件运行期写授权；仅本进程会话有效，不持久化。
    document_runtime_write_grants: BTreeMap<slterm_document::DocumentId, PathGrant>,
    document_autosave: crate::app_shell::document_autosave::DocumentAutosaveCoordinator,
    focused_document_view: Option<(slterm_document::DocumentId, slterm_workspace::ViewKey)>,
    terminals: Rc<RefCell<TerminalRegistry>>,
    agents: crate::agent_host::AgentHub,
    paged_documents:
        BTreeMap<slterm_document::DocumentId, Arc<crate::app_shell::paged_document::PagedDocument>>,
    document_syntax: BTreeMap<
        (slterm_document::DocumentId, slterm_document::LanguageId),
        Rc<RefCell<crate::app_shell::text_view::DocumentSyntax>>,
    >,
    markdown_render_services: crate::app_shell::markdown::MarkdownRenderServices,
    page_cache: Rc<RefCell<DocumentPageCache>>,
    git: Arc<crate::git::GitFacade>,
    /// 真实位置解析端口；Explorer 终端 cwd 与其它打开链共用同一实现。
    path_resolver: Arc<dyn crate::platform::document_paths::DocumentPathResolver>,
    /// 文件树单项操作唯一执行体；含阻塞 I/O，只在后台调用。
    file_operations: Arc<crate::app_shell::file_operation_service::FileOperationService>,
    /// Agent 全局目录快照；由后台任务在首帧后加载，前台不触碰 home。
    agent_global_dirs: Option<Vec<crate::agent_dirs::AgentGlobalDir>>,
    /// 自定义 Agent 根配置快照（与 `agent_global_dirs` 同批加载）。
    custom_agent_roots: Vec<slterm_settings::AgentRoot>,
    /// 内置根写能力；设置段投影与授权构造共用同一事实。
    builtin_agent_root_writes: std::collections::BTreeMap<slterm_settings::AgentRootId, bool>,
    /// 内置与自定义共用的真实目录查重与能力视图；加载失败时只保留内置根。
    agent_root_registry: Option<crate::agent_root_service::AgentRootRegistry>,
    /// 自定义根加载／查重失败的显式状态；不得伪装为空配置。
    #[allow(dead_code)] // 消费点归 AgentRoot 设置页错误条。
    agent_roots_error: Option<crate::agent_root_service::AgentRootLoadError>,
    /// 根快照是否已由后台加载完成；未完成时 Agent 树与授权保持空集。
    agent_roots_loaded: bool,
    /// 最近一次成功扫描的根基准；缺失根继续保留在「未发现」组。
    agent_roots_base: agent_files_roots::AgentRootsBase,
    /// 自定义根值非法或真实目录解析失败的未解析项；设置页显示专用错误。
    unresolved_agent_roots: Vec<slterm_settings::UnresolvedAgentRoot>,
    /// 上次扫描中词法合法但真实目录缺失的根身份（id + 词法路径）。
    missing_agent_roots: std::collections::BTreeSet<(slterm_settings::AgentRootId, String)>,
    /// 根集合中因路径非法或登记冲突而无法解析的根身份。
    unresolved_root_identities: std::collections::BTreeSet<(slterm_settings::AgentRootId, String)>,
    /// 已删除自定义根待清理的运行时清单；保存成功前保留待处理身份。
    pending_runtime_cleanup: std::collections::BTreeSet<slterm_settings::AgentRootId>,
    /// 正在写盘的运行时清单清理身份；失败时回退到待清理集合。
    runtime_cleanup_in_flight: std::collections::BTreeSet<slterm_settings::AgentRootId>,
    /// 当前配置声明的根身份；用于删除设置中已撤销根的分区。
    agent_root_identities: std::collections::BTreeSet<(slterm_settings::AgentRootId, String)>,
    /// 根扫描单任务闸门与合并位；手动与自动请求共用。
    agent_roots_scan_in_flight: bool,
    agent_roots_scan_again: bool,
    agent_roots_scan_manual: bool,
    agent_roots_scan_pending_manual: bool,
    /// Agent 文件视图上次是否可见；隐藏到可见触发自动扫描。
    agent_files_visible_last: bool,
    /// Agent 基础配置快照：按 CLI 展示过滤/别名与按根运行时清单。
    agent_files_config: slterm_settings::AgentFilesConfig,
    /// 配置解码或写盘失败的显式状态；不伪装成默认配置。
    agent_files_config_error: Option<settings_agents::AgentFilesConfigError>,
    /// 配置是否已由后台加载或测试注入；避免迟到回投覆盖新值。
    agent_files_config_loaded: bool,
    /// 配置保存单任务闸门；同页并发写只保留当前一次。
    agent_files_config_saving: bool,
    /// Explorer 与 Agent 文件树共享的应用会话内剪贴板；不在系统文本剪贴板。
    file_clipboard: Option<slterm_sidebar::FileClipboard>,
    /// Agent 粘贴冲突预检结果；等待用户决定时保留。
    agent_files_paste: Option<agent_files_ops::AgentFilesPastePending>,
    /// Agent 文件删除确认面；目标快照在打开时捕获。
    agent_files_delete_confirm: Option<agent_files::AgentFilesDeleteConfirm>,
    /// Explorer 粘贴冲突预检结果；与 Agent 共用 PasteService，不共用视图。
    explorer_paste: Option<explorer::ExplorerPastePending>,
    /// Explorer 删除确认面；回收站不可用时携带永久标记。
    explorer_delete_confirm: Option<explorer::ExplorerDeleteConfirm>,
    /// 回收站不可用后等待再次确认永久删除的目标集合。
    explorer_pending_permanent_delete: Option<Vec<CanonicalPath>>,
    system_open: Arc<dyn Fn(CanonicalPath) + Send + Sync>,
    #[allow(dead_code)] // 消费点 = Document 真实后台打开。
    document_open_service: Arc<crate::app_shell::documents::DocumentOpenService>,
    #[allow(dead_code)] // 消费点 = Document 单任务 FIFO 调度。
    document_open_active: bool,
    #[allow(dead_code)] // 消费点 = Document 打开请求队列。
    pending_document_opens: VecDeque<documents::DocumentOpenRequest>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    test_document_read_hold: Option<CanonicalPath>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    held_document_read: Option<(
        documents::DocumentOpenRequest,
        crate::app_shell::documents::ResolvedDocument,
    )>,
    /// 实时打开的后台读取占位：读取完成或失败后清理。
    opening_placeholders:
        BTreeMap<slterm_document::DocumentId, (ProjectId, PanelId, slterm_workspace::ViewKey)>,
    document_external_service: Arc<crate::app_shell::document_external::DocumentExternalService>,
    pending_document_relocations: BTreeMap<slterm_document::DocumentId, CanonicalPath>,
    pending_document_refreshes: std::collections::BTreeSet<slterm_document::DocumentId>,
    active_document_relocations: BTreeMap<slterm_document::DocumentId, CanonicalPath>,
    last_document_relocation_targets: BTreeMap<slterm_document::DocumentId, CanonicalPath>,
    document_relocation_aliases: BTreeMap<std::path::PathBuf, slterm_document::DocumentId>,
    fs_watch: Option<crate::app_shell::fs_watch::FsWatchHandle>,
    watcher_service: crate::app_shell::watcher_service::WatcherService<
        crate::app_shell::watcher_service::WatchRoot,
    >,
    pending_document_saves: std::collections::BTreeSet<slterm_document::DocumentId>,
    /// 关闭在途工作期间挂起的应用关闭所携带的 Document 决定。
    pending_application_close_decisions:
        BTreeMap<slterm_document::DocumentId, slterm_workspace::CloseDecision>,
    panel_subscriptions: BTreeMap<PanelId, Subscription>,
    panel_focus: BTreeMap<PanelId, FocusRegistration>,
    split_dividers: BTreeMap<(ProjectId, Vec<bool>), SplitDividerFocus>,
    split_drag: Option<SplitDrag>,
    tab_scrolls: BTreeMap<(ProjectId, PanelGroupId), ScrollHandle>,
    workspace_focus: FocusHandle,
    tasks: TaskService,
    focus_manager: FocusManager,
    focus_subscriptions: Option<FocusSubscriptions>,
    window_activation_subscription: Option<gpui::Subscription>,
    side_views: SideViewHost<Entity<SideView>>,
    side_view_focus: BTreeMap<SideViewId, FocusRegistration>,
    side_buttons: BTreeMap<SideViewId, SideButtonFocus>,
    /// 固定设置按钮的焦点注册；位于视图按钮顺序之外但可单独到达。
    settings_button_focus: SideButtonFocus,
    side_dividers: BTreeMap<SidebarDivider, SideDividerFocus>,
    sidebar_drag: Option<SidebarDrag>,
    side_button_drag: Option<SideButtonDrag>,
    side_button_menu: Option<SideButtonMenu>,
    settings_button_menu: Option<SettingsButtonMenu>,
    layout_menu: Option<LayoutMenu>,
    tab_list_menu: Option<TabListMenu>,
    language_selector_menu: Option<language_selector::LanguageSelectorMenu>,
    /// 关闭决定面：脏 Document 与 Hooks 草稿的唯一交互处置入口。
    close_decision: Option<close_decision::PendingCloseDecision>,
    close_failure: Option<close_failure::CloseFailureModal>,
    /// 用户选择「稍后处理」时的事实指纹；同一集合不再自动弹出。
    close_failure_dismissed: Option<String>,
    /// 从应用关闭决定面重试全部成功后自动继续退出。
    close_failure_resume_exit: bool,
    /// 本次显式关闭完成后是否重启；只随当前关闭事务存活，取消/拒绝/失败即撤回。
    restart_after_close: bool,
    /// 设置区正在重置的损坏侧栏状态；回执落定前禁用对应行。
    side_view_resets: std::collections::BTreeSet<SideViewId>,
    /// 强制退出进度与待保存文档；只由失败决定面与事件泵推进。
    force_exit_prompt: close_failure::ForceExitPrompt,
    /// 强制退出链代次；取消或重新进入后旧回执一律失效。
    force_exit_generation: u64,
    force_exit_after_decisions: bool,
    /// 退出卸载端口；正常与强制退出各执行一次。
    hooks_exit: Option<std::sync::Arc<dyn crate::ai_hook::HookExitPort>>,
    /// 本轮应用关闭是否已执行退出卸载；新关闭开始时复位。
    hook_exit_ran: bool,
    /// 强制退出已归档、等待退出卸载完成后再进入全局强制关闭。
    force_exit_after_hook_exit: bool,
    /// 强制退出决定面选择了丢弃 Hooks 草稿；归档成功后才真正清除。
    force_exit_hooks_discard: bool,
    /// 已停用但磁盘仍安装的 CLI 集成；未完成操作区提供显式重试。
    agent_hook_uninstall_pending: std::collections::BTreeSet<slterm_settings::AgentHook>,
    force_exit_save_ids: std::collections::BTreeSet<slterm_document::DocumentId>,
    force_exit_window: Option<gpui::AnyWindowHandle>,
    /// 强制退出全部 PTY 停止任务已完成（含本无会话）。
    force_exit_terminals_stopped: bool,
    /// 同一 typed 关闭拒绝原因的 2 秒提示去重；不按文案去重。
    close_rejection_notices: BTreeMap<CloseRejectReason, std::time::Instant>,
    /// 未知编码打开失败的显式编码重开面；保存待重试的同一打开请求。
    encoding_prompt: Option<encoding_prompt::PendingEncodingPrompt>,
    /// 磁盘保存冲突的唯一决定面。
    save_conflict: Option<save_conflict::PendingSaveConflict>,
    settings_overlay: Option<settings_overlay::SettingsOverlayHost>,
    side_view_persistence: AppRootPersistence,
    /// Hooks 草稿只按「面板实例＋CLI＋层级」隔离存活；项目移除与根重定位前守卫。
    hook_drafts: crate::ai_hook::draft_host::HooksDraftHost,
    /// 设置运行值与唯一写队列：项目 Settings 与无项目浮层共享。
    settings: crate::settings_state::SettingsStore,
    /// 快捷键用户覆盖的生效配置；启动装载，录制后立即热应用。
    pub(crate) keybind_config: keybind_config::KeybindConfig,
    /// 当前可见的 Markdown／Diff 派生视图；隐藏面板暂停共享编辑重算。
    visible_document_derived_views: Vec<slterm_workspace::ViewKey>,
    /// 设置运行值世代：任一视图提交或保存回执推进，驱动跨视图控件回填。
    settings_revision: u64,
    settings_load_warning: Option<crate::settings_state::SettingsLoadWarning>,
    /// 设置加载降级的未读标记：打开设置后清除，入口显示圆点。
    settings_unread: bool,
    /// 本次启动的修复聚合报告：首帧提示与设置页诊断记录共用。
    startup_report: startup_notices::StartupRepairReport,
    /// 上次已确认的报告指纹：同一报告不再重复提示。
    startup_notices_ack: Option<String>,
    /// 应用内通知保留面：错误与警告与系统 toast 独立，关闭只由用户显式操作。
    in_app_notices: Vec<crate::notify::InAppNotice>,
    /// AgentHooks 页的安装状态快照；None = 尚未探测。
    agent_integrations: Option<Vec<crate::ai_hook::integrations::AgentIntegration>>,
    agent_hooks_inspecting: bool,
    /// 安装/卸载失败的脱敏标记；成功后清除。
    agent_hooks_error: bool,
    /// 安装/卸载在途的 hook：设置已保存，磁盘尚未落定。
    agent_hook_applying: BTreeSet<slterm_settings::AgentHook>,
    /// 按 hook 保留的封闭失败类别；重试成功后清除。
    agent_hook_apply_failures:
        BTreeMap<slterm_settings::AgentHook, crate::ai_hook::integrations::HookApplyFailure>,
    /// statusline 桥接写入的最近一次上下文用量。
    agent_hook_usage: Option<crate::ai_hook::ContextUsage>,
    #[cfg(test)]
    agent_hooks_inspect_for_test: Option<AgentHooksInspectPort>,
    #[cfg(test)]
    agent_hook_apply_for_test: Option<AgentHookApplyPort>,
    #[cfg(test)]
    agent_hook_outcome_for_test: Option<AgentHookOutcomePort>,
    #[cfg(test)]
    agent_hook_confirm_for_test: Option<AgentHookConfirmPort>,
    /// 测试注入的只清理入口；生产走真实桥接材料清理。
    #[cfg(test)]
    agent_hook_cleanup_for_test: Option<AgentHookCleanupPort>,
    /// Hooks 编辑器的文档、在途载入与失败诊断。
    hooks_editor: hooks_page::HooksEditorState,
    /// 草稿文本同步代次：载入/保存/丢弃后自增，驱动编辑器回填。
    hooks_generation: u64,
    /// 设置模态对话框实例代次：关闭重开后旧异步回执据此丢弃。
    settings_dialog_generation: u64,
    #[cfg(test)]
    hooks_claude_dir_for_test: Option<std::path::PathBuf>,
    launcher: Box<dyn TerminalPanelLauncher>,
    project_paths: Arc<dyn ProjectPathResolver>,
    shell: CanonicalPath,
    /// 已应用的默认 Shell 设置值；变更时才重新解析探测链。
    resolved_shell_setting: Option<String>,
    /// 默认 Shell 热解析的目标代次与合并位：最新设置值驱动探测，旧回执丢弃。
    shell_resolve_desired: Option<Option<String>>,
    shell_resolve_generation: u64,
    shell_resolve_failed_generation: Option<u64>,
}

#[cfg(all(test, feature = "gpui-test-support"))]
impl AppRoot {
    /// 测试注入回收站端口；生产固定系统回收站。
    pub(crate) fn replace_file_operations_for_test(
        &mut self,
        service: crate::app_shell::file_operation_service::FileOperationService,
    ) {
        self.file_operations = std::sync::Arc::new(service);
    }

    /// 测试注入 Windows 集成端口；覆盖启动项外部变化与托盘不可用。
    pub(crate) fn replace_windows_for_test(
        &mut self,
        windows: std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    ) {
        self.windows = windows;
    }

    /// 测试注入 Agent 全局目录快照；避免触碰真实用户 home。
    pub(crate) fn replace_agent_global_dirs_for_test(
        &mut self,
        dirs: Vec<crate::agent_dirs::AgentGlobalDir>,
    ) {
        self.cancel_agent_roots_scan_for_test();
        self.agent_global_dirs = Some(dirs);
        self.rebuild_agent_root_registry_for_test();
    }

    fn cancel_agent_roots_scan_for_test(&mut self) {
        self.tasks
            .cancel(crate::app_shell::app_root::task_service::TaskId::AgentRootsScan);
        self.agent_roots_scan_in_flight = false;
        self.agent_roots_scan_again = false;
        self.agent_roots_scan_manual = false;
        self.agent_roots_scan_pending_manual = false;
    }

    /// 测试注入自定义 Agent 根配置；与内置目录快照同批生效。
    pub(crate) fn replace_custom_agent_roots_for_test(
        &mut self,
        roots: Vec<slterm_settings::AgentRoot>,
    ) {
        self.cancel_agent_roots_scan_for_test();
        self.custom_agent_roots = roots;
        self.rebuild_agent_root_registry_for_test();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_roots_save_for_test(
        &mut self,
        save: settings_agent_roots::AgentRootsSaveHook,
    ) {
        self.agent_roots_save_for_test = Some(save);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_builtin_agent_root_writes_save_for_test(
        &mut self,
        save: settings_agent_roots::BuiltinAgentRootWritesSaveHook,
    ) {
        self.builtin_agent_root_writes_save_for_test = Some(save);
    }

    /// 测试注入 Agent 基础配置；标记已加载，避免真实设置文件回投覆盖。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn replace_agent_files_config_for_test(
        &mut self,
        config: slterm_settings::AgentFilesConfig,
    ) {
        settings_agents::apply_agent_file_aliases(&config);
        self.agent_files_config = config;
        self.agent_files_config_error = None;
        self.agent_files_config_loaded = true;
    }

    /// 测试根不读取真实用户设置：默认配置视为已加载。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn mark_agent_files_config_loaded_for_test(&mut self) {
        self.agent_files_config_loaded = true;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_agent_files_save_for_test(
        &mut self,
        save: settings_agents::AgentFilesConfigSaveHook,
    ) {
        self.agent_files_save_for_test = Some(save);
    }

    pub(crate) fn set_agent_roots_scan_for_test(
        &mut self,
        scan: std::sync::Arc<dyn Fn() -> crate::agent_root_service::AgentRootsScan + Send + Sync>,
    ) {
        self.agent_roots_scan_for_test = Some(scan);
    }

    fn rebuild_agent_root_registry_for_test(&mut self) {
        let dirs = self.agent_global_dirs.clone().unwrap_or_default();
        let (registry, unresolved, missing_roots) =
            crate::agent_root_service::build_agent_root_registry_with_capabilities(
                &dirs,
                &self.custom_agent_roots,
                &self.builtin_agent_root_writes,
            );
        let scan = crate::agent_root_service::AgentRootsScan {
            dirs,
            roots: self.custom_agent_roots.clone(),
            builtin_writes: self.builtin_agent_root_writes.clone(),
            unresolved,
            missing_roots,
            registry,
            error: None,
        };
        let base = agent_files_roots::base_from_scan(&scan);
        self.missing_agent_roots = scan
            .missing_roots
            .iter()
            .map(|root| (root.id(), root.path().to_owned()))
            .collect();
        self.unresolved_root_identities = scan
            .unresolved
            .iter()
            .filter_map(|root| Some((root.id()?, root.path()?.to_owned())))
            .collect();
        self.unresolved_agent_roots = scan.unresolved;
        self.agent_root_registry = Some(scan.registry);
        self.agent_roots_error = None;
        self.agent_roots_loaded = true;
        self.agent_root_identities = base.known_identities();
        self.agent_roots_base = base;
    }
}

impl AppRoot {
    pub(super) fn next_settings_dialog_generation(&mut self) -> u64 {
        self.settings_dialog_generation = self.settings_dialog_generation.wrapping_add(1);
        self.settings_dialog_generation
    }

    pub(crate) fn new(
        panel_ids: PanelIdAllocator,
        shell: CanonicalPath,
        services: AppRootServices,
        window_hwnd_ticket: crate::windowing::focus::WindowHwndTicket,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let snapshot_client = services.snapshot_client.clone();
        let snapshot_run_id = services.snapshot_run_id.clone();
        let shell_events = services.shell_events.clone();
        let startup_close_report = services.startup_close_report;
        let mut root = Self::with_launcher(
            panel_ids,
            shell,
            Box::new(commands::LocalTerminalLauncher),
            services.persistence,
            Some(services.global_close),
            AppRootPorts {
                windows: services.windows,
                hooks_exit: services.hooks_exit,
            },
            services.raw_settings,
            cx,
        );
        root._window_hwnd_ticket = Some(window_hwnd_ticket);
        root.install_snapshot_client(snapshot_client, snapshot_run_id);
        // 启动自动更新检查登记进同一任务所有者：Once 订阅与延迟联网都由
        // AppRoot 生命周期持有，任务句柄不 detach。
        let update_events = shell_events;
        if let Some(task) =
            crate::update_check::start_task(cx.background_executor().clone(), move |result| {
                crate::app_shell::try_send_shell_event(
                    &update_events,
                    crate::app_shell::SltermShellEvent::UpdateAvailable(result),
                    "update-check",
                );
            })
            && let Err(error) =
                root.tasks
                    .register(TaskId::StartupUpdateCheck, CancellationToken::new(), task)
        {
            log::warn!("startup update check task registration failed: {error:?}");
        }
        // 别名识别不依赖 Agent 页面首次打开：启动后即后台装载 agent_files 段。
        root.ensure_agent_files_config_loading(cx);
        root.startup_close_report = startup_close_report;
        root.request_startup_close_advance(cx);
        root
    }

    #[allow(clippy::too_many_arguments)]
    fn with_launcher(
        panel_ids: PanelIdAllocator,
        shell: CanonicalPath,
        launcher: Box<dyn TerminalPanelLauncher>,
        mut persistence: AppRootPersistence,
        global_close: Option<GlobalCloseClient>,
        ports: AppRootPorts,
        startup_raw_settings: slterm_settings::RawSettings,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let AppRootPorts {
            windows,
            hooks_exit,
        } = ports;
        let workspace_focus = cx.focus_handle();
        let mut focus_manager = FocusManager::new(&workspace_focus);
        let project_writer = persistence.writer_client();
        let store_epoch = persistence.store_epoch();
        let project_snapshot_recovery_failed = persistence.project_snapshot_recovery_failed();
        let startup_agent_roots = persistence.take_startup_agent_roots();
        let snapshot = persistence.take_project_snapshot();
        let documents = persistence.take_documents();
        let sidebar_state = persistence.take_sidebar_state();
        let side_views = SideViewHost::new(sidebar_state, persistence.controller(cx));
        let parent = focus_manager.workspace_token();
        let mut side_buttons = BTreeMap::new();
        for view in SideViewId::ALL {
            let handle = cx.focus_handle().tab_stop(true);
            let registration = focus_manager
                .register(
                    &handle,
                    parent,
                    None,
                    side_views.state().button_is_visible(view),
                )
                .expect("活动栏按钮焦点注册必须唯一");
            side_buttons.insert(
                view,
                SideButtonFocus {
                    handle,
                    registration,
                },
            );
        }
        // 固定设置按钮独立于视图按钮顺序，始终可经 Tab 到达。
        let settings_handle = cx.focus_handle().tab_stop(true);
        let settings_registration = focus_manager
            .register(&settings_handle, parent, None, true)
            .expect("设置按钮焦点注册必须唯一");
        let settings_button_focus = SideButtonFocus {
            handle: settings_handle,
            registration: settings_registration,
        };
        let mut side_dividers = BTreeMap::new();
        for divider in [SidebarDivider::Width, SidebarDivider::Ratio] {
            let eligible = sidebar::divider_is_visible(side_views.state(), divider);
            let handle = cx.focus_handle().tab_stop(true);
            let registration = focus_manager
                .register(&handle, parent, None, eligible)
                .expect("侧栏分隔线焦点注册必须唯一");
            side_dividers.insert(
                divider,
                SideDividerFocus {
                    handle,
                    registration,
                },
            );
        }
        let mut side_view_focus = BTreeMap::new();
        for view in SideViewId::ALL {
            let Some(instance) = side_views.instance(view) else {
                continue;
            };
            let handle = instance
                .read(cx)
                .focus_handle
                .clone()
                .expect("生产 SideView 必须持有焦点句柄");
            let registration = focus_manager
                .register(&handle, parent, None, side_views.state().is_visible())
                .expect("SideView 焦点注册必须唯一");
            side_view_focus.insert(view, registration);
        }
        let mut projects = BTreeMap::new();
        let active = snapshot.registry().active();
        for project_id in snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| project.id())
        {
            let project = cx.new(ProjectView::new);
            let registration = focus_manager
                .register(
                    &project.read(cx).focus_handle,
                    parent,
                    Some(project_id),
                    active == Some(project_id),
                )
                .expect("恢复项目焦点注册必须唯一");
            project.update(cx, |project, _| {
                project.focus_registration = Some(registration);
            });
            projects.insert(project_id, project);
        }
        let settings_load_warning = cx
            .try_global::<crate::settings_state::SettingsLoadState>()
            .and_then(|state| state.warning);
        let startup_notices_ack = persistence.startup_notices_ack();
        let visible_document_derived_views = Self::visible_document_derived_view_keys_in(&snapshot);
        let mut root = Self {
            snapshot,
            snapshot_generation: 0,
            root_status_runtime: std::collections::BTreeMap::new(),
            windows,
            window_geometry: None,
            window_geometry_save_task: None,
            window_geometry_subscription: None,
            _ime_interceptor: cx.intercept_keystrokes(|_, _, cx| {
                if cx
                    .try_global::<crate::gpui_terminal::ImeComposition>()
                    .is_some_and(|state| state.active)
                {
                    cx.stop_propagation();
                }
            }),
            _keybind_interceptor: cx.intercept_keystrokes(|event, _, cx| {
                // IME 组合期间的按键由输入法观察者消费，不进入快捷键录制
                if cx
                    .try_global::<crate::gpui_terminal::ImeComposition>()
                    .is_some_and(|state| state.active)
                {
                    return;
                }
                let Some(recording) = cx.try_global::<keybind_config::KeybindRecording>().cloned()
                else {
                    return;
                };
                if recording.command.is_none() {
                    return;
                }
                let Some(owner) = recording.owner.clone() else {
                    cx.set_global(keybind_config::KeybindRecording::default());
                    return;
                };
                let keystroke = event.keystroke.clone();
                let owner_id = owner.entity_id();
                let handled = owner
                    .update(cx, |view, cx| {
                        if !view.shortcut_capture_allowed(owner_id, cx) {
                            return false;
                        }
                        view.record_shortcut_keystroke(keystroke, cx);
                        true
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                } else {
                    // 视图已销毁或宿主不可见：恢复普通派发，不留下全局录制闸门
                    cx.set_global(keybind_config::KeybindRecording::default());
                }
            }),
            resolved_shell_setting: None,
            shell_resolve_desired: None,
            shell_resolve_generation: 0,
            shell_resolve_failed_generation: None,
            machine_key: crate::platform::machine::machine_key(),
            update_install: None,
            update_install_resume: None,
            pending_update_prompt: None,
            last_update_result: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            update_install_arm_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            session_home_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            panic_next_command_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            titlebar_commands: Vec::new(),
            #[cfg(all(test, feature = "gpui-test-support"))]
            titlebar_system_menu_requests: 0,
            side_view_roots_generation: None,
            project_writer,
            startup_close_report: Default::default(),
            startup_close_advance: None,
            snapshot_client: None,
            snapshot_run_id: String::new(),
            store_epoch,
            pending_final_project_snapshot: None,
            project_snapshot_recovery_failed,
            close_in_progress: false,
            close_completed: false,
            application_close: None,
            pending_application_close: None,
            pending_application_close_hooks_discard: false,
            global_close,
            terminal_closes: BTreeMap::new(),
            terminal_close_batches: BTreeMap::new(),
            pending_batch_commits: std::collections::BTreeSet::new(),
            terminal_close_batch_members: BTreeMap::new(),
            next_terminal_close_sequence: 0,
            project_closes: BTreeMap::new(),
            projects,
            pending_project_opens: VecDeque::new(),
            active_project_open: None,
            project_open_draining: false,
            nav_project_menu: None,
            nav_history_menu: None,
            sidebar_menu: None,
            nav_gate_skips: nav::NavGateSkips::default(),
            agent_history: Vec::new(),
            agent_history_visible: false,
            agent_history_attribution: agent_history::AgentHistoryAttributionCache::default(),
            nav_history_generation: 0,
            nav_restore_confirm: None,
            nav_remove_confirm: None,
            terminal_close_confirm: None,
            tab_context_menu: None,
            terminal_rename_dialog: None,
            terminal_context_menu: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            terminal_busy_probe_for_test: None,
            nav_rename_focus: None,
            build_directory_notice: None,
            nav_history_delete_confirm: None,
            settings_import: None,
            backup_dialog: None,
            diagnostics_dialog: None,
            cleanup_dialog: None,
            agent_roots_dialog: None,
            _watchdog_subscription: crate::background_tasks::subscribe(
                crate::background_tasks::AGENT_SCREEN_WATCHDOG,
            ),
            _window_hwnd_ticket: None,
            plan_balance: None,
            plan_balance_dialog: None,
            agent_hook_confirmations: Vec::new(),
            agent_hook_cleanup_failures: std::collections::BTreeSet::new(),
            #[cfg(all(test, feature = "gpui-test-support"))]
            plan_balance_store_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            plan_balance_fetch_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            plan_balance_clock_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            agent_roots_save_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            builtin_agent_root_writes_save_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            agent_roots_scan_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            agent_files_save_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            agent_files_load_for_test: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            agent_files_load_blocked_for_test: false,
            agent_files_config: slterm_settings::AgentFilesConfig::default(),
            agent_files_config_error: None,
            agent_files_config_loaded: false,
            agent_files_config_saving: false,
            file_clipboard: None,
            agent_files_paste: None,
            agent_files_delete_confirm: None,
            explorer_paste: None,
            explorer_delete_confirm: None,
            explorer_pending_permanent_delete: None,
            update_prompt: None,
            project_relocation_in_flight: None,
            project_add_in_flight: false,
            pending_project_relocation: None,
            project_relocation_hooks_discard: false,
            panel_ids,
            documents,
            editor_git: BTreeMap::new(),
            pending_commit_diffs: BTreeMap::new(),
            commit_confirmation: None,
            commit_write_after_save: None,
            document_session_read_grants: BTreeMap::new(),
            document_runtime_write_grants: BTreeMap::new(),
            document_autosave: cx
                .try_global::<crate::app_shell::config::Settings>()
                .map(
                    crate::app_shell::document_autosave::DocumentAutosaveCoordinator::from_settings,
                )
                .unwrap_or_default(),
            focused_document_view: None,
            terminals: Rc::new(RefCell::new(TerminalRegistry::default())),
            agents: crate::agent_host::AgentHub::new(),
            paged_documents: BTreeMap::new(),
            document_syntax: BTreeMap::new(),
            markdown_render_services: crate::app_shell::markdown::MarkdownRenderServices::default(),
            page_cache: Rc::new(RefCell::new(DocumentPageCache::new())),
            git: Arc::new(crate::git::GitFacade::default()),
            path_resolver: Arc::new(crate::platform::document_paths::SystemDocumentPathResolver),
            file_operations: Arc::new(
                crate::app_shell::file_operation_service::FileOperationService::default(),
            ),
            agent_global_dirs: None,
            custom_agent_roots: Vec::new(),
            builtin_agent_root_writes: std::collections::BTreeMap::new(),
            agent_root_registry: startup_agent_roots,
            agent_roots_error: None,
            agent_roots_loaded: false,
            agent_roots_base: agent_files_roots::AgentRootsBase::default(),
            unresolved_agent_roots: Vec::new(),
            missing_agent_roots: std::collections::BTreeSet::new(),
            unresolved_root_identities: std::collections::BTreeSet::new(),
            pending_runtime_cleanup: std::collections::BTreeSet::new(),
            runtime_cleanup_in_flight: std::collections::BTreeSet::new(),
            agent_root_identities: std::collections::BTreeSet::new(),
            agent_roots_scan_in_flight: false,
            agent_roots_scan_again: false,
            agent_roots_scan_manual: false,
            agent_roots_scan_pending_manual: false,
            agent_files_visible_last: false,
            system_open: Arc::new(|path| {
                crate::platform::file_operations::open_in_system(path.as_path());
            }),
            document_open_service: Arc::new(
                crate::app_shell::documents::DocumentOpenService::default(),
            ),
            document_open_active: false,
            pending_document_opens: VecDeque::new(),
            #[cfg(all(test, feature = "gpui-test-support"))]
            test_document_read_hold: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            held_document_read: None,
            opening_placeholders: BTreeMap::new(),
            document_external_service: Arc::new(
                crate::app_shell::document_external::DocumentExternalService::default(),
            ),
            pending_document_relocations: BTreeMap::new(),
            pending_document_refreshes: std::collections::BTreeSet::new(),
            active_document_relocations: BTreeMap::new(),
            last_document_relocation_targets: BTreeMap::new(),
            document_relocation_aliases: BTreeMap::new(),
            fs_watch: crate::app_shell::fs_watch::FsWatchHandle::new(),
            watcher_service: crate::app_shell::watcher_service::WatcherService::new(),
            pending_document_saves: std::collections::BTreeSet::new(),
            pending_application_close_decisions: BTreeMap::new(),
            panel_subscriptions: BTreeMap::new(),
            panel_focus: BTreeMap::new(),
            split_dividers: BTreeMap::new(),
            split_drag: None,
            tab_scrolls: BTreeMap::new(),
            workspace_focus,
            tasks: TaskService::new(),
            focus_manager,
            focus_subscriptions: None,
            window_activation_subscription: None,
            side_views,
            side_view_focus,
            side_buttons,
            settings_button_focus,
            side_dividers,
            sidebar_drag: None,
            side_button_drag: None,
            side_button_menu: None,
            settings_button_menu: None,
            layout_menu: None,
            tab_list_menu: None,
            language_selector_menu: None,
            close_decision: None,
            close_failure: None,
            close_failure_dismissed: None,
            close_failure_resume_exit: false,
            restart_after_close: false,
            side_view_resets: std::collections::BTreeSet::new(),
            force_exit_prompt: close_failure::ForceExitPrompt::Normal,
            force_exit_generation: 0,
            force_exit_after_decisions: false,
            hooks_exit,
            hook_exit_ran: false,
            force_exit_after_hook_exit: false,
            force_exit_hooks_discard: false,
            agent_hook_uninstall_pending: std::collections::BTreeSet::new(),
            force_exit_save_ids: std::collections::BTreeSet::new(),
            force_exit_window: None,
            force_exit_terminals_stopped: false,
            close_rejection_notices: BTreeMap::new(),
            encoding_prompt: None,
            save_conflict: None,
            settings_overlay: None,
            side_view_persistence: persistence,
            hook_drafts: crate::ai_hook::draft_host::HooksDraftHost::default(),
            keybind_config: keybind_config::KeybindConfig::default(),
            settings: crate::settings_state::SettingsStore::new(startup_raw_settings),
            visible_document_derived_views,
            settings_revision: 0,
            settings_unread: settings_load_warning.is_some(),
            settings_load_warning,
            startup_report: startup_notices::StartupRepairReport::default(),
            startup_notices_ack,
            in_app_notices: Vec::new(),
            agent_integrations: None,
            agent_hooks_inspecting: false,
            agent_hooks_error: false,
            agent_hook_applying: BTreeSet::new(),
            agent_hook_apply_failures: BTreeMap::new(),
            agent_hook_usage: None,
            #[cfg(test)]
            agent_hooks_inspect_for_test: None,
            #[cfg(test)]
            agent_hook_apply_for_test: None,
            #[cfg(test)]
            agent_hook_outcome_for_test: None,
            #[cfg(test)]
            agent_hook_confirm_for_test: None,
            #[cfg(test)]
            agent_hook_cleanup_for_test: None,
            hooks_editor: hooks_page::HooksEditorState::default(),
            hooks_generation: 0,
            settings_dialog_generation: 0,
            #[cfg(test)]
            hooks_claude_dir_for_test: None,
            launcher,
            project_paths: Arc::new(SystemProjectPathResolver),
            shell,
        };
        root.initialize_keybind_config(cx);
        crate::ai_hook::refresh_managed_cli_configs(
            root.settings.values(),
            &std::collections::BTreeSet::new(),
        );
        root.start_agent_hook_alias_cache(cx);
        root.reconcile_fs_watch();
        root.reconcile_split_dividers(cx);
        root.reconcile_tab_scrolls(None);
        root.start_plan_balance_runtime(cx);
        let startup_report = startup_notices::StartupRepairReport {
            workspace: root.side_view_persistence.recovery_warning_count(),
            sidebar_version_reset: root.side_view_persistence.sidebar_version_reset(),
            agent_files_version_reset: root.side_view_persistence.agent_files_version_reset(),
            side_view_repaired: root.side_view_persistence.repaired_side_view_count(),
            side_view_damaged: root.side_view_persistence.damaged_side_view_count(),
        };
        let repairs_suppressed =
            !startup_notices::should_announce(root.startup_notices_ack.as_deref(), &startup_report);
        root.startup_report = startup_report.clone();
        if !repairs_suppressed {
            if startup_report.workspace > 0 {
                let repair_count = startup_report.workspace;
                cx.defer(move |cx| {
                    events::notify_workspace_repairs(repair_count, cx);
                });
            }
            if startup_report.sidebar_version_reset {
                cx.defer(events::notify_sidebar_layout_reset);
            }
            if startup_report.agent_files_version_reset {
                cx.defer(events::notify_agent_files_state_reset);
            }
            if startup_report.side_view_repaired > 0 {
                let repaired = startup_report.side_view_repaired;
                cx.defer(move |cx| events::notify_side_view_states_repaired(repaired, cx));
            }
            if startup_report.side_view_damaged > 0 {
                let damaged = startup_report.side_view_damaged;
                cx.defer(move |cx| events::notify_side_view_states_damaged(damaged, cx));
            }
        }
        if let Some(warning) = root.settings_load_warning {
            cx.defer(move |cx| events::notify_settings_degraded(warning, cx));
        }
        let unavailable_roots = root
            .snapshot
            .registry()
            .projects()
            .iter()
            .filter(|project| project.root_status() != slterm_workspace::ProjectRootStatus::Ready)
            .count();
        if unavailable_roots > 0 {
            cx.defer(move |cx| events::notify_project_roots_unavailable(unavailable_roots, cx));
        }
        root
    }

    pub(crate) fn observe_focus(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.focus_subscriptions = Some(FocusSubscriptions::new(
            cx,
            window,
            |root, window, cx| root.sync_focus(window, cx),
            |root, window, cx| root.recover_focus(window, cx),
        ));
        // 通知漏斗的唯一前台状态写入口：激活观察在注册时先按当前窗口状态同步一次。
        self.window_activation_subscription =
            Some(cx.observe_window_activation(window, |_root, window, _cx| {
                crate::notify::set_foreground(window.is_window_active());
            }));
    }

    /// 快照只在候选提交后进入既有写队列；关闭屏障期间仅更新内存并延期发布。
    fn commit_project_snapshot(&mut self, snapshot: ProjectSnapshot, cx: &mut App) {
        self.split_drag = None;
        self.snapshot_generation = self.snapshot_generation.wrapping_add(1);
        let previous = std::mem::replace(&mut self.snapshot, snapshot);
        self.reconcile_document_registry(cx);
        self.reconcile_split_dividers(cx);
        self.reconcile_tab_scrolls(Some(&previous));
        self.sync_project_visibility(cx);
        self.reconcile_fs_watch();
        self.reconcile_document_derived_views(cx);
        if self.project_snapshot_recovery_failed {
            return;
        }
        if self.close_facts_block_snapshot_commands() {
            self.pending_final_project_snapshot = Some(self.snapshot.clone());
            return;
        }
        self.publish_project_snapshot();
    }

    /// 已知初始提交失败后恢复最新普通写；未知结果继续保持写屏障。
    pub(super) fn resume_deferred_project_snapshot(&mut self) {
        if self.pending_final_project_snapshot.is_some()
            && self.ensure_project_snapshot_command_allowed().is_ok()
        {
            self.publish_project_snapshot();
        }
    }

    fn publish_project_snapshot(&mut self) {
        let Some(writer) = &self.project_writer else {
            return;
        };
        match writer.save_project_snapshot(&self.snapshot) {
            Ok(()) => self.pending_final_project_snapshot = None,
            Err(error) => {
                self.pending_final_project_snapshot = Some(self.snapshot.clone());
                log::warn!("could not queue project snapshot: {error}");
            }
        }
    }

    pub(crate) fn current_authorization_generation(&self) -> u64 {
        crate::app_shell::authorization::current_generation()
    }

    /// 撤销或路径身份变化必须推进代次，使旧计划与在途保存失败。
    pub(crate) fn advance_authorization_generation(&self) -> u64 {
        crate::app_shell::authorization::advance_generation()
    }

    pub(crate) const fn project_snapshot_recovery_failed(&self) -> bool {
        self.project_snapshot_recovery_failed
    }

    pub(crate) const fn snapshot(&self) -> &ProjectSnapshot {
        &self.snapshot
    }
}

impl Drop for AppRoot {
    fn drop(&mut self) {
        // watcher 线程属于本运行根：Drop 是最终所有者路径，关闭通道并 join，
        // 不把终止证明留给下一条前台事件。
        if let Some(mut watch) = self.fs_watch.take() {
            watch.shutdown();
        }
        if self.project_snapshot_recovery_failed
            || self.ensure_project_snapshot_command_allowed().is_err()
        {
            return;
        }
        let (Some(writer), Some(snapshot)) =
            (&self.project_writer, &self.pending_final_project_snapshot)
        else {
            return;
        };
        if let Err(error) = writer.save_final_project_snapshot(snapshot) {
            log::warn!("could not queue final project snapshot: {error}");
        }
    }
}

use project_view::ProjectView;
use projects::ProjectOpenRequest;
