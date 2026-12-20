//! 关闭意图的规范化持久记录与顺序提交端口。

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use slterm_document::DocumentId;
use slterm_workspace::{
    CloseDecision, CloseIntent, CloseObject, CloseScope, CloseTarget, ProjectId, ProjectSnapshot,
    TerminalId, ViewStateRegistry,
};

use super::database::DatabaseError;
use super::metadata::store_epoch_is_current;
use super::project::{
    PreparedProjectSnapshot, ProjectStoreError, delete_project_documents_in_transaction,
};
use super::view_state::{ViewStateStoreError, delete_project_view_states_in_transaction};
use super::workspace::WorkspaceDatabase;

/// 关闭事实的提交进度；只允许按声明顺序推进一步。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseCommitStatus {
    Collected,
    StateCommitted,
    PtyStopped,
    CleanupCommitted,
    Completed,
}

impl CloseCommitStatus {
    pub(crate) const ALL: [Self; 5] = [
        Self::Collected,
        Self::StateCommitted,
        Self::PtyStopped,
        Self::CleanupCommitted,
        Self::Completed,
    ];

    const fn successor(self) -> Option<Self> {
        match self {
            Self::Collected => Some(Self::StateCommitted),
            Self::StateCommitted => Some(Self::PtyStopped),
            Self::PtyStopped => Some(Self::CleanupCommitted),
            Self::CleanupCommitted => Some(Self::Completed),
            Self::Completed => None,
        }
    }
}

/// application 已构造对象身份的完整关闭事实；存储端口不解释对象类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PersistedCloseIntent {
    pub(crate) close_id: String,
    /// 含 Save 决定的关闭事实必须携带真实保存成功证据后才允许登记/推进。
    pub(crate) save_completed: bool,
    pub(crate) scope: CloseScope,
    pub(crate) store_epoch: String,
    pub(crate) intent: CloseIntent<CloseTarget>,
    pub(crate) commit_status: CloseCommitStatus,
}

impl PersistedCloseIntent {
    fn requires_save(&self) -> bool {
        self.intent
            .objects()
            .any(|object| object.decision == CloseDecision::Save)
    }
}

/// 关闭意图读写失败；错误展示不携带对象、路径、SQL 或指纹正文。
#[derive(Debug)]
pub(crate) enum CloseStoreError {
    InvalidRegistration,
    CloseIdConflict,
    UnknownCloseIntent,
    CloseConflict,
    InvalidTransition,
    StoreEpochConflict,
    CorruptRecord,
    Database(DatabaseError),
}

impl fmt::Display for CloseStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRegistration => "关闭意图登记字段无效",
            Self::CloseIdConflict => "关闭意图 ID 已存在",
            Self::UnknownCloseIntent => "关闭意图不存在",
            Self::CloseConflict => "关闭意图前置事实已变化",
            Self::InvalidTransition => "关闭意图状态转换无效",
            Self::StoreEpochConflict => "关闭意图世代不是当前工作区世代",
            Self::CorruptRecord => "关闭意图持久记录损坏",
            Self::Database(_) => "关闭意图数据库操作失败",
        })
    }
}

impl std::error::Error for CloseStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

/// 项目快照与关闭意图组合提交失败；展示文本不携带快照、对象或 SQLite 细节。
#[derive(Debug)]
pub(crate) enum CloseCommitError {
    Project(ProjectStoreError),
    Close(CloseStoreError),
    Database(DatabaseError),
}

impl fmt::Display for CloseCommitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Project(_) => "关闭提交的项目快照保存失败",
            Self::Close(_) => "关闭提交的意图登记或状态推进失败",
            Self::Database(_) => "关闭提交数据库事务失败",
        })
    }
}

impl std::error::Error for CloseCommitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Project(error) => Some(error),
            Self::Close(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

/// 启动推进关闭事实的计数；失败项保留事实并计入待处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartupCloseAdvanceOutcome {
    pub(crate) discarded: usize,
    pub(crate) advanced: usize,
    pub(crate) pending: usize,
    pub(crate) failed: usize,
}

/// 单条启动关闭事实的推进分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupCloseStep {
    Discarded,
    Advanced,
    Pending,
}

/// 启动推进关闭事实的失败；只暴露封闭类别。
#[derive(Debug)]
pub(crate) enum StartupCloseAdvanceError {
    Close(CloseStoreError),
    Cleanup(ProjectCleanupError),
}

