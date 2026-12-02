//! `workspace.db` 的专用写线程、ViewState 与项目聚合去抖调度。
//!
//! 前台只提交不可变状态；SQLite 连接、失败待写副本与退出冲刷均由写线程独占。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slterm_path::AppPaths;
use slterm_sidebar::SidebarState;
use slterm_workspace::{
    CloseScope, ProjectId, ProjectSnapshot, SideViewId, ViewKey, ViewKeyError, ViewState,
    ViewStateError, ViewStateRegistry,
};

use super::close::{
    CloseCommitError, CloseCommitStatus, CloseStoreError, PersistedCloseIntent,
    ProjectCleanupError, StartupCloseAdvanceError, StartupCloseAdvanceOutcome,
};
use super::database::DatabaseError;
use super::journal::{
    JournalError, JournalRegistration, JournalStatus, JournalStep, ManagedJournal,
};
use super::metadata::MetadataError;
use super::operation::{Operation, OperationError, OperationRegistration, RegistrationOutcome};
use super::project::ProjectStoreError;
use super::sidebar::SidebarStateStoreError;
use super::startup::abandon::AbandonError;
use super::startup::{ForceExitOutcome, MaintenanceError, MaintenanceStage};
use super::view_state::{ViewStateStoreError, remove_project_from_side_view_state};
use super::window_geometry::WindowGeometryStoreError;
use super::workspace::WorkspaceDatabase;
use crate::windowing::geometry::WindowGeometry;
use slterm_runtime_protocol::OperationStatus;

const VIEW_STATE_DEBOUNCE: Duration = Duration::from_millis(500);
const SIDEBAR_STATE_DEBOUNCE: Duration = Duration::from_millis(500);
const WINDOW_GEOMETRY_DEBOUNCE: Duration = Duration::from_millis(500);
const PROJECT_SNAPSHOT_DEBOUNCE: Duration = Duration::from_secs(2);
const COMMAND_CAPACITY: usize = 64;

/// 一次显式或退出前冲刷的实际写入结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceFlushReport {
    pub(crate) written: usize,
    pub(crate) failed: usize,
}

/// 后台工作区状态写失败；分类信息不携带路径、SQL 或状态正文。
pub(crate) enum WorkspaceWriteFailure {
    ViewState(ViewStateWriteFailure),
    SidebarState(SidebarStateStoreError),
    WindowGeometry(WindowGeometryStoreError),
    ProjectSnapshot(ProjectStoreError),
}

/// 后台 ViewState 写失败；保留键与分类错误，不携带状态正文。
pub(crate) struct ViewStateWriteFailure {
    key: ViewKey,
    error: ViewStateStoreError,
}

impl ViewStateWriteFailure {
    pub(crate) const fn key(&self) -> &ViewKey {
        &self.key
    }

    pub(crate) const fn error(&self) -> &ViewStateStoreError {
        &self.error
    }
}

/// 写线程请求或启动失败；展示文本不包含 SQL、路径或状态内容。
#[derive(Debug)]
pub(crate) enum WorkspaceWriterError {
    Open(DatabaseError),
    Recovery(crate::persistence::startup::WorkspaceOpenError),
    Spawn(std::io::Error),
    Metadata(MetadataError),
    ProcessCreated(std::io::Error),
    MaintenanceNeedsAttention(MaintenanceStage),
    Maintenance(MaintenanceError),
    ViewKey(ViewKeyError),
    ViewState(ViewStateError),
    QueueFull,
    FlushFailed,
    Stopped,
    ControlPlaneCleanupFailed,
    FinalCommitDecisionFailed,
}

impl fmt::Display for WorkspaceWriterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(_) => formatter.write_str("工作区数据库打开失败"),
            Self::Recovery(_) => formatter.write_str("工作区数据库恢复失败"),
            Self::Spawn(_) => formatter.write_str("工作区写线程启动失败"),
            Self::Metadata(_) => formatter.write_str("工作区运行标记提交失败"),
            Self::ProcessCreated(_) => formatter.write_str("进程创建时间读取失败"),
            Self::MaintenanceNeedsAttention(stage) => {
                let stage = match stage {
                    MaintenanceStage::Journal => "Journal",
                    MaintenanceStage::MaintenanceRequests => "维护请求／恢复点",
                    MaintenanceStage::CloseIntents => "关闭意图",
                };
                write!(formatter, "工作区启动维护需要人工处理：{stage}")
            }
            Self::Maintenance(_) => formatter.write_str("工作区启动维护执行失败"),
            Self::ViewKey(_) => formatter.write_str("ViewState 的 ViewKey 编码失败"),
            Self::ViewState(error) => fmt::Display::fmt(error, formatter),
            Self::QueueFull => formatter.write_str("工作区写队列已满"),
            Self::FlushFailed => formatter.write_str("工作区状态最终冲刷失败"),
            Self::Stopped => formatter.write_str("工作区写线程已停止"),
            Self::ControlPlaneCleanupFailed => {
                formatter.write_str("控制面清理失败，保持未正常退出")
            }
            Self::FinalCommitDecisionFailed => {
                formatter.write_str("最终退出确认失败，保持未正常退出")
            }
        }
    }
}

impl std::error::Error for WorkspaceWriterError {}

/// 工作区备份收集结果：写线程内从持久事实读取，供加密备份逻辑投影。
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceBackupParts {
    pub snapshot: ProjectSnapshot,
    pub view_states: Vec<(String, String)>,
    pub sidebar: Option<String>,
    pub window_geometry: Option<WindowGeometry>,
}

