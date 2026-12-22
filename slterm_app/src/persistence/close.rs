//! 关闭意图的规范化持久记录与顺序提交端口。

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use slterm_document::DocumentId;
use slterm_workspace::{
    CloseDecision, CloseIntent, CloseObject, CloseScope, CloseTarget, ProjectId, ProjectSnapshot,
    TerminalId, ViewStateRegistry,
};

use super::database::DatabaseError;
use super::metadata::store_epoch_is_current;
use super::project::{
    PreparedProjectSnapshot, ProjectStoreError, decode_snapshot, decode_snapshot_parts,
    save_snapshot_in_state,
};
use super::view_state::{ViewStateStoreError, delete_project_view_states_in_state};
use super::workspace::{CloseIntentRow, CloseObjectRow, WorkspaceDatabase, WorkspaceState};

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
    /// 含保存决定的关闭事实必须携带真实保存成功证据后才允许登记/推进。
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

/// 关闭意图读写失败；错误展示不携带对象、路径、存储或指纹正文。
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
            Self::Database(_) => "关闭意图存储操作失败",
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

/// 项目快照与关闭意图组合提交失败；展示文本不携带快照、对象或底层细节。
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
            Self::Database(_) => "关闭提交存储事务失败",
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
            Self::Database(_) => "项目关闭清理事务失败",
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

impl From<ProjectStoreError> for ProjectCleanupError {
    fn from(error: ProjectStoreError) -> Self {
        Self::Project(error)
    }
}

impl From<ViewStateStoreError> for ProjectCleanupError {
    fn from(error: ViewStateStoreError) -> Self {
        Self::ViewState(error)
    }
}

impl From<CloseStoreError> for ProjectCleanupError {
    fn from(error: CloseStoreError) -> Self {
        Self::Close(error)
    }
}

impl From<CloseStoreError> for CloseCommitError {
    fn from(error: CloseStoreError) -> Self {
        Self::Close(error)
    }
}

impl From<ProjectStoreError> for CloseCommitError {
    fn from(error: ProjectStoreError) -> Self {
        Self::Project(error)
    }
}

impl From<DatabaseError> for CloseCommitError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<DatabaseError> for CloseStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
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
    generation: u64,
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
                    generation: object.generation,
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

    fn to_row(&self) -> CloseIntentRow {
        let objects = self
            .objects
            .iter()
            .map(|object| {
                (
                    object.key.clone(),
                    CloseObjectRow {
                        key: object.key.clone(),
                        generation: object.generation,
                        decision: object.decision.to_owned(),
                    },
                )
            })
            .collect();
        CloseIntentRow {
            close_id: self.close_id.to_owned(),
            scope: self.scope.to_owned(),
            project_id: self.project_id.clone(),
            store_epoch: self.store_epoch.to_owned(),
            commit_fingerprint: self.fingerprint.to_vec(),
            commit_status: status_name(CloseCommitStatus::Collected).to_owned(),
            objects,
        }
    }
}

impl WorkspaceDatabase {
    /// 登记完整头记录与全部对象，包括空关闭集合。
    pub(crate) fn register_close_intent(
        &mut self,
        registration: &PersistedCloseIntent,
    ) -> Result<(), CloseStoreError> {
        let encoded = EncodedRegistration::new(registration)?;
        self.transact(|state| register_close_intent_in_state(state, &encoded))
    }

