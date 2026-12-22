//! 工作区状态文件的单点读写：一个原子替换 JSON 承载全部持久域。

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use slterm_path::AppPaths;

use super::database::{DatabaseAccess, DatabaseError};

pub(super) const WORKSPACE_FORMAT_VERSION: u32 = 6;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MetaRecord {
    pub(super) store_epoch: String,
    pub(super) run_id: String,
    pub(super) clean_shutdown: bool,
    pub(super) schema_version: u32,
    pub(super) process_id: u32,
    pub(super) process_created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct ViewStateRow {
    pub(super) dto_version: u64,
    pub(super) state_json: String,
    pub(super) revision: u64,
    pub(super) scope: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct WindowGeometryRow {
    pub(super) dto_version: i64,
    pub(super) geometry_json: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct JournalStepRow {
    pub(super) step_key: String,
    pub(super) kind: String,
    pub(super) target_json: String,
    pub(super) authorization_generation: u64,
    pub(super) before_fingerprint: Option<Vec<u8>>,
    pub(super) after_fingerprint: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct JournalRow {
    pub(super) journal_id: String,
    pub(super) kind: String,
    pub(super) store_epoch: String,
    pub(super) status: String,
    pub(super) before_fingerprint: Option<Vec<u8>>,
    pub(super) after_fingerprint: Option<Vec<u8>>,
    #[serde(default)]
    pub(super) steps: BTreeMap<String, JournalStepRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CloseObjectRow {
    pub(super) key: String,
    pub(super) generation: u64,
    pub(super) decision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct CloseIntentRow {
    pub(super) close_id: String,
    pub(super) scope: String,
    pub(super) project_id: Option<String>,
    pub(super) store_epoch: String,
    pub(super) commit_fingerprint: Vec<u8>,
    pub(super) commit_status: String,
    #[serde(default)]
    pub(super) objects: BTreeMap<String, CloseObjectRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct WorkspaceState {
    pub(super) meta: Option<MetaRecord>,
    pub(super) snapshot_json: Option<String>,
    pub(super) sidebar_json: Option<String>,
    pub(super) view_states: BTreeMap<String, ViewStateRow>,
    pub(super) window_geometry: BTreeMap<String, WindowGeometryRow>,
    pub(super) journals: BTreeMap<String, JournalRow>,
    pub(super) close_intents: BTreeMap<String, CloseIntentRow>,
}

#[derive(Serialize, Deserialize)]
struct WorkspaceFile {
    format_version: u32,
    #[serde(default)]
    state: WorkspaceState,
}

/// 工作区状态存储；内存状态始终等于最近一次成功落盘的事实。
pub(crate) struct WorkspaceDatabase {
    pub(super) state: WorkspaceState,
    pub(super) path: PathBuf,
    access: DatabaseAccess,
    schema_version: u32,
}

impl WorkspaceDatabase {
    /// 只从应用数据路径打开工作区状态，不读取环境或旧格式。
    pub(crate) fn open(paths: &AppPaths) -> Result<Self, DatabaseError> {
        Self::open_path(&paths.workspace_state_path())
    }

    pub(crate) fn open_path(path: &Path) -> Result<Self, DatabaseError> {
        #[cfg(test)]
        if test_faults::take_open_failure() {
            return Err(DatabaseError::IncompatibleSchema);
        }
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    state: WorkspaceState::default(),
                    path: path.to_path_buf(),
                    access: DatabaseAccess::ReadWrite,
                    schema_version: WORKSPACE_FORMAT_VERSION,
                });
            }
            Err(error) => return Err(error.into()),
        };
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| DatabaseError::Corrupt)?;
        let version = value
            .get("format_version")
            .and_then(serde_json::Value::as_u64)
            .and_then(|version| u32::try_from(version).ok())
            .ok_or(DatabaseError::Corrupt)?;
        if version < WORKSPACE_FORMAT_VERSION {
            return Err(DatabaseError::IncompatibleSchema);
        }
        let state = serde_json::from_value::<WorkspaceFile>(value)
            .map(|file| file.state)
            .unwrap_or_default();
        let access = if version > WORKSPACE_FORMAT_VERSION {
            DatabaseAccess::ReadOnlyHigherVersion
        } else {
            DatabaseAccess::ReadWrite
        };
        Ok(Self {
            state,
            path: path.to_path_buf(),
            access,
            schema_version: version,
        })
    }

    pub(crate) const fn access(&self) -> DatabaseAccess {
        self.access
    }

    pub(crate) const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    pub(super) fn encode_file(&self) -> Result<Vec<u8>, DatabaseError> {
        serde_json::to_vec(&WorkspaceFile {
            format_version: WORKSPACE_FORMAT_VERSION,
            state: self.state.clone(),
        })
        .map_err(|_| DatabaseError::InvalidData)
    }

    /// 在所有权一致的内存副本上执行变更并在成功后原子落盘；失败回滚内存态。
    pub(super) fn transact<T, E>(
        &mut self,
        change: impl FnOnce(&mut WorkspaceState) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<DatabaseError>,
    {
        if self.access != DatabaseAccess::ReadWrite {
            return Err(DatabaseError::IncompatibleSchema.into());
        }
        let backup = self.state.clone();
        let value = match change(&mut self.state) {
            Ok(value) => value,
            Err(error) => {
                self.state = backup;
                return Err(error);
            }
        };
        match self.persist() {
            Ok(()) => Ok(value),
            Err(error) => {
                self.state = backup;
                Err(error.into())
            }
        }
    }

    pub(super) fn persist(&self) -> Result<(), DatabaseError> {
        #[cfg(test)]
        {
            test_faults::wait_if_blocked();
            if test_faults::write_failure() {
                return Err(DatabaseError::Io(io::Error::other(
                    "injected workspace write failure",
                )));
            }
        }
        let bytes = self.encode_file()?;
        crate::atomic_file::write_current_user(&self.path, &bytes)?;
        Ok(())
    }

    /// 将一致状态写入新目标；不覆盖既有目标，失败只留下不可误用的残片清理。
    pub(crate) fn backup_to_new(&self, destination: &Path) -> Result<(), DatabaseError> {
        if destination.exists() {
            return Err(DatabaseError::BackupTargetExists);
        }
        let result = (|| {
            if self.access == DatabaseAccess::ReadOnlyHigherVersion {
                let bytes = std::fs::read(&self.path)?;
                crate::atomic_file::write_current_user(destination, &bytes)?;
            } else {
                let bytes = self.encode_file()?;
                crate::atomic_file::write_current_user(destination, &bytes)?;
            }
            let copy = Self::open_path(destination)?;
            if copy.access() == self.access && copy.schema_version() == self.schema_version {
                Ok(())
            } else {
                Err(DatabaseError::IncompatibleSchema)
            }
        })();
        if result.is_err()
            && let Err(error) = std::fs::remove_file(destination)
            && error.kind() != io::ErrorKind::NotFound
        {}
        result
    }

    /// 刷新灾难副本：直接原子替换正式副本；失败保留旧副本。
    pub(crate) fn refresh_disaster_copy(&self, paths: &AppPaths) -> Result<(), DatabaseError> {
        let bytes = self.encode_file()?;
        crate::atomic_file::write_current_user(&paths.workspace_disaster_copy_path(), &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
impl WorkspaceDatabase {
    /// 测试注入：覆盖全部 ViewState 行的原始正文并落盘，模拟损坏记录。
    pub(crate) fn test_corrupt_all_view_states(&mut self, raw: &str) {
        for row in self.state.view_states.values_mut() {
            row.state_json = raw.to_owned();
        }
        self.persist().unwrap();
    }

    /// 测试读取原始快照 JSON。
    pub(crate) fn test_snapshot_json(&self) -> Option<String> {
        self.state.snapshot_json.clone()
    }

    /// 测试注入：替换原始快照 JSON 并落盘。
    pub(crate) fn test_set_snapshot_json(&mut self, raw: Option<String>) {
        self.state.snapshot_json = raw;
        self.persist().unwrap();
    }
}

/// 测试故障注入：阻塞写入、一次性写失败与关闭提交失败，替代旧 SQLite 锁／触发器。
#[cfg(test)]
pub(crate) mod test_faults {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex};

    static FAIL_WRITES: AtomicBool = AtomicBool::new(false);
    static FAIL_OPEN: AtomicBool = AtomicBool::new(false);
    static FAIL_CLOSE_COMMIT: AtomicBool = AtomicBool::new(false);
    static FAIL_PROJECT_CLEANUP: AtomicBool = AtomicBool::new(false);
    static BLOCKED: Mutex<bool> = Mutex::new(false);
    static UNBLOCKED: Condvar = Condvar::new();

    pub(crate) fn set_write_failure(fail: bool) {
        FAIL_WRITES.store(fail, Ordering::SeqCst);
    }

    pub(crate) fn write_failure() -> bool {
        FAIL_WRITES.load(Ordering::SeqCst)
    }

    pub(crate) fn fail_next_open() {
        FAIL_OPEN.store(true, Ordering::SeqCst);
    }

    pub(crate) fn take_open_failure() -> bool {
        FAIL_OPEN.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn fail_next_close_commit() {
        FAIL_CLOSE_COMMIT.store(true, Ordering::SeqCst);
    }

    pub(crate) fn take_close_commit_failure() -> bool {
        FAIL_CLOSE_COMMIT.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn fail_next_project_cleanup() {
        FAIL_PROJECT_CLEANUP.store(true, Ordering::SeqCst);
    }

    pub(crate) fn take_project_cleanup_failure() -> bool {
        FAIL_PROJECT_CLEANUP.swap(false, Ordering::SeqCst)
    }

    /// 阻塞后续存储写入直到 guard 释放。
    pub(crate) struct WriteBlock;

    impl WriteBlock {
        pub(crate) fn engage() -> Self {
            let mut blocked = BLOCKED.lock().unwrap();
            *blocked = true;
            Self
        }
    }

    impl Drop for WriteBlock {
        fn drop(&mut self) {
            let mut blocked = BLOCKED.lock().unwrap();
            *blocked = false;
            UNBLOCKED.notify_all();
        }
    }

    pub(crate) fn wait_if_blocked() {
        let mut blocked = BLOCKED.lock().unwrap();
        while *blocked {
            blocked = UNBLOCKED.wait(blocked).unwrap();
        }
    }
}