enum Command {
    AdvanceStartupCloseFacts {
        registry: Arc<ViewStateRegistry>,
        response: SyncSender<Result<StartupCloseAdvanceOutcome, StartupCloseAdvanceError>>,
    },
    SaveViewState {
        key_json: String,
        key: ViewKey,
        state: Box<ViewState>,
    },
    /// 删除无法修复的侧栏状态；只由设置「未完成操作」区的显式确认触发。
    DeleteSideViewState {
        key: ViewKey,
        response: SyncSender<Result<bool, ViewStateStoreError>>,
    },
    /// 强制退出准备：归档整库后按关闭意图阶段删除事实。
    PrepareForceExit {
        response: SyncSender<Result<ForceExitOutcome, AbandonError>>,
    },
    /// 强制退出停写：不再冲刷待写副本，也不提交正常退出事实。
    ShutdownDiscard {
        response: SyncSender<Result<(), WorkspaceWriterError>>,
    },
    SaveProjectSnapshot {
        snapshot: Box<ProjectSnapshot>,
    },
    /// Runtime 写操作：跳过去抖立即提交事务，回执携带真实提交结果。
    CommitProjectSnapshot {
        snapshot: Box<ProjectSnapshot>,
        response: SyncSender<Result<(), ProjectStoreError>>,
    },
    CommitCloseIntent {
        snapshot: Box<ProjectSnapshot>,
        registration: Box<PersistedCloseIntent>,
        response: SyncSender<Result<PersistedCloseIntent, CloseCommitError>>,
    },
    CommitProjectCloseIntent {
        snapshot: Box<ProjectSnapshot>,
        registration: Box<PersistedCloseIntent>,
        response: SyncSender<Result<PersistedCloseIntent, CloseCommitError>>,
    },
    CleanupProjectClose {
        current: Box<PersistedCloseIntent>,
        registry: Arc<ViewStateRegistry>,
        response: SyncSender<Result<PersistedCloseIntent, ProjectCleanupError>>,
    },
    AdvanceCloseIntent {
        current: Box<PersistedCloseIntent>,
        next: CloseCommitStatus,
        response: SyncSender<Result<PersistedCloseIntent, CloseStoreError>>,
    },
    QueryOperation {
        operation_id: String,
        response: SyncSender<Result<Option<Operation>, OperationError>>,
    },
    /// 工作区备份收集：先冲刷去抖状态，再读取全部持久事实。
    CollectWorkspaceParts {
        machine_key: String,
        response: SyncSender<Result<WorkspaceBackupParts, String>>,
    },
    /// 列出可撤回恢复点。
    ListRecoveryPoints {
        response: SyncSender<Result<Vec<String>, String>>,
    },
    /// 运行期登记撤回请求。
    StageBackupUndo {
        point_id: String,
        response:
            SyncSender<Result<crate::persistence::maintenance_request::MaintenanceRequest, String>>,
    },
    /// 历史隔离批次状态与逐项事实的整体替换。
    UpsertQuarantineBatch {
        record: Box<crate::history_quarantine::persist::QuarantineBatchRecord>,
        response: SyncSender<Result<(), DatabaseError>>,
    },
    /// 永久删除完成后移除批次记录。
    RemoveQuarantineBatch {
        batch_id: crate::history_quarantine::QuarantineBatchId,
        response: SyncSender<Result<bool, DatabaseError>>,
    },
    /// 撤销尚未应用的暂存恢复：删除维护请求与暂存材料。
    DiscardPreparedMaintenanceRequest {
        request_id: String,
        response: SyncSender<Result<(), String>>,
    },
    /// 运行期登记加密备份恢复：唯一写线程执行暂存与维护请求登记。
    StageBackupRestore {
        archive: Box<crate::encrypted_backup::BackupArchive>,
        selection: crate::encrypted_backup::BackupSelection,
        response:
            SyncSender<Result<crate::persistence::maintenance_request::MaintenanceRequest, String>>,
    },
    RegisterOperation {
        registration: Box<OperationRegistration>,
        response: SyncSender<Result<RegistrationOutcome, OperationError>>,
    },
    TransitionOperation {
        operation_id: String,
        next: OperationStatus,
        result: Option<serde_json::Value>,
        error: Option<serde_json::Value>,
        response: SyncSender<Result<Operation, OperationError>>,
    },
    RegisterJournal {
        registration: Box<JournalRegistration>,
        response: SyncSender<Result<ManagedJournal, JournalError>>,
    },
    TransitionJournal {
        journal_id: String,
        next: JournalStatus,
        after: Option<[u8; 32]>,
        response: SyncSender<Result<ManagedJournal, JournalError>>,
    },
    RecordJournalStep {
        journal_id: String,
        step_key: String,
        after: [u8; 32],
        response: SyncSender<Result<JournalStep, JournalError>>,
    },
    SaveSidebarState {
        state: Box<SidebarState>,
    },
    SaveWindowGeometry {
        machine_key: String,
        geometry: Box<WindowGeometry>,
    },
    Flush {
        response: SyncSender<WorkspaceFlushReport>,
    },
    Shutdown {
        response: SyncSender<WorkspaceFlushReport>,
    },
}

/// UI 持有的非阻塞写入口；生命周期与退出冲刷由外部 owner 独占。
#[derive(Clone, Debug)]
pub(crate) struct WorkspaceWriterClient {
    commands: SyncSender<Command>,
    /// 实体退出时移交的最终状态；Flush 或 owner shutdown 时由后台排空。
    final_states: SyncSender<(ViewKey, ViewState)>,
    /// 应用级侧栏只有一份待终态，独立于普通命令队列。
    final_sidebar_state: SyncSender<SidebarState>,
    /// 项目聚合只有一份待终态，独立于普通命令队列。
    final_project_snapshot: SyncSender<ProjectSnapshot>,
}