impl fmt::Display for StartupCloseAdvanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("启动关闭事实推进失败")
    }
}

impl std::error::Error for StartupCloseAdvanceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Close(error) => Some(error),
            Self::Cleanup(error) => Some(error),
        }
    }
}

impl From<CloseStoreError> for StartupCloseAdvanceError {
    fn from(error: CloseStoreError) -> Self {
        Self::Close(error)
    }
}

impl From<ProjectCleanupError> for StartupCloseAdvanceError {
    fn from(error: ProjectCleanupError) -> Self {
        Self::Cleanup(error)
    }
}

/// 项目关闭清理失败；展示文本按持久事实分类且不泄露存储细节。
#[derive(Debug)]
pub(crate) enum ProjectCleanupError {
    ViewState(ViewStateStoreError),
    Project(ProjectStoreError),
    Close(CloseStoreError),
    Database(DatabaseError),
}

impl fmt::Display for ProjectCleanupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ViewState(_) => "项目关闭的 ViewState 清理失败",
            Self::Project(_) => "项目关闭的 Document 清理失败",
            Self::Close(_) => "项目关闭的意图状态推进失败",
            Self::Database(_) => "项目关闭清理数据库事务失败",
        })
    }
}

impl std::error::Error for ProjectCleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ViewState(error) => Some(error),
            Self::Project(error) => Some(error),
            Self::Close(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

impl From<DatabaseError> for ProjectCleanupError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for ProjectCleanupError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl From<DatabaseError> for CloseCommitError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for CloseCommitError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl From<DatabaseError> for CloseStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for CloseStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl WorkspaceDatabase {
    /// 在一个 Immediate 事务内登记完整头记录与全部对象，包括空关闭集合。
    pub(crate) fn register_close_intent(
        &mut self,
        registration: &PersistedCloseIntent,
    ) -> Result<(), CloseStoreError> {
        let encoded = EncodedRegistration::new(registration)?;
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::register_close_intent_in_transaction(&transaction, &encoded)?;
        transaction.commit()?;
        Ok(())
    }

    /// 在调用方事务内登记已完成纯校验与编码的头记录及全部对象；本函数不自行提交。
    fn register_close_intent_in_transaction(
        transaction: &Connection,
        registration: &EncodedRegistration<'_>,
    ) -> Result<(), CloseStoreError> {
        if !store_epoch_is_current(transaction, registration.store_epoch)? {
            return Err(CloseStoreError::StoreEpochConflict);
        }
        let exists = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM close_intents WHERE close_id = ?1)",
            [registration.close_id],
            |row| row.get::<_, bool>(0),
        )?;
        if exists {
            return Err(CloseStoreError::CloseIdConflict);
        }
        transaction.execute(
            "INSERT INTO close_intents \
             (close_id, scope, project_id, store_epoch, commit_fingerprint, commit_status) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'collected')",
            params![
                registration.close_id,
                registration.scope,
                registration.project_id,
                registration.store_epoch,
                registration.fingerprint.as_slice(),
            ],
        )?;
        for object in &registration.objects {
            transaction.execute(
                "INSERT INTO close_objects \
                 (close_id, object_key, object_generation, decision) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    registration.close_id,
                    object.key,
                    object.generation,
                    object.decision,
                ],
            )?;
        }
        Ok(())
    }

    /// 在同一 Immediate 事务保存快照、登记关闭意图并推进到 StateCommitted。
    pub(crate) fn commit_close_intent(
        &mut self,
        snapshot: &ProjectSnapshot,
        registration: &PersistedCloseIntent,
    ) -> Result<PersistedCloseIntent, CloseCommitError> {
        if matches!(registration.scope, CloseScope::Project { .. }) {
            // 项目删除必须保留目标记录到专用 cleanup，不能走普通即时删除。
            return Err(CloseCommitError::Close(
                CloseStoreError::InvalidRegistration,
            ));
        }
        self.commit_close_intent_with_retention(snapshot, registration, None)
    }

    /// 项目关闭初始提交保存其他项目，但保留目标项目及其终端供后续清理。
    pub(crate) fn commit_project_close_intent(
        &mut self,
        snapshot: &ProjectSnapshot,
        registration: &PersistedCloseIntent,
    ) -> Result<PersistedCloseIntent, CloseCommitError> {
        let CloseScope::Project { project_id } = registration.scope else {
            return Err(CloseCommitError::Close(
                CloseStoreError::InvalidRegistration,
            ));
        };
        if snapshot.registry().project(project_id).is_some()
            || snapshot
                .terminals()
                .any(|terminal| terminal.project_id() == project_id)
        {
            return Err(CloseCommitError::Close(CloseStoreError::CloseConflict));
        }
        self.commit_close_intent_with_retention(snapshot, registration, Some(project_id))
    }

    fn commit_close_intent_with_retention(
        &mut self,
        snapshot: &ProjectSnapshot,
        registration: &PersistedCloseIntent,
        retained_project: Option<ProjectId>,
    ) -> Result<PersistedCloseIntent, CloseCommitError> {
        let snapshot = PreparedProjectSnapshot::new(snapshot).map_err(CloseCommitError::Project)?;
        let registration =
            EncodedRegistration::new(registration).map_err(CloseCommitError::Close)?;
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::save_project_snapshot_in_transaction(&transaction, &snapshot, retained_project)
            .map_err(CloseCommitError::Project)?;
        Self::register_close_intent_in_transaction(&transaction, &registration)
            .map_err(CloseCommitError::Close)?;
        let updated = advance_close_intent_in_transaction(
            &transaction,
            registration.close_id,
            CloseCommitStatus::Collected,
            CloseCommitStatus::StateCommitted,
            registration.fingerprint,
            registration.store_epoch,
        )
        .map_err(CloseCommitError::Close)?;
        transaction.commit()?;
        Ok(updated)
    }

    /// 在项目关闭清理事务中删除视图状态、独占 Document、项目聚合并推进到 CleanupCommitted。
    pub(crate) fn cleanup_project_close(
        &mut self,
        current: &PersistedCloseIntent,
        registry: &ViewStateRegistry,
    ) -> Result<PersistedCloseIntent, ProjectCleanupError> {
        self.cleanup_project_close_with_archive(current, registry, None)
    }

    /// 同一条清理路径；损坏侧栏状态在删除前归档到给定目录。
    pub(crate) fn cleanup_project_close_with_archive(
        &mut self,
        current: &PersistedCloseIntent,
        registry: &ViewStateRegistry,
        archive_dir: Option<&Path>,
    ) -> Result<PersistedCloseIntent, ProjectCleanupError> {
        let CloseScope::Project { project_id } = current.scope else {
            return Err(ProjectCleanupError::Close(
                CloseStoreError::InvalidRegistration,
            ));
        };
        if current.commit_status != CloseCommitStatus::PtyStopped {
            return Err(ProjectCleanupError::Close(CloseStoreError::CloseConflict));
        }
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        delete_project_view_states_in_transaction(&transaction, project_id, registry, archive_dir)
            .map_err(ProjectCleanupError::ViewState)?;
        delete_project_documents_in_transaction(&transaction, project_id)
            .map_err(ProjectCleanupError::Project)?;
        let deleted = transaction.execute(
            "DELETE FROM projects WHERE project_id = ?1",
            [project_id.to_string()],
        )?;
        if deleted > 1 {
            return Err(ProjectCleanupError::Close(CloseStoreError::CloseConflict));
        }
        if deleted == 0 {
            // 目标记录已被普通快照删除：按已删除事实收敛，不能永久重试 0 行。
            crate::audit::record(crate::audit::AuditEvent::new(
                "close_cleanup_converge",
                "project_cleanup",
                crate::audit::AuditResult::Ok,
            ));
        }
        let updated = advance_close_intent_in_transaction(
            &transaction,
            &current.close_id,
            CloseCommitStatus::PtyStopped,
            CloseCommitStatus::CleanupCommitted,
            current.intent.fingerprint(),
            &current.store_epoch,
        )
        .map_err(ProjectCleanupError::Close)?;
        if updated.scope != current.scope {
            return Err(ProjectCleanupError::Close(CloseStoreError::CloseConflict));
        }
        transaction.commit()?;
        Ok(updated)
    }

    /// 头与对象在同一 Immediate 事务读取，不混合并发提交世代。
    pub(crate) fn load_close_intent(
        &mut self,
        close_id: &str,
    ) -> Result<Option<PersistedCloseIntent>, CloseStoreError> {
        if close_id.is_empty() {
            return Err(CloseStoreError::InvalidRegistration);
        }
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let loaded = load_close_intent_from(&transaction, close_id)?;
        transaction.commit()?;
        Ok(loaded)
    }

    /// 按 close_id 与 object_key 确定性返回全部非 Completed 事实。
    pub(crate) fn unfinished_close_intents(
        &mut self,
    ) -> Result<Vec<PersistedCloseIntent>, CloseStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut statement =
            transaction.prepare("SELECT close_id FROM close_intents ORDER BY close_id")?;
        let ids = statement
            .query_map([], |row| {
                Ok(row
                    .get::<_, String>(0)
                    .map_err(|_| CloseStoreError::CorruptRecord))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        let mut unfinished = Vec::new();
        for close_id in ids {
            let intent = load_close_intent_from(&transaction, &close_id)?
                .ok_or(CloseStoreError::CorruptRecord)?;
            if intent.commit_status != CloseCommitStatus::Completed {
                unfinished.push(intent);
            }
        }
        transaction.commit()?;
        Ok(unfinished)
    }

    /// 启动后由唯一写线程推进可安全关闭事实；失败保留原事实并计入待处理。
    pub(crate) fn advance_startup_close_facts(
        &mut self,
        archive_dir: &Path,
        registry: &ViewStateRegistry,
    ) -> Result<StartupCloseAdvanceOutcome, StartupCloseAdvanceError> {
        let mut outcome = StartupCloseAdvanceOutcome::default();
        for current in self.unfinished_close_intents()? {
            match self.advance_startup_close_fact(&current, archive_dir, registry) {
                Ok(StartupCloseStep::Discarded) => outcome.discarded += 1,
                Ok(StartupCloseStep::Advanced) => outcome.advanced += 1,
                Ok(StartupCloseStep::Pending) => outcome.pending += 1,
                Err(error) => {
                    log::warn!("startup close intent advancement failed: {error}");
                    outcome.failed += 1;
                    outcome.pending += 1;
                }
            }
        }
        Ok(outcome)
    }

    fn advance_startup_close_fact(
        &mut self,
        current: &PersistedCloseIntent,
        archive_dir: &Path,
        registry: &ViewStateRegistry,
    ) -> Result<StartupCloseStep, StartupCloseAdvanceError> {
        if current.requires_save() && !current.save_completed {
            return Ok(StartupCloseStep::Pending);
        }
        let epoch = current.store_epoch.clone();
        let fingerprint = *current.intent.fingerprint();
        match (current.scope.clone(), current.commit_status) {
            (CloseScope::Project { project_id }, CloseCommitStatus::Collected) => {
                if !self.discard_project_close_if_target_valid(current, project_id)? {
                    return Ok(StartupCloseStep::Pending);
                }
                crate::audit::record(crate::audit::AuditEvent::new(
                    "close_intent_discard",
                    "startup",
                    crate::audit::AuditResult::Ok,
                ));
                Ok(StartupCloseStep::Discarded)
            }
            (
                CloseScope::Project { .. },
                CloseCommitStatus::StateCommitted | CloseCommitStatus::PtyStopped,
            ) => {
                let stopped = if current.commit_status == CloseCommitStatus::StateCommitted {
                    self.advance_close_intent(
                        &current.close_id,
                        CloseCommitStatus::StateCommitted,
                        CloseCommitStatus::PtyStopped,
                        &fingerprint,
                        &epoch,
                    )?
                } else {
                    current.clone()
                };
                let cleaned =
                    self.cleanup_project_close_with_archive(&stopped, registry, Some(archive_dir))?;
                self.advance_close_intent(
                    &cleaned.close_id,
                    CloseCommitStatus::CleanupCommitted,
                    CloseCommitStatus::Completed,
                    &fingerprint,
                    &epoch,
                )?;
                crate::audit::record(crate::audit::AuditEvent::new(
                    "close_intent_advance",
                    "startup",
                    crate::audit::AuditResult::Ok,
                ));
                Ok(StartupCloseStep::Advanced)
            }
            (_, CloseCommitStatus::CleanupCommitted) => {
                self.advance_close_intent(
                    &current.close_id,
                    CloseCommitStatus::CleanupCommitted,
                    CloseCommitStatus::Completed,
                    &fingerprint,
                    &epoch,
                )?;
                crate::audit::record(crate::audit::AuditEvent::new(
                    "close_intent_advance",
                    "startup",
                    crate::audit::AuditResult::Ok,
                ));
                Ok(StartupCloseStep::Advanced)
            }
            _ => Ok(StartupCloseStep::Pending),
        }
    }

    /// 丢弃提交前项目意图前复核目标项目与布局仍在；缺失时保留待处理事实。
    fn discard_project_close_if_target_valid(
        &mut self,
        current: &PersistedCloseIntent,
        project_id: ProjectId,
    ) -> Result<bool, CloseStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM projects p \
             JOIN project_layouts l ON l.project_id = p.project_id \
             WHERE p.project_id = ?1",
            [project_id.to_string()],
            |row| row.get(0),
        )?;
        if exists != 1 {
            transaction.commit()?;
            return Ok(false);
        }
        transaction.execute(
            "DELETE FROM close_objects WHERE close_id = ?1",
            [&current.close_id],
        )?;
        let deleted = transaction.execute(
            "DELETE FROM close_intents WHERE close_id = ?1",
            [&current.close_id],
        )?;
        if deleted != 1 {
            return Err(CloseStoreError::CloseConflict);
        }
        transaction.commit()?;
        Ok(true)
    }

    /// 在同一 Immediate 事务核对身份、旧状态、指纹与当前世代后推进一步。
    pub(crate) fn advance_close_intent(
        &mut self,
        close_id: &str,
        expected_status: CloseCommitStatus,
        next: CloseCommitStatus,
        expected_fingerprint: &[u8; 32],
        current_store_epoch: &str,
    ) -> Result<PersistedCloseIntent, CloseStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = advance_close_intent_in_transaction(
            &transaction,
            close_id,
            expected_status,
            next,
            expected_fingerprint,
            current_store_epoch,
        )?;
        if matches!(updated.scope, CloseScope::Project { .. })
            && expected_status == CloseCommitStatus::PtyStopped
            && next == CloseCommitStatus::CleanupCommitted
        {
            // 项目 CleanupCommitted 必须由实际清理事务证明，不能只推进头状态。
            return Err(CloseStoreError::InvalidTransition);
        }
        transaction.commit()?;
        Ok(updated)
    }
}

