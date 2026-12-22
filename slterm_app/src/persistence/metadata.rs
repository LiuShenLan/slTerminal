//! 工作区运行标记与持久世代的权威存储。

use std::fmt;

use super::database::DatabaseError;
use super::workspace::{MetaRecord, WORKSPACE_FORMAT_VERSION, WorkspaceDatabase, WorkspaceState};

/// 一次进程运行的身份与 OS 核对材料。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunMarker {
    pub(crate) run_id: String,
    pub(crate) process_id: u32,
    pub(crate) process_created_at_ms: u64,
}

/// 工作区运行元数据的领域投影。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceMetadata {
    pub(crate) store_epoch: String,
    pub(crate) run: RunMarker,
    pub(crate) clean_shutdown: bool,
}

/// 启动结果同时保留上一运行事实与本次运行标记。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunStart {
    pub(crate) previous: Option<WorkspaceMetadata>,
    pub(crate) current: WorkspaceMetadata,
}

/// 运行标记或世代写入失败；不向展示层暴露存储细节。
#[derive(Debug)]
pub(crate) enum MetadataError {
    InvalidMetadata,
    RunConflict,
    StoreEpochConflict,
    Database(DatabaseError),
}

impl fmt::Display for MetadataError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidMetadata => "运行标记或持久世代无效",
            Self::RunConflict => "运行标记已变化",
            Self::StoreEpochConflict => "工作区世代已变化",
            Self::Database(error) => return fmt::Display::fmt(error, formatter),
        })
    }
}

impl std::error::Error for MetadataError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<DatabaseError> for MetadataError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl WorkspaceDatabase {
    /// 读取当前运行事实；更高版本同样只允许这条只读路径。
    pub(crate) fn metadata(&self) -> Result<Option<WorkspaceMetadata>, MetadataError> {
        decode_metadata(&self.state)
    }

    /// 登记本次运行。已有库保留原世代，首次初始化才采用调用方给定的世代。
    pub(crate) fn begin_run(
        &mut self,
        initial_store_epoch: &str,
        run: RunMarker,
    ) -> Result<RunStart, MetadataError> {
        validate_run(&run)?;
        if initial_store_epoch.is_empty() {
            return Err(MetadataError::InvalidMetadata);
        }
        let previous = decode_metadata(&self.state)?;
        let current = WorkspaceMetadata {
            store_epoch: previous.as_ref().map_or_else(
                || initial_store_epoch.to_owned(),
                |metadata| metadata.store_epoch.clone(),
            ),
            run,
            clean_shutdown: false,
        };
        let record = MetaRecord {
            store_epoch: current.store_epoch.clone(),
            run_id: current.run.run_id.clone(),
            clean_shutdown: false,
            schema_version: WORKSPACE_FORMAT_VERSION,
            process_id: current.run.process_id,
            process_created_at_ms: current.run.process_created_at_ms,
        };
        self.transact::<(), MetadataError>(|state| {
            state.meta = Some(record);
            Ok(())
        })?;
        Ok(RunStart { previous, current })
    }

    /// 只有当前运行能登记正常退出；旧运行的迟到关闭不得改新标记。
    pub(crate) fn mark_clean_shutdown(&mut self, run_id: &str) -> Result<(), MetadataError> {
        if run_id.is_empty() {
            return Err(MetadataError::InvalidMetadata);
        }
        self.transact::<(), MetadataError>(|state| {
            let Some(meta) = state.meta.as_mut() else {
                return Err(MetadataError::RunConflict);
            };
            if meta.run_id != run_id {
                return Err(MetadataError::RunConflict);
            }
            meta.clean_shutdown = true;
            Ok(())
        })
    }

    /// 显式维护提交后更换世代；当前运行与预期世代必须同时匹配。
    pub(crate) fn rotate_store_epoch(
        &mut self,
        run_id: &str,
        expected_store_epoch: &str,
        replacement_store_epoch: &str,
    ) -> Result<WorkspaceMetadata, MetadataError> {
        if run_id.is_empty()
            || expected_store_epoch.is_empty()
            || replacement_store_epoch.is_empty()
            || expected_store_epoch == replacement_store_epoch
        {
            return Err(MetadataError::InvalidMetadata);
        }
        let updated = self.transact::<WorkspaceMetadata, MetadataError>(|state| {
            let current = decode_metadata(state)?.ok_or(MetadataError::RunConflict)?;
            if current.run.run_id != run_id {
                return Err(MetadataError::RunConflict);
            }
            if current.store_epoch != expected_store_epoch {
                return Err(MetadataError::StoreEpochConflict);
            }
            state
                .meta
                .as_mut()
                .expect("已解码的运行元数据必须存在")
                .store_epoch = replacement_store_epoch.to_owned();
            Ok(WorkspaceMetadata {
                store_epoch: replacement_store_epoch.to_owned(),
                ..current
            })
        })?;
        Ok(updated)
    }
}

fn validate_run(run: &RunMarker) -> Result<(), MetadataError> {
    if run.run_id.is_empty() || i64::try_from(run.process_created_at_ms).is_err() {
        return Err(MetadataError::InvalidMetadata);
    }
    Ok(())
}

pub(super) fn decode_metadata(
    state: &WorkspaceState,
) -> Result<Option<WorkspaceMetadata>, MetadataError> {
    let Some(meta) = state.meta.as_ref() else {
        return Ok(None);
    };
    if meta.store_epoch.is_empty()
        || meta.run_id.is_empty()
        || meta.schema_version != WORKSPACE_FORMAT_VERSION
        || i64::try_from(meta.process_created_at_ms).is_err()
    {
        return Err(MetadataError::Database(DatabaseError::StorageContract));
    }
    Ok(Some(WorkspaceMetadata {
        store_epoch: meta.store_epoch.clone(),
        run: RunMarker {
            run_id: meta.run_id.clone(),
            process_id: meta.process_id,
            process_created_at_ms: meta.process_created_at_ms,
        },
        clean_shutdown: meta.clean_shutdown,
    }))
}

/// 写事务内复核当前世代；尚未登记运行元数据时同样拒绝写入。
pub(super) fn store_epoch_is_current(
    state: &WorkspaceState,
    store_epoch: &str,
) -> Result<bool, DatabaseError> {
    let current = decode_metadata(state).map_err(|error| match error {
        MetadataError::Database(error) => error,
        _ => DatabaseError::StorageContract,
    })?;
    Ok(current
        .as_ref()
        .is_some_and(|metadata| metadata.store_epoch == store_epoch))
}