    /// 在同一提交保存快照、登记关闭意图并推进到 StateCommitted。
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
        #[cfg(test)]
        if super::workspace::test_faults::take_close_commit_failure() {
            return Err(CloseCommitError::Database(DatabaseError::Io(
                std::io::Error::other("injected close commit failure"),
            )));
        }
        let prepared = PreparedProjectSnapshot::new(snapshot).map_err(CloseCommitError::Project)?;
        let encoded = EncodedRegistration::new(registration).map_err(CloseCommitError::Close)?;
        self.transact::<PersistedCloseIntent, CloseCommitError>(|state| {
            save_snapshot_in_state(state, snapshot, &prepared, retained_project)
                .map_err(CloseCommitError::Project)?;
            register_close_intent_in_state(state, &encoded).map_err(CloseCommitError::Close)?;
            let row = state
                .close_intents
                .get(encoded.close_id)
                .cloned()
                .ok_or(CloseStoreError::CorruptRecord)?;
            let updated_row = advance_row_in_state(
                state,
                &row,
                CloseCommitStatus::Collected,
                CloseCommitStatus::StateCommitted,
                encoded.fingerprint,
                encoded.store_epoch,
            )
            .map_err(CloseCommitError::Close)?;
            decode_close_intent(state, &updated_row).map_err(CloseCommitError::Close)
        })
    }

    /// 删除视图状态、独占 Document、项目聚合并推进到 CleanupCommitted。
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
        #[cfg(test)]
        if super::workspace::test_faults::take_project_cleanup_failure() {
            return Err(ProjectCleanupError::Database(DatabaseError::Io(
                std::io::Error::other("injected project cleanup failure"),
            )));
        }
        self.transact::<PersistedCloseIntent, ProjectCleanupError>(|state| {
            delete_project_view_states_in_state(state, project_id, registry, archive_dir)?;
            let snapshot = decode_snapshot(state.snapshot_json.as_deref())?;
            if snapshot.registry().project(project_id).is_some() {
                let (candidate, _) = snapshot
                    .without_project(project_id)
                    .map_err(|_| ProjectCleanupError::Close(CloseStoreError::CloseConflict))?;
                let prepared = PreparedProjectSnapshot::new(&candidate)?;
                state.snapshot_json = Some(prepared.json().to_owned());
            } else {
                crate::audit::record(crate::audit::AuditEvent::new(
                    "close_cleanup_converge",
                    "project_cleanup",
                    crate::audit::AuditResult::Ok,
                ));
            }
            let row = state
                .close_intents
                .get(&current.close_id)
                .ok_or(CloseStoreError::UnknownCloseIntent)?
                .clone();
            let updated_row = advance_row_in_state(
                state,
                &row,
                CloseCommitStatus::PtyStopped,
                CloseCommitStatus::CleanupCommitted,
                current.intent.fingerprint(),
                &current.store_epoch,
            )?;
            let updated = decode_close_intent(state, &updated_row)?;
            if updated.scope != current.scope {
                return Err(ProjectCleanupError::Close(CloseStoreError::CloseConflict));
            }
            Ok(updated)
        })
    }

    /// 读取单条关闭意图，不混合并发提交世代。
    pub(crate) fn load_close_intent(
        &mut self,
        close_id: &str,
    ) -> Result<Option<PersistedCloseIntent>, CloseStoreError> {
        if close_id.is_empty() {
            return Err(CloseStoreError::InvalidRegistration);
        }
        load_close_intent_from(&self.state, close_id)
    }

    /// 按 close_id 与 object_key 确定性返回全部非 Completed 事实。
    pub(crate) fn unfinished_close_intents(
        &mut self,
    ) -> Result<Vec<PersistedCloseIntent>, CloseStoreError> {
        let mut unfinished = Vec::new();
        for row in self.state.close_intents.values() {
            let intent = decode_close_intent(&self.state, row)?;
            if intent.commit_status != CloseCommitStatus::Completed {
                unfinished.push(intent);
            }
        }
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
        let exists = decode_snapshot_parts(self.state.snapshot_json.as_deref())
            .map(|(registry, _, _)| registry.project(project_id).is_some())
            .unwrap_or(false);
        if !exists {
            return Ok(false);
        }
        self.transact::<(), CloseStoreError>(|state| {
            if state.close_intents.remove(&current.close_id).is_none() {
                return Err(CloseStoreError::CloseConflict);
            }
            Ok(())
        })?;
        Ok(true)
    }

    /// 核对身份、旧状态、指纹与当前世代后推进一步。
    pub(crate) fn advance_close_intent(
        &mut self,
        close_id: &str,
        expected_status: CloseCommitStatus,
        next: CloseCommitStatus,
        expected_fingerprint: &[u8; 32],
        current_store_epoch: &str,
    ) -> Result<PersistedCloseIntent, CloseStoreError> {
        if matches!(expected_status, CloseCommitStatus::PtyStopped)
            && next == CloseCommitStatus::CleanupCommitted
            && self
                .state
                .close_intents
                .get(close_id)
                .is_some_and(|row| row.scope == "project")
        {
            // 项目 CleanupCommitted 必须由实际清理事务证明，不能只推进头状态。
            return Err(CloseStoreError::InvalidTransition);
        }
        self.transact::<PersistedCloseIntent, CloseStoreError>(|state| {
            let row = state
                .close_intents
                .get(close_id)
                .cloned()
                .ok_or(CloseStoreError::UnknownCloseIntent)?;
            let updated_row = advance_row_in_state(
                state,
                &row,
                expected_status,
                next,
                expected_fingerprint,
                current_store_epoch,
            )?;
            decode_close_intent(state, &updated_row)
        })
    }
}