/// 供项目快照与关闭状态未来共享同一写事务；本函数不自行提交。
pub(super) fn advance_close_intent_in_transaction(
    connection: &Connection,
    close_id: &str,
    expected_status: CloseCommitStatus,
    next: CloseCommitStatus,
    expected_fingerprint: &[u8; 32],
    current_store_epoch: &str,
) -> Result<PersistedCloseIntent, CloseStoreError> {
    if close_id.is_empty() || current_store_epoch.is_empty() {
        return Err(CloseStoreError::InvalidRegistration);
    }
    let mut current =
        load_close_intent_from(connection, close_id)?.ok_or(CloseStoreError::UnknownCloseIntent)?;
    if current.store_epoch != current_store_epoch
        || !store_epoch_is_current(connection, current_store_epoch)?
    {
        return Err(CloseStoreError::StoreEpochConflict);
    }
    if current.commit_status != expected_status
        || current.intent.fingerprint() != expected_fingerprint
    {
        return Err(CloseStoreError::CloseConflict);
    }
    if expected_status.successor() != Some(next) {
        return Err(CloseStoreError::InvalidTransition);
    }
    let changed = connection.execute(
        "UPDATE close_intents SET commit_status = ?2 \
         WHERE close_id = ?1 AND commit_status = ?3 \
         AND commit_fingerprint = ?4 AND store_epoch = ?5",
        params![
            close_id,
            status_name(next),
            status_name(expected_status),
            expected_fingerprint.as_slice(),
            current_store_epoch,
        ],
    )?;
    if changed != 1 {
        return Err(CloseStoreError::CloseConflict);
    }
    current.commit_status = next;
    Ok(current)
}