impl WorkspaceWriterClient {
    /// 启动后非阻塞请求唯一写线程推进可安全关闭事实。
    pub(crate) fn advance_startup_close_facts(
        &self,
        registry: Arc<ViewStateRegistry>,
    ) -> Result<
        Receiver<Result<StartupCloseAdvanceOutcome, StartupCloseAdvanceError>>,
        WorkspaceWriterError,
    > {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::AdvanceStartupCloseFacts { registry, response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞提交最新 ViewState；调用方保留自己的内存状态，队列满时可稍后重试。
    pub(crate) fn save_view_state(
        &self,
        key: &ViewKey,
        state: &ViewState,
    ) -> Result<(), WorkspaceWriterError> {
        let command = view_state_command(key, state)?;
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 强制退出准备：归档成功后才清理未完成关闭事实。
    pub(crate) fn prepare_force_exit(
        &self,
    ) -> Result<Receiver<Result<ForceExitOutcome, AbandonError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::PrepareForceExit { response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 删除一条损坏的侧栏状态；回执对应真实删除结果，供设置区结算。
    pub(crate) fn delete_side_view_state(
        &self,
        id: SideViewId,
    ) -> Result<Receiver<Result<bool, ViewStateStoreError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        let key = ViewKey::SideView { side_view_id: id };
        self.commands
            .try_send(Command::DeleteSideViewState { key, response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞提交最新项目聚合快照；同一时刻只保留一个待写版本。
    pub(crate) fn save_project_snapshot(
        &self,
        snapshot: &ProjectSnapshot,
    ) -> Result<(), WorkspaceWriterError> {
        self.commands
            .try_send(Command::SaveProjectSnapshot {
                snapshot: Box::new(snapshot.clone()),
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 非阻塞请求立即提交项目快照；事务结果经容量 1 回执返回。
    ///
    /// 供 Runtime 写操作把成功回执推迟到真实持久提交之后；普通 UI 修改
    /// 仍走 [`Self::save_project_snapshot`] 的 2 秒去抖。
    pub(crate) fn commit_project_snapshot(
        &self,
        snapshot: &ProjectSnapshot,
    ) -> Result<Receiver<Result<(), ProjectStoreError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::CommitProjectSnapshot {
                snapshot: Box::new(snapshot.clone()),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞提交项目快照与关闭意图的原子组合事务，实际结果只经独立回执返回。
    pub(crate) fn commit_close_intent(
        &self,
        snapshot: &ProjectSnapshot,
        registration: &PersistedCloseIntent,
    ) -> Result<Receiver<Result<PersistedCloseIntent, CloseCommitError>>, WorkspaceWriterError>
    {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::CommitCloseIntent {
                snapshot: Box::new(snapshot.clone()),
                registration: Box::new(registration.clone()),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞提交项目关闭初始事务，实际结果只经独立回执返回。
    pub(crate) fn commit_project_close_intent(
        &self,
        snapshot: &ProjectSnapshot,
        registration: &PersistedCloseIntent,
    ) -> Result<Receiver<Result<PersistedCloseIntent, CloseCommitError>>, WorkspaceWriterError>
    {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::CommitProjectCloseIntent {
                snapshot: Box::new(snapshot.clone()),
                registration: Box::new(registration.clone()),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞清理项目关闭事实；ViewState schema 注册表随命令移交唯一写线程。
    pub(crate) fn cleanup_project_close(
        &self,
        current: &PersistedCloseIntent,
        registry: Arc<ViewStateRegistry>,
    ) -> Result<Receiver<Result<PersistedCloseIntent, ProjectCleanupError>>, WorkspaceWriterError>
    {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::CleanupProjectClose {
                current: Box::new(current.clone()),
                registry,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞推进关闭头状态；旧状态、指纹与当前世代由唯一写线程复核。
    pub(crate) fn advance_close_intent(
        &self,
        current: &PersistedCloseIntent,
        next: CloseCommitStatus,
    ) -> Result<Receiver<Result<PersistedCloseIntent, CloseStoreError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::AdvanceCloseIntent {
                current: Box::new(current.clone()),
                next,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞登记 Runtime 写操作；幂等判定与世代闸门由唯一写线程执行。
    pub(crate) fn register_operation(
        &self,
        registration: OperationRegistration,
    ) -> Result<Receiver<Result<RegistrationOutcome, OperationError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::RegisterOperation {
                registration: Box::new(registration),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞推进 Runtime 写操作状态；非法边与世代冲突不改写。
    pub(crate) fn transition_operation(
        &self,
        operation_id: &str,
        next: OperationStatus,
        result: Option<serde_json::Value>,
        error: Option<serde_json::Value>,
    ) -> Result<Receiver<Result<Operation, OperationError>>, WorkspaceWriterError> {
        let (response, completed) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::TransitionOperation {
                operation_id: operation_id.to_owned(),
                next,
                result,
                error,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(completed)
    }

    /// 非阻塞查询显式操作结果；调用方在后台等待，视图显隐不改变持久结果。
    pub(crate) fn query_operation(
        &self,
        operation_id: &str,
    ) -> Result<Receiver<Result<Option<Operation>, OperationError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::QueryOperation {
                operation_id: operation_id.to_owned(),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞登记 Journal；调用方只能在后台等待独立回执。
    pub(crate) fn register_journal(
        &self,
        registration: JournalRegistration,
    ) -> Result<Receiver<Result<ManagedJournal, JournalError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::RegisterJournal {
                registration: Box::new(registration),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞推进 Journal 状态；状态机与世代校验仍由唯一写线程执行。
    pub(crate) fn transition_journal(
        &self,
        journal_id: &str,
        next: JournalStatus,
        after: Option<[u8; 32]>,
    ) -> Result<Receiver<Result<ManagedJournal, JournalError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::TransitionJournal {
                journal_id: journal_id.to_owned(),
                next,
                after,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞记录步骤 outcome；调用方只能在后台等待独立回执。
    pub(crate) fn record_journal_step(
        &self,
        journal_id: &str,
        step_key: &str,
        after: [u8; 32],
    ) -> Result<Receiver<Result<JournalStep, JournalError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::RecordJournalStep {
                journal_id: journal_id.to_owned(),
                step_key: step_key.to_owned(),
                after,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞提交最新侧栏组织状态；同一时刻只保留一个待写版本。
    pub(crate) fn save_sidebar_state(
        &self,
        state: &SidebarState,
    ) -> Result<(), WorkspaceWriterError> {
        self.commands
            .try_send(Command::SaveSidebarState {
                state: Box::new(state.clone()),
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 非阻塞提交最新窗口几何；同一机器只保留一个待写版本。
    pub(crate) fn save_window_geometry(
        &self,
        machine_key: &str,
        geometry: &WindowGeometry,
    ) -> Result<(), WorkspaceWriterError> {
        self.commands
            .try_send(Command::SaveWindowGeometry {
                machine_key: machine_key.to_owned(),
                geometry: Box::new(*geometry),
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 非阻塞移交项目快照最终状态；只由 AppRoot 在退出时调用。
    pub(crate) fn save_final_project_snapshot(
        &self,
        snapshot: &ProjectSnapshot,
    ) -> Result<(), WorkspaceWriterError> {
        self.final_project_snapshot
            .try_send(snapshot.clone())
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 非阻塞提交历史隔离批次状态；调用方只能在后台等待独立回执。
    pub(crate) fn upsert_quarantine_batch(
        &self,
        record: &crate::history_quarantine::persist::QuarantineBatchRecord,
    ) -> Result<Receiver<Result<(), DatabaseError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::UpsertQuarantineBatch {
                record: Box::new(record.clone()),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞移除历史隔离批次记录；调用方只能在后台等待独立回执。
    pub(crate) fn remove_quarantine_batch(
        &self,
        batch_id: crate::history_quarantine::QuarantineBatchId,
    ) -> Result<Receiver<Result<bool, DatabaseError>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::RemoveQuarantineBatch { batch_id, response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞请求工作区备份收集；调用方只能在后台等待独立回执。
    pub(crate) fn collect_workspace_parts(
        &self,
        machine_key: &str,
    ) -> Result<Receiver<Result<WorkspaceBackupParts, String>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::CollectWorkspaceParts {
                machine_key: machine_key.to_owned(),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞列出可撤回恢复点；调用方只能在后台等待独立回执。
    pub(crate) fn list_recovery_points(
        &self,
    ) -> Result<Receiver<Result<Vec<String>, String>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::ListRecoveryPoints { response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞登记撤回请求；调用方只能在后台等待独立回执。
    pub(crate) fn stage_backup_undo(
        &self,
        point_id: &str,
    ) -> Result<
        Receiver<Result<crate::persistence::maintenance_request::MaintenanceRequest, String>>,
        WorkspaceWriterError,
    > {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::StageBackupUndo {
                point_id: point_id.to_owned(),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞撤销尚未应用的暂存恢复；调用方在后台等待回执。
    pub(crate) fn discard_prepared_maintenance_request(
        &self,
        request_id: &str,
    ) -> Result<Receiver<Result<(), String>>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::DiscardPreparedMaintenanceRequest {
                request_id: request_id.to_owned(),
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞登记备份恢复维护请求；调用方只能在后台等待独立回执。
    pub(crate) fn stage_backup_restore(
        &self,
        archive: &crate::encrypted_backup::BackupArchive,
        selection: crate::encrypted_backup::BackupSelection,
    ) -> Result<
        Receiver<Result<crate::persistence::maintenance_request::MaintenanceRequest, String>>,
        WorkspaceWriterError,
    > {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::StageBackupRestore {
                archive: Box::new(archive.clone()),
                selection,
                response,
            })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞请求一次实际冲刷；结果由后台线程等待，失败可重试。
    pub(crate) fn flush(&self) -> Result<Receiver<WorkspaceFlushReport>, WorkspaceWriterError> {
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .try_send(Command::Flush { response })
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })?;
        Ok(result)
    }

    /// 非阻塞移交侧栏最终组织状态；只由持久化 owner 在退出时调用。
    pub(crate) fn save_final_sidebar_state(
        &self,
        state: &SidebarState,
    ) -> Result<(), WorkspaceWriterError> {
        self.final_sidebar_state
            .try_send(state.clone())
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }

    /// 非阻塞移交退出终态；正常命令队列满不丢弃这份最后恢复事实。
    pub(crate) fn save_final_view_state(
        &self,
        key: &ViewKey,
        state: &ViewState,
    ) -> Result<(), WorkspaceWriterError> {
        // 终态无需去抖键，但仍执行同一身份与作用域校验。
        let _ = view_state_command(key, state)?;
        self.final_states
            .try_send((key.clone(), state.clone()))
            .map_err(|error| match error {
                TrySendError::Full(_) => WorkspaceWriterError::QueueFull,
                TrySendError::Disconnected(_) => WorkspaceWriterError::Stopped,
            })
    }
}

fn view_state_command(key: &ViewKey, state: &ViewState) -> Result<Command, WorkspaceWriterError> {
    let key_json = key
        .to_canonical_json()
        .map_err(WorkspaceWriterError::ViewKey)?;
    state.scope(key).map_err(WorkspaceWriterError::ViewState)?;
    Ok(Command::SaveViewState {
        key_json,
        key: key.clone(),
        state: Box::new(state.clone()),
    })
}

/// 工作区库唯一写线程句柄；显式 shutdown 与 Drop 共用退出冲刷路径。
pub(crate) struct WorkspaceWriter {
    commands: SyncSender<Command>,
    final_state_sender: SyncSender<(ViewKey, ViewState)>,
    final_sidebar_sender: SyncSender<SidebarState>,
    final_project_sender: SyncSender<ProjectSnapshot>,
    failures: Option<Receiver<WorkspaceWriteFailure>>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    join_completion_probe: Option<SyncSender<()>>,
}

impl WorkspaceWriter {
    /// 在调用线程等待数据库打开与线程启动；生产只由启动协调器后台调用。
    pub(crate) fn start(paths: AppPaths) -> Result<Self, WorkspaceWriterError> {
        let (commands, receiver) = mpsc::sync_channel(COMMAND_CAPACITY);
        let (final_states, final_state_receiver) = mpsc::sync_channel(COMMAND_CAPACITY);
        let (final_sidebar_state, final_sidebar_receiver) = mpsc::sync_channel(1);
        let (final_project_snapshot, final_project_receiver) = mpsc::sync_channel(1);
        let (failure_sender, failures) = mpsc::sync_channel(1);
        let (startup, started) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("slterm-workspace-writer".to_owned())
            .spawn(move || {
                run(
                    paths,
                    receiver,
                    failure_sender,
                    startup,
                    FinalStateReceivers {
                        view_states: final_state_receiver,
                        sidebar_state: final_sidebar_receiver,
                        project_snapshot: final_project_receiver,
                    },
                )
            })
            .map_err(WorkspaceWriterError::Spawn)?;
        match started.recv() {
            Ok(Ok(())) => Ok(Self {
                commands,
                final_state_sender: final_states,
                final_sidebar_sender: final_sidebar_state,
                final_project_sender: final_project_snapshot,
                failures: Some(failures),
                worker: Some(worker),
                #[cfg(test)]
                join_completion_probe: None,
            }),
            Ok(Err(error)) => {
                let _ = worker.join();
                Err(WorkspaceWriterError::Open(error))
            }
            Err(_) => {
                let _ = worker.join();
                Err(WorkspaceWriterError::Stopped)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_join_completion_probe(&mut self, probe: SyncSender<()>) {
        self.join_completion_probe = Some(probe);
    }

    pub(crate) fn client(&self) -> WorkspaceWriterClient {
        WorkspaceWriterClient {
            commands: self.commands.clone(),
            final_states: self.final_state_sender.clone(),
            final_sidebar_state: self.final_sidebar_sender.clone(),
            final_project_snapshot: self.final_project_sender.clone(),
        }
    }

    /// 外部 owner 的维护写与 UI client 共用同一提交逻辑。
    pub(crate) fn save_view_state(
        &self,
        key: &ViewKey,
        state: &ViewState,
    ) -> Result<(), WorkspaceWriterError> {
        if self.worker.is_none() {
            return Err(WorkspaceWriterError::Stopped);
        }
        self.client().save_view_state(key, state)
    }

    /// 外部 owner 与 UI client 共用同一项目聚合快照写队列。
    pub(crate) fn save_project_snapshot(
        &self,
        snapshot: &ProjectSnapshot,
    ) -> Result<(), WorkspaceWriterError> {
        if self.worker.is_none() {
            return Err(WorkspaceWriterError::Stopped);
        }
        self.client().save_project_snapshot(snapshot)
    }

    /// 将唯一失败接收端移交壳事件转发器；只能取走一次。
    pub(crate) fn take_failure_receiver(&mut self) -> Option<Receiver<WorkspaceWriteFailure>> {
        self.failures.take()
    }

    /// 非阻塞收割一条失败通知；容量为一时，已有通知即代表仍有失败待处理。
    pub(crate) fn try_recv_failure(&self) -> Option<WorkspaceWriteFailure> {
        self.failures.as_ref()?.try_recv().ok()
    }

    /// 立即重试全部待写状态并等待结果；生产只在后台执行体调用。
    pub(crate) fn flush(&self) -> Result<WorkspaceFlushReport, WorkspaceWriterError> {
        if self.worker.is_none() {
            return Err(WorkspaceWriterError::Stopped);
        }
        let (response, result) = mpsc::sync_channel(1);
        self.commands
            .send(Command::Flush { response })
            .map_err(|_| WorkspaceWriterError::Stopped)?;
        result.recv().map_err(|_| WorkspaceWriterError::Stopped)
    }

    /// 退出前重试全部待写状态，再关闭连接并回收线程。
    pub(crate) fn shutdown(mut self) -> Result<WorkspaceFlushReport, WorkspaceWriterError> {
        self.finish()
    }

    /// 强制退出：不冲刷待写状态，也不提交正常退出事实，只回收写线程。
    pub(crate) fn shutdown_discard(mut self) -> Result<(), WorkspaceWriterError> {
        let Some(worker) = self.worker.take() else {
            return Err(WorkspaceWriterError::Stopped);
        };
        let (response, result) = mpsc::sync_channel(1);
        let outcome = self
            .commands
            .send(Command::ShutdownDiscard { response })
            .map_err(|_| WorkspaceWriterError::Stopped)
            .and_then(|()| result.recv().map_err(|_| WorkspaceWriterError::Stopped))
            .and_then(std::convert::identity);
        let _ = worker.join();
        outcome
    }

    fn finish(&mut self) -> Result<WorkspaceFlushReport, WorkspaceWriterError> {
        let Some(worker) = self.worker.take() else {
            return Err(WorkspaceWriterError::Stopped);
        };
        let (response, result) = mpsc::sync_channel(1);
        let report = self
            .commands
            .send(Command::Shutdown { response })
            .map_err(|_| WorkspaceWriterError::Stopped)
            .and_then(|()| result.recv().map_err(|_| WorkspaceWriterError::Stopped));
        let _ = worker.join();
        #[cfg(test)]
        if let Some(probe) = self.join_completion_probe.take() {
            // 测试回执只在真实 JoinHandle::join 返回后发出。
            let _ = probe.try_send(());
        }
        report
    }
}

impl Drop for WorkspaceWriter {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.finish();
        }
    }
}

struct PendingViewState {
    key: ViewKey,
    state: ViewState,
    due: Option<Instant>,
}

struct PendingProjectSnapshot {
    snapshot: ProjectSnapshot,
    due: Option<Instant>,
}

struct PendingSidebarState {
    state: SidebarState,
    due: Option<Instant>,
}

struct PendingWindowGeometry {
    machine_key: String,
    geometry: WindowGeometry,
    due: Option<Instant>,
}

struct FinalStateReceivers {
    view_states: Receiver<(ViewKey, ViewState)>,
    sidebar_state: Receiver<SidebarState>,
    project_snapshot: Receiver<ProjectSnapshot>,
}

#[derive(Default)]
struct PendingWrites {
    view_states: BTreeMap<String, PendingViewState>,
    sidebar_state: Option<PendingSidebarState>,
    window_geometry: Option<PendingWindowGeometry>,
    project_snapshot: Option<PendingProjectSnapshot>,
}

#[derive(Default)]
struct PendingProjectCleanup {
    discarded_view_keys: Vec<String>,
    changed_side_views: Vec<(String, ViewState)>,
}

impl PendingProjectCleanup {
    fn apply(self, pending: &mut PendingWrites) {
        pending.project_snapshot = None;
        for key_json in self.discarded_view_keys {
            pending.view_states.remove(&key_json);
        }
        for (key_json, state) in self.changed_side_views {
            if let Some(pending) = pending.view_states.get_mut(&key_json) {
                pending.state = state;
            }
        }
    }
}

/// 预先计算待写副本清理，确保数据库提交后不再发生可能失败的转换。
fn prepare_pending_project_cleanup(
    pending: &PendingWrites,
    project_id: ProjectId,
    registry: &ViewStateRegistry,
) -> Result<PendingProjectCleanup, ProjectCleanupError> {
    let mut cleanup = PendingProjectCleanup::default();
    for (key_json, pending_view) in &pending.view_states {
        if pending_view.key.project_id() == Some(project_id) {
            cleanup.discarded_view_keys.push(key_json.clone());
            continue;
        }
        let ViewKey::SideView { side_view_id } = &pending_view.key else {
            continue;
        };
        if !matches!(
            side_view_id,
            SideViewId::Nav | SideViewId::Explorer | SideViewId::AgentHistory
        ) {
            continue;
        }
        if let Some(state) = remove_project_from_side_view_state(
            *side_view_id,
            &pending_view.state,
            project_id,
            registry,
        )
        .map_err(ProjectCleanupError::ViewState)?
        {
            cleanup.changed_side_views.push((key_json.clone(), state));
        }
    }
    Ok(cleanup)
}

fn run(
    paths: AppPaths,
    commands: Receiver<Command>,
    failures: SyncSender<WorkspaceWriteFailure>,
    startup: SyncSender<Result<(), DatabaseError>>,
    final_states: FinalStateReceivers,
) {
    let mut store = match WorkspaceDatabase::open(&paths) {
        Ok(store) => {
            let _ = startup.send(Ok(()));
            store
        }
        Err(error) => {
            let _ = startup.send(Err(error));
            return;
        }
    };
    let mut pending = PendingWrites::default();
    loop {
        let wait = next_wait(&pending);
        let command = match wait {
            Some(wait) => match commands.recv_timeout(wait) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    write_pending(&mut store, &mut pending, &failures, true, &final_states);
                    return;
                }
            },
            None => match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => {
                    write_pending(&mut store, &mut pending, &failures, true, &final_states);
                    return;
                }
            },
        };
        let Some(command) = command else {
            write_pending(&mut store, &mut pending, &failures, false, &final_states);
            continue;
        };
        match command {
            Command::AdvanceStartupCloseFacts { registry, response } => {
                let archive_dir = paths.local_root().join("recovery-abandon");
                let result = store.advance_startup_close_facts(&archive_dir, &registry);
                let _ = response.send(result);
            }
            Command::SaveViewState {
                key_json,
                key,
                state,
            } => {
                pending.view_states.insert(
                    key_json,
                    PendingViewState {
                        key,
                        state: *state,
                        due: Some(Instant::now() + VIEW_STATE_DEBOUNCE),
                    },
                );
            }
            Command::DeleteSideViewState { key, response } => {
                let key_json = key.to_canonical_json().ok();
                let result = store.delete_view_state(&key);
                if let Some(key_json) = key_json {
                    // 删除后不得让同一键的旧去抖副本复活记录。
                    pending.view_states.remove(&key_json);
                }
                crate::audit::record(crate::audit::AuditEvent::new(
                    "view_state_reset",
                    "settings",
                    if result.is_ok() {
                        crate::audit::AuditResult::Ok
                    } else {
                        crate::audit::AuditResult::Error
                    },
                ));
                let _ = response.send(result);
            }
            Command::PrepareForceExit { response } => {
                let archive_dir = paths.local_root().join("recovery-abandon");
                let result = super::startup::prepare_force_exit(&mut store, &archive_dir);
                let _ = response.send(result);
            }
            Command::ShutdownDiscard { response } => {
                // 强制退出：不写待写副本、不提交正常退出事实，直接结束写线程。
                let _ = response.send(Ok(()));
                return;
            }
            Command::CollectWorkspaceParts {
                machine_key,
                response,
            } => {
                // 先冲刷去抖与终态，收集结果与最新持久事实一致。
                write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let _ = response.send(collect_workspace_parts(&mut store, &machine_key));
            }
            Command::UpsertQuarantineBatch { record, response } => {
                let result = store.upsert_quarantine_batch(&record);
                let _ = response.send(result);
            }
            Command::RemoveQuarantineBatch { batch_id, response } => {
                let result = store.remove_quarantine_batch(batch_id);
                let _ = response.send(result);
            }
            Command::ListRecoveryPoints { response } => {
                write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let _ = response.send(
                    store
                        .applied_recovery_points()
                        .map_err(|error| format!("列出恢复点失败: {error}")),
                );
            }
            Command::StageBackupUndo { point_id, response } => {
                write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let _ = response.send(crate::encrypted_backup::maintenance::stage_undo(
                    &mut store, &paths, &point_id,
                ));
            }
            Command::DiscardPreparedMaintenanceRequest {
                request_id,
                response,
            } => {
                write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let result = discard_prepared_request(&mut store, &paths, &request_id);
                let _ = response.send(result);
            }
            Command::StageBackupRestore {
                archive,
                selection,
                response,
            } => {
                write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let _ = response.send(crate::encrypted_backup::maintenance::stage_restore(
                    &mut store, &paths, &archive, selection,
                ));
            }
            Command::SaveProjectSnapshot { snapshot } => {
                pending.project_snapshot = Some(PendingProjectSnapshot {
                    snapshot: *snapshot,
                    due: Some(Instant::now() + PROJECT_SNAPSHOT_DEBOUNCE),
                });
            }
            Command::CommitProjectSnapshot { snapshot, response } => {
                // 立即事务覆盖同代去抖副本；回执只在事务提交或失败后发送。
                pending.project_snapshot = None;
                let result = store.save_project_snapshot(&snapshot);
                let _ = response.send(result);
            }
            Command::CommitCloseIntent {
                snapshot,
                registration,
                response,
            } => {
                drain_final_states(&final_states, &mut pending);
                let result = store.commit_close_intent(&snapshot, &registration);
                if result.is_ok() {
                    // 关闭快照已成为最新事实，旧普通与终态副本不得随后反写。
                    pending.project_snapshot = None;
                }
                let _ = response.send(result);
            }
            Command::CommitProjectCloseIntent {
                snapshot,
                registration,
                response,
            } => {
                drain_final_states(&final_states, &mut pending);
                let result = store.commit_project_close_intent(&snapshot, &registration);
                if result.is_ok() {
                    // 中间保留事实同样不能被旧项目快照覆盖。
                    pending.project_snapshot = None;
                }
                let _ = response.send(result);
            }
            Command::CleanupProjectClose {
                current,
                registry,
                response,
            } => {
                drain_final_states(&final_states, &mut pending);
                let prepared = match current.scope {
                    CloseScope::Project { project_id } => {
                        prepare_pending_project_cleanup(&pending, project_id, &registry)
                    }
                    _ => Ok(PendingProjectCleanup::default()),
                };
                let result = match prepared {
                    Ok(prepared) => {
                        let archive_dir = paths.local_root().join("recovery-abandon");
                        let result = store.cleanup_project_close_with_archive(
                            &current,
                            &registry,
                            Some(&archive_dir),
                        );
                        if result.is_ok() {
                            // 磁盘与待写副本同步删除，旧 SideView 分区不得复活。
                            prepared.apply(&mut pending);
                        }
                        result
                    }
                    Err(error) => Err(error),
                };
                let _ = response.send(result);
            }
            Command::AdvanceCloseIntent {
                current,
                next,
                response,
            } => {
                let result = store.advance_close_intent(
                    &current.close_id,
                    current.commit_status,
                    next,
                    current.intent.fingerprint(),
                    &current.store_epoch,
                );
                let _ = response.send(result);
            }
            Command::QueryOperation {
                operation_id,
                response,
            } => {
                let result = store.operation(&operation_id);
                let _ = response.send(result);
            }
            Command::RegisterOperation {
                registration,
                response,
            } => {
                let result = store.register_operation(*registration);
                let _ = response.send(result);
            }
            Command::TransitionOperation {
                operation_id,
                next,
                result,
                error,
                response,
            } => {
                let outcome = store.transition_operation(&operation_id, next, result, error);
                let _ = response.send(outcome);
            }
            Command::RegisterJournal {
                registration,
                response,
            } => {
                let result = store.register_journal(*registration);
                let _ = response.send(result);
            }
            Command::TransitionJournal {
                journal_id,
                next,
                after,
                response,
            } => {
                let result = store.transition_journal(&journal_id, next, after);
                let _ = response.send(result);
            }
            Command::RecordJournalStep {
                journal_id,
                step_key,
                after,
                response,
            } => {
                let result = store.record_step_after(&journal_id, &step_key, after);
                let _ = response.send(result);
            }
            Command::SaveSidebarState { state } => {
                pending.sidebar_state = Some(PendingSidebarState {
                    state: *state,
                    due: Some(Instant::now() + SIDEBAR_STATE_DEBOUNCE),
                });
            }
            Command::SaveWindowGeometry {
                machine_key,
                geometry,
            } => {
                pending.window_geometry = Some(PendingWindowGeometry {
                    machine_key,
                    geometry: *geometry,
                    due: Some(Instant::now() + WINDOW_GEOMETRY_DEBOUNCE),
                });
            }
            Command::Flush { response } => {
                let report =
                    write_pending(&mut store, &mut pending, &failures, true, &final_states);
                let _ = response.send(report);
                continue;
            }
            Command::Shutdown { response } => {
                let report =
                    write_pending(&mut store, &mut pending, &failures, true, &final_states);
                // 正常关闭后刷新灾难副本：全部待写已落定，副本代表最新事实。
                if report.failed == 0
                    && let Err(error) = store.refresh_disaster_copy(&paths)
                {
                    log::warn!("workspace disaster copy refresh failed: {error}");
                }
                let _ = response.send(report);
                return;
            }
        }
        write_pending(&mut store, &mut pending, &failures, false, &final_states);
    }
}

fn next_wait(pending: &PendingWrites) -> Option<Duration> {
    let now = Instant::now();
    pending
        .view_states
        .values()
        .filter_map(|pending| pending.due)
        .chain(
            pending
                .sidebar_state
                .as_ref()
                .and_then(|pending| pending.due),
        )
        .chain(
            pending
                .window_geometry
                .as_ref()
                .and_then(|pending| pending.due),
        )
        .chain(
            pending
                .project_snapshot
                .as_ref()
                .and_then(|pending| pending.due),
        )
        .map(|due| due.saturating_duration_since(now))
        .min()
}

/// 终态队列与 flush 共用同一待写集合，最后提交覆盖普通队列旧副本。
fn drain_final_states(final_states: &FinalStateReceivers, pending: &mut PendingWrites) {
    for (key, state) in final_states.view_states.try_iter() {
        let Command::SaveViewState {
            key_json,
            key,
            state,
        } = view_state_command(&key, &state).expect("终态 ViewState 入队前已完成校验")
        else {
            unreachable!()
        };
        pending.view_states.insert(
            key_json,
            PendingViewState {
                key,
                state: *state,
                due: Some(Instant::now()),
            },
        );
    }
    for state in final_states.sidebar_state.try_iter() {
        pending.sidebar_state = Some(PendingSidebarState {
            state,
            due: Some(Instant::now()),
        });
    }
    for snapshot in final_states.project_snapshot.try_iter() {
        pending.project_snapshot = Some(PendingProjectSnapshot {
            snapshot,
            due: Some(Instant::now()),
        });
    }
}

/// 写到期项或全部项；失败项保留最新副本并取消定时器，等后续修改或显式冲刷重试。
/// 读取工作区备份所需的全部持久事实；几何只按请求机器读取。
pub(crate) fn collect_workspace_parts(
    store: &mut WorkspaceDatabase,
    machine_key: &str,
) -> Result<WorkspaceBackupParts, String> {
    let snapshot = store
        .load_project_snapshot()
        .map_err(|error| format!("读取项目快照失败: {error}"))?;
    let view_states = store
        .all_view_states()
        .map_err(|error| format!("读取 ViewState 失败: {error}"))?;
    let sidebar = store
        .sidebar_state()
        .map_err(|error| format!("读取侧栏状态失败: {error}"))?
        .map(|recovery| recovery.state.to_canonical_json())
        .transpose()
        .map_err(|error| format!("侧栏状态编码失败: {error}"))?;
    let window_geometry = store
        .window_geometry(machine_key)
        .map_err(|error| format!("读取窗口几何失败: {error}"))?;
    Ok(WorkspaceBackupParts {
        snapshot,
        view_states,
        sidebar,
        window_geometry,
    })
}

/// 撤销尚未应用的暂存恢复：只删除暂存请求与材料，不触碰备份文件。
fn discard_prepared_request(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
    request_id: &str,
) -> Result<(), String> {
    use crate::persistence::maintenance_request::MaintenanceRequestStatus;

    let request = store
        .maintenance_request(request_id)
        .map_err(|error| format!("读取暂存请求失败: {error}"))?
        .ok_or_else(|| "暂存请求不存在".to_owned())?;
    if request.kind != "backup.restore" {
        return Err("只能撤销暂存的恢复请求".to_owned());
    }
    if request.status != MaintenanceRequestStatus::Prepared {
        return Err("暂存请求已开始应用，不能撤销".to_owned());
    }
    let current_epoch = store
        .metadata()
        .map_err(|error| format!("读取工作区世代失败: {error}"))?
        .map(|metadata| metadata.store_epoch)
        .unwrap_or_default();
    if request.store_epoch != current_epoch {
        return Err("暂存请求不属于当前运行世代".to_owned());
    }
    store
        .discard_prepared_maintenance_request(request_id)
        .map_err(|error| format!("删除暂存请求失败: {error}"))?;
    let staged = paths.local_root().join(&request.staged_path);
    match std::fs::remove_file(&staged) {
        Ok(()) => {
            if let Some(parent) = staged.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log::warn!("删除暂存材料失败: {error}"),
    }
    crate::audit::record(crate::audit::AuditEvent::new(
        "backup_restore_discard",
        "staged",
        crate::audit::AuditResult::Ok,
    ));
    Ok(())
}

fn write_pending(
    store: &mut WorkspaceDatabase,
    pending: &mut PendingWrites,
    failures: &SyncSender<WorkspaceWriteFailure>,
    all: bool,
    final_states: &FinalStateReceivers,
) -> WorkspaceFlushReport {
    if all {
        drain_final_states(final_states, pending);
    }
    let now = Instant::now();
    let ready = pending
        .view_states
        .iter()
        .filter(|(_, pending)| all || pending.due.is_some_and(|due| due <= now))
        .map(|(key_json, _)| key_json.clone())
        .collect::<Vec<_>>();
    let mut report = WorkspaceFlushReport::default();
    for key_json in ready {
        let result = {
            let pending = pending
                .view_states
                .get(&key_json)
                .expect("待写键在单线程写循环中不得消失");
            store.save_view_state(&pending.key, &pending.state)
        };
        match result {
            Ok(_) => {
                pending.view_states.remove(&key_json);
                report.written += 1;
            }
            Err(error) => {
                let pending = pending
                    .view_states
                    .get_mut(&key_json)
                    .expect("失败待写键必须保留");
                pending.due = None;
                let key = pending.key.clone();
                report.failed += 1;
                // 容量为一时，已有信号已代表失败；待写副本不随通知丢弃。
                let _ =
                    failures.try_send(WorkspaceWriteFailure::ViewState(ViewStateWriteFailure {
                        key,
                        error,
                    }));
            }
        }
    }

    let sidebar_ready = pending
        .sidebar_state
        .as_ref()
        .is_some_and(|pending| all || pending.due.is_some_and(|due| due <= now));
    if sidebar_ready {
        let result = {
            let sidebar = pending
                .sidebar_state
                .as_ref()
                .expect("就绪侧栏状态必须存在");
            store.save_sidebar_state(&sidebar.state)
        };
        match result {
            Ok(()) => {
                pending.sidebar_state = None;
                report.written += 1;
            }
            Err(error) => {
                let sidebar = pending
                    .sidebar_state
                    .as_mut()
                    .expect("失败侧栏状态必须保留");
                sidebar.due = None;
                report.failed += 1;
                let _ = failures.try_send(WorkspaceWriteFailure::SidebarState(error));
            }
        }
    }

    let geometry_ready = pending
        .window_geometry
        .as_ref()
        .is_some_and(|pending| all || pending.due.is_some_and(|due| due <= now));
    if geometry_ready {
        let result = {
            let geometry = pending
                .window_geometry
                .as_ref()
                .expect("就绪窗口几何必须存在");
            store.save_window_geometry(&geometry.machine_key, &geometry.geometry)
        };
        match result {
            Ok(()) => {
                pending.window_geometry = None;
                report.written += 1;
            }
            Err(error) => {
                let geometry = pending
                    .window_geometry
                    .as_mut()
                    .expect("失败窗口几何必须保留");
                geometry.due = None;
                report.failed += 1;
                let _ = failures.try_send(WorkspaceWriteFailure::WindowGeometry(error));
            }
        }
    }

    let project_ready = pending
        .project_snapshot
        .as_ref()
        .is_some_and(|pending| all || pending.due.is_some_and(|due| due <= now));
    if project_ready {
        let result = {
            let project = pending
                .project_snapshot
                .as_ref()
                .expect("就绪项目快照必须存在");
            store.save_project_snapshot(&project.snapshot)
        };
        match result {
            Ok(()) => {
                pending.project_snapshot = None;
                report.written += 1;
            }
            Err(error) => {
                let project = pending
                    .project_snapshot
                    .as_mut()
                    .expect("失败项目快照必须保留");
                project.due = None;
                report.failed += 1;
                let _ = failures.try_send(WorkspaceWriteFailure::ProjectSnapshot(error));
            }
        }
    }
    report
}

/// 将写失败逐条转换为非阻塞壳通知；失败通道关闭后线程自然退出。
pub(crate) fn spawn_workspace_failure_forwarder(
    failures: Receiver<WorkspaceWriteFailure>,
    mut notify: impl FnMut() + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("slterm-workspace-events".into())
        .spawn(move || {
            while failures.recv().is_ok() {
                notify();
            }
        })
}

#[cfg(test)]
#[path = "workspace_writer_close_advance_tests.rs"]
mod workspace_writer_close_advance_tests;

#[cfg(test)]
#[path = "workspace_writer_tests.rs"]
mod workspace_writer_tests;