fn register_close_intent_in_state(
    state: &mut WorkspaceState,
    encoded: &EncodedRegistration<'_>,
) -> Result<(), CloseStoreError> {
    if !store_epoch_is_current(state, encoded.store_epoch).map_err(CloseStoreError::Database)? {
        return Err(CloseStoreError::StoreEpochConflict);
    }
    if state.close_intents.contains_key(encoded.close_id) {
        return Err(CloseStoreError::CloseIdConflict);
    }
    state
        .close_intents
        .insert(encoded.close_id.to_owned(), encoded.to_row());
    Ok(())
}

fn advance_row_in_state(
    state: &mut WorkspaceState,
    row: &CloseIntentRow,
    expected_status: CloseCommitStatus,
    next: CloseCommitStatus,
    expected_fingerprint: &[u8; 32],
    current_store_epoch: &str,
) -> Result<CloseIntentRow, CloseStoreError> {
    if row.close_id.is_empty() || current_store_epoch.is_empty() {
        return Err(CloseStoreError::InvalidRegistration);
    }
    let current = decode_close_intent(state, row)?;
    if current.store_epoch != current_store_epoch
        || !store_epoch_is_current(state, current_store_epoch).map_err(CloseStoreError::Database)?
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
    let entry = state
        .close_intents
        .get_mut(&row.close_id)
        .ok_or(CloseStoreError::UnknownCloseIntent)?;
    entry.commit_status = status_name(next).to_owned();
    Ok(entry.clone())
}

fn load_close_intent_from(
    state: &WorkspaceState,
    close_id: &str,
) -> Result<Option<PersistedCloseIntent>, CloseStoreError> {
    state
        .close_intents
        .get(close_id)
        .map(|row| decode_close_intent(state, row))
        .transpose()
}

fn decode_close_intent(
    state: &WorkspaceState,
    row: &CloseIntentRow,
) -> Result<PersistedCloseIntent, CloseStoreError> {
    if row.close_id.is_empty() || row.store_epoch.is_empty() {
        return Err(CloseStoreError::CorruptRecord);
    }
    let scope = decode_scope(&row.scope, row.project_id.clone())?;
    let commit_status = decode_status(&row.commit_status)?;
    let fingerprint: [u8; 32] = row
        .commit_fingerprint
        .as_slice()
        .try_into()
        .map_err(|_| CloseStoreError::CorruptRecord)?;
    let objects = row
        .objects
        .values()
        .map(|object| {
            Ok(CloseObject {
                id: decode_close_target(&object.key)?,
                generation: object.generation,
                decision: decode_decision(&object.decision)?,
            })
        })
        .collect::<Result<Vec<_>, CloseStoreError>>()?;
    let intent =
        CloseIntent::new(objects, fingerprint).map_err(|_| CloseStoreError::CorruptRecord)?;
    validate_decoded_scope(state, &scope, &intent)?;
    let save_completed = intent
        .objects()
        .any(|object| object.decision == CloseDecision::Save);
    Ok(PersistedCloseIntent {
        save_completed,
        close_id: row.close_id.clone(),
        scope,
        store_epoch: row.store_epoch.clone(),
        intent,
        commit_status,
    })
}

/// 持久记录中的终端对象若仍在快照中，必须属于声明的作用域项目。
fn validate_decoded_scope(
    state: &WorkspaceState,
    scope: &CloseScope,
    intent: &CloseIntent<CloseTarget>,
) -> Result<(), CloseStoreError> {
    let (CloseScope::Panels { project_id } | CloseScope::Project { project_id }) = scope else {
        return Ok(());
    };
    let (_, terminals, _) = decode_snapshot_parts(state.snapshot_json.as_deref())
        .map_err(|_| CloseStoreError::CorruptRecord)?;
    let expected = project_id.to_string();
    for object in intent.objects() {
        let CloseTarget::Terminal(id) = object.id else {
            continue;
        };
        if let Some(record) = terminals.iter().find(|record| record.id() == id)
            && record.project_id().to_string() != expected
        {
            return Err(CloseStoreError::CorruptRecord);
        }
    }
    Ok(())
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