struct EncodedRegistration<'a> {
    close_id: &'a str,
    store_epoch: &'a str,
    fingerprint: &'a [u8; 32],
    scope: &'static str,
    project_id: Option<String>,
    objects: Vec<EncodedCloseObject>,
}

struct EncodedCloseObject {
    key: String,
    generation: i64,
    decision: &'static str,
}

impl<'a> EncodedRegistration<'a> {
    fn new(registration: &'a PersistedCloseIntent) -> Result<Self, CloseStoreError> {
        if registration.close_id.is_empty()
            || registration.store_epoch.is_empty()
            || registration.commit_status != CloseCommitStatus::Collected
        {
            return Err(CloseStoreError::InvalidRegistration);
        }
        if registration.requires_save() && !registration.save_completed {
            return Err(CloseStoreError::InvalidRegistration);
        }
        let (scope, project_id) = encode_scope(&registration.scope);
        let objects = registration
            .intent
            .objects()
            .map(|object| {
                Ok::<EncodedCloseObject, CloseStoreError>(EncodedCloseObject {
                    key: encode_close_target(object.id),
                    generation: i64::try_from(object.generation)
                        .map_err(|_| CloseStoreError::InvalidRegistration)?,
                    decision: decision_name(object.decision),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            close_id: &registration.close_id,
            store_epoch: &registration.store_epoch,
            fingerprint: registration.intent.fingerprint(),
            scope,
            project_id,
            objects,
        })
    }
}

struct CloseHeadRow {
    close_id: String,
    scope: String,
    project_id: Option<String>,
    store_epoch: String,
    fingerprint: Vec<u8>,
    status: String,
}

struct CloseObjectRow {
    key: String,
    generation: i64,
    decision: String,
}

fn load_close_intent_from(
    connection: &Connection,
    close_id: &str,
) -> Result<Option<PersistedCloseIntent>, CloseStoreError> {
    let head = connection
        .query_row(
            "SELECT close_id, scope, project_id, store_epoch, commit_fingerprint, commit_status \
             FROM close_intents WHERE close_id = ?1",
            [close_id],
            |row| Ok(decode_head(row)),
        )
        .optional()?
        .transpose()?;
    let Some(head) = head else {
        return Ok(None);
    };
    if head.close_id.is_empty() || head.store_epoch.is_empty() {
        return Err(CloseStoreError::CorruptRecord);
    }
    let scope = decode_scope(&head.scope, head.project_id)?;
    let commit_status = decode_status(&head.status)?;
    let fingerprint: [u8; 32] = head
        .fingerprint
        .try_into()
        .map_err(|_| CloseStoreError::CorruptRecord)?;

    let mut statement = connection.prepare(
        "SELECT object_key, object_generation, decision FROM close_objects \
         WHERE close_id = ?1 ORDER BY object_key",
    )?;
    let rows = statement
        .query_map([&head.close_id], |row| Ok(decode_object(row)))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let objects = rows
        .into_iter()
        .map(|object| {
            Ok(CloseObject {
                id: decode_close_target(&object.key)?,
                generation: u64::try_from(object.generation)
                    .map_err(|_| CloseStoreError::CorruptRecord)?,
                decision: decode_decision(&object.decision)?,
            })
        })
        .collect::<Result<Vec<_>, CloseStoreError>>()?;
    let intent =
        CloseIntent::new(objects, fingerprint).map_err(|_| CloseStoreError::CorruptRecord)?;
    validate_decoded_scope(connection, &scope, &intent)?;
    let save_completed = intent
        .objects()
        .any(|object| object.decision == CloseDecision::Save);
    Ok(Some(PersistedCloseIntent {
        save_completed,
        close_id: head.close_id,
        scope,
        store_epoch: head.store_epoch,
        intent,
        commit_status,
    }))
}

/// 持久记录中的终端对象若仍在 terminals 表，必须属于声明的作用域项目；
/// 已随项目清理删除的历史对象不反推归属，避免 Completed 记录被误判损坏。
fn validate_decoded_scope(
    connection: &Connection,
    scope: &CloseScope,
    intent: &CloseIntent<CloseTarget>,
) -> Result<(), CloseStoreError> {
    let (CloseScope::Panels { project_id } | CloseScope::Project { project_id }) = scope else {
        return Ok(());
    };
    let expected = project_id.to_string();
    for object in intent.objects() {
        let CloseTarget::Terminal(id) = object.id else {
            continue;
        };
        let actual: Option<String> = connection
            .query_row(
                "SELECT project_id FROM terminals WHERE terminal_id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CloseStoreError::CorruptRecord)?;
        if actual.is_some_and(|actual| actual != expected) {
            return Err(CloseStoreError::CorruptRecord);
        }
    }
    Ok(())
}

fn decode_head(row: &Row<'_>) -> Result<CloseHeadRow, CloseStoreError> {
    Ok(CloseHeadRow {
        close_id: required(row, 0)?,
        scope: required(row, 1)?,
        project_id: required(row, 2)?,
        store_epoch: required(row, 3)?,
        fingerprint: required(row, 4)?,
        status: required(row, 5)?,
    })
}

fn decode_object(row: &Row<'_>) -> Result<CloseObjectRow, CloseStoreError> {
    Ok(CloseObjectRow {
        key: required(row, 0)?,
        generation: required(row, 1)?,
        decision: required(row, 2)?,
    })
}

fn required<T: FromSql>(row: &Row<'_>, index: usize) -> Result<T, CloseStoreError> {
    row.get(index).map_err(|_| CloseStoreError::CorruptRecord)
}

fn encode_scope(scope: &CloseScope) -> (&'static str, Option<String>) {
    match scope {
        CloseScope::Panels { project_id } => ("panels", Some(project_id.to_string())),
        CloseScope::Project { project_id } => ("project", Some(project_id.to_string())),
        CloseScope::ApplicationExit => ("application_exit", None),
        CloseScope::UpdateHandoff => ("update_handoff", None),
    }
}

fn decode_scope(scope: &str, project_id: Option<String>) -> Result<CloseScope, CloseStoreError> {
    fn required_project(project_id: Option<String>) -> Result<ProjectId, CloseStoreError> {
        let project_id = project_id.ok_or(CloseStoreError::CorruptRecord)?;
        if project_id.is_empty() {
            return Err(CloseStoreError::CorruptRecord);
        }
        ProjectId::from_str(&project_id).map_err(|_| CloseStoreError::CorruptRecord)
    }

    fn reject_project(project_id: Option<String>) -> Result<(), CloseStoreError> {
        if project_id.is_some() {
            Err(CloseStoreError::CorruptRecord)
        } else {
            Ok(())
        }
    }

    match scope {
        "panels" => Ok(CloseScope::Panels {
            project_id: required_project(project_id)?,
        }),
        "project" => Ok(CloseScope::Project {
            project_id: required_project(project_id)?,
        }),
        "application_exit" => {
            reject_project(project_id)?;
            Ok(CloseScope::ApplicationExit)
        }
        "update_handoff" => {
            reject_project(project_id)?;
            Ok(CloseScope::UpdateHandoff)
        }
        _ => Err(CloseStoreError::CorruptRecord),
    }
}

fn encode_close_target(target: CloseTarget) -> String {
    match target {
        CloseTarget::Terminal(id) => format!("terminal:{id}"),
        CloseTarget::Document(id) => format!("document:{id}"),
    }
}

fn decode_close_target(encoded: &str) -> Result<CloseTarget, CloseStoreError> {
    let (kind, id) = encoded
        .split_once(':')
        .ok_or(CloseStoreError::CorruptRecord)?;
    match kind {
        "terminal" => TerminalId::from_str(id)
            .map(CloseTarget::Terminal)
            .map_err(|_| CloseStoreError::CorruptRecord),
        "document" => DocumentId::from_str(id)
            .map(CloseTarget::Document)
            .map_err(|_| CloseStoreError::CorruptRecord),
        _ => Err(CloseStoreError::CorruptRecord),
    }
}

const fn decision_name(decision: CloseDecision) -> &'static str {
    match decision {
        CloseDecision::Save => "save_completed",
        CloseDecision::Discard => "discard",
        CloseDecision::NotRequired => "not_required",
    }
}

fn decode_decision(decision: &str) -> Result<CloseDecision, CloseStoreError> {
    match decision {
        "save_completed" => Ok(CloseDecision::Save),
        "discard" => Ok(CloseDecision::Discard),
        "not_required" => Ok(CloseDecision::NotRequired),
        _ => Err(CloseStoreError::CorruptRecord),
    }
}

const fn status_name(status: CloseCommitStatus) -> &'static str {
    match status {
        CloseCommitStatus::Collected => "collected",
        CloseCommitStatus::StateCommitted => "state_committed",
        CloseCommitStatus::PtyStopped => "pty_stopped",
        CloseCommitStatus::CleanupCommitted => "cleanup_committed",
        CloseCommitStatus::Completed => "completed",
    }
}

fn decode_status(status: &str) -> Result<CloseCommitStatus, CloseStoreError> {
    match status {
        "collected" => Ok(CloseCommitStatus::Collected),
        "state_committed" => Ok(CloseCommitStatus::StateCommitted),
        "pty_stopped" => Ok(CloseCommitStatus::PtyStopped),
        "cleanup_committed" => Ok(CloseCommitStatus::CleanupCommitted),
        "completed" => Ok(CloseCommitStatus::Completed),
        _ => Err(CloseStoreError::CorruptRecord),
    }
}

#[cfg(test)]
#[path = "close_tests.rs"]
mod close_tests;
