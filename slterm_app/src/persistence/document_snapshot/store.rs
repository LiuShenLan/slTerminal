//! 快照文件身份、总配额、驱逐与删除提交边界。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use slterm_document::{DocumentId, DocumentSession};
use slterm_path::AppPaths;
use slterm_workspace::{CloseDecision, CloseTarget};

use super::envelope::{
    DocumentSnapshot, SNAPSHOT_BODY_LIMIT_BYTES, SNAPSHOT_FILE_LIMIT_BYTES, SnapshotStoreError,
};
use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};

pub(crate) const SNAPSHOT_TOTAL_QUOTA_BYTES: u64 = 256 * 1024 * 1024;
/// 无主快照保留期；超过且不被布局引用才进入清理候选。
pub(crate) const SNAPSHOT_STALE_AGE: std::time::Duration =
    std::time::Duration::from_secs(7 * 24 * 60 * 60);

struct StoredSnapshot {
    snapshot: DocumentSnapshot,
    path: PathBuf,
    modified: SystemTime,
}

pub(crate) struct SnapshotRecoveryScan {
    pub(crate) snapshots: Vec<DocumentSnapshot>,
    pub(crate) corrupt: Vec<PathBuf>,
    /// 同一 DocumentId 除确定性保留者外的其余有效文件，需隔离记账。
    pub(crate) duplicates: Vec<PathBuf>,
}

/// 快照目录的唯一文件所有者；所有调用只能位于专用后台写线程。
pub(crate) struct DocumentSnapshotStore {
    root: PathBuf,
    pub(super) total_quota: u64,
}

impl DocumentSnapshotStore {
    pub(crate) fn new(paths: &AppPaths) -> Self {
        Self {
            root: paths.local_root().join("snapshots"),
            total_quota: SNAPSHOT_TOTAL_QUOTA_BYTES,
        }
    }

    fn path(&self, id: DocumentId) -> PathBuf {
        self.root.join(format!("{id}.snap"))
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// 陈旧快照候选：超过保留期且信封头身份不被布局引用的普通快照文件。
    /// 损坏或无法确认身份的文件跳过，留给启动隔离。
    pub(crate) fn stale_candidates(
        &self,
        referenced: &BTreeSet<DocumentId>,
        now: SystemTime,
    ) -> Vec<(PathBuf, u64)> {
        stale_candidates_in(&self.root, referenced, now)
    }

    pub(crate) fn read(
        &self,
        id: DocumentId,
    ) -> Result<Option<DocumentSnapshot>, SnapshotStoreError> {
        let path = self.path(id);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let snapshot = DocumentSnapshot::decode(&bytes)?;
                if snapshot.document_id() != id {
                    return Err(SnapshotStoreError::Corrupt);
                }
                Ok(Some(snapshot))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // 文件名不是身份：规范名缺失时按信封头查找有效快照。
                let (entries, _corrupt) = self.scan_directory(true)?;
                let (winners, _duplicates) = self.select_unique(entries);
                Ok(winners
                    .into_iter()
                    .find(|entry| entry.snapshot.document_id() == id)
                    .map(|entry| entry.snapshot))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// 配额只驱逐非打开脏 Document 的旧快照；不足时不改变任何既有文件。
    pub(crate) fn write(
        &mut self,
        candidate: &DocumentSnapshot,
        protected: &BTreeSet<DocumentId>,
    ) -> Result<(), SnapshotStoreError> {
        // 无关损坏文件留给启动隔离；运行期写入不因旁路文件失败。
        let (entries, _corrupt) = self.scan_directory(true)?;
        let old_paths = entries
            .iter()
            .filter(|entry| entry.snapshot.document_id() == candidate.document_id())
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let (mut stored, _duplicates) = self.select_unique(entries);
        stored.retain(|entry| entry.snapshot.document_id() != candidate.document_id());
        let body_len = candidate.body_len() as u64;
        if body_len > SNAPSHOT_BODY_LIMIT_BYTES {
            return Err(SnapshotStoreError::QuotaExceeded);
        }
        let mut used = stored
            .iter()
            .try_fold(0_u64, |total, entry| {
                total.checked_add(entry.snapshot.body_len() as u64)
            })
            .ok_or(SnapshotStoreError::QuotaExceeded)?;
        let required = used
            .checked_add(body_len)
            .ok_or(SnapshotStoreError::QuotaExceeded)?;
        let mut evictions = Vec::new();
        if required > self.total_quota {
            stored.sort_by_key(|entry| (entry.modified, entry.snapshot.document_id()));
            for entry in stored {
                if protected.contains(&entry.snapshot.document_id()) {
                    continue;
                }
                used = used.saturating_sub(entry.snapshot.body_len() as u64);
                evictions.push(entry);
                if used
                    .checked_add(body_len)
                    .is_some_and(|total| total <= self.total_quota)
                {
                    break;
                }
            }
        }
        if used
            .checked_add(body_len)
            .is_none_or(|total| total > self.total_quota)
        {
            return Err(SnapshotStoreError::QuotaExceeded);
        }

        let path = self.path(candidate.document_id());
        // 头身份优先：同一 Document 的所有旧有效文件即使文件名不符也按身份清理，
        // 写成功后清除全部旧位置残留，避免同身份多文件无法消歧。
        crate::atomic_file::write_current_user(&path, &candidate.encode()?)?;
        for eviction in evictions {
            remove_file(&eviction.path)?;
        }
        for stale in old_paths {
            if stale != path {
                remove_file(&stale)?;
            }
        }
        Ok(())
    }

    /// 保存完成或撤销回 saved_state 后删除冗余快照；脏正文绝不在此删除。
    pub(crate) fn reconcile(
        &mut self,
        session: &DocumentSession,
    ) -> Result<(), SnapshotStoreError> {
        if session.is_dirty() {
            return Ok(());
        }
        self.delete_validated(session.id())
    }

    /// 最后引用关闭必须携带包含该 Document 且已越过状态提交边界的真实意图。
    pub(crate) fn delete_closed(
        &mut self,
        id: DocumentId,
        close: &PersistedCloseIntent,
    ) -> Result<(), SnapshotStoreError> {
        if close.commit_status == CloseCommitStatus::Collected
            || !close.intent.objects().any(|object| {
                object.id == CloseTarget::Document(id)
                    && object.decision != CloseDecision::NotRequired
            })
        {
            return Err(SnapshotStoreError::CloseNotCommitted);
        }
        self.delete_validated(id)
    }

    /// 按信封头身份删除所有匹配有效文件；损坏文件留给启动隔离，
    /// 任何清理路径都不得直接物理删除。
    pub(super) fn delete_validated(&mut self, id: DocumentId) -> Result<(), SnapshotStoreError> {
        let canonical = self.path(id);
        if canonical.try_exists()? {
            let snapshot = DocumentSnapshot::decode(&std::fs::read(&canonical)?)?;
            if snapshot.document_id() != id {
                return Err(SnapshotStoreError::Corrupt);
            }
        }
        let (entries, _corrupt) = self.scan_directory(true)?;
        for entry in entries {
            if entry.snapshot.document_id() == id {
                remove_file(&entry.path)?;
            }
        }
        Ok(())
    }

    pub(crate) fn scan_for_recovery(&self) -> Result<SnapshotRecoveryScan, SnapshotStoreError> {
        let (entries, corrupt) = self.scan_directory(true)?;
        let (entries, duplicates) = self.select_unique(entries);
        Ok(SnapshotRecoveryScan {
            snapshots: entries.into_iter().map(|entry| entry.snapshot).collect(),
            corrupt,
            duplicates,
        })
    }

    /// 只把本目录内的损坏快照改名到独立隔离目录，不读取或删除正文。
    pub(crate) fn quarantine(&self, path: &Path) -> io::Result<PathBuf> {
        if path.parent() != Some(self.root.as_path())
            || path.extension().and_then(|value| value.to_str()) != Some("snap")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "隔离来源不是本快照目录文件",
            ));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "快照文件名无效"))?;
        let directory = self
            .root
            .parent()
            .ok_or_else(|| io::Error::other("快照目录缺少本地根"))?
            .join("quarantine/snapshots");
        std::fs::create_dir_all(&directory)?;
        let target = directory.join(format!("{name}.{}.quarantine", uuid::Uuid::now_v7()));
        std::fs::rename(path, &target)?;
        Ok(target)
    }

    fn scan_directory(
        &self,
        allow_corrupt: bool,
    ) -> Result<(Vec<StoredSnapshot>, Vec<PathBuf>), SnapshotStoreError> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok((Vec::new(), Vec::new()));
            }
            Err(error) => return Err(error.into()),
        };
        let mut snapshots = Vec::new();
        let mut corrupt = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("snap") {
                continue;
            }
            if !entry.file_type()?.is_file() {
                return Err(SnapshotStoreError::Corrupt);
            }
            // 文件身份以信封头为准：文件名不一致不构成损坏。
            let decoded = DocumentSnapshot::decode(&std::fs::read(&path)?).ok();
            if let Some(snapshot) = decoded {
                snapshots.push(StoredSnapshot {
                    snapshot,
                    modified: entry.metadata()?.modified()?,
                    path,
                });
            } else if allow_corrupt {
                corrupt.push(path);
            } else {
                return Err(SnapshotStoreError::Corrupt);
            }
        }
        snapshots.sort_by(|left, right| left.path.cmp(&right.path));
        corrupt.sort();
        Ok((snapshots, corrupt))
    }

    /// 每个 DocumentId 确定性保留一个有效文件：规范名优先，否则路径字典序最小；
    /// 其余有效副本作为隔离候选返回，禁止静默覆盖。
    fn select_unique(&self, entries: Vec<StoredSnapshot>) -> (Vec<StoredSnapshot>, Vec<PathBuf>) {
        let mut grouped: BTreeMap<DocumentId, Vec<StoredSnapshot>> = BTreeMap::new();
        for entry in entries {
            grouped
                .entry(entry.snapshot.document_id())
                .or_default()
                .push(entry);
        }
        let mut winners = Vec::new();
        let mut duplicates = Vec::new();
        for (id, mut group) in grouped {
            group.sort_by(|left, right| left.path.cmp(&right.path));
            let canonical = self.path(id);
            let winner_index = group
                .iter()
                .position(|entry| entry.path == canonical)
                .unwrap_or(0);
            winners.push(group.remove(winner_index));
            duplicates.extend(group.into_iter().map(|entry| entry.path));
        }
        winners.sort_by(|left, right| left.path.cmp(&right.path));
        duplicates.sort();
        (winners, duplicates)
    }
}

fn remove_file(path: &Path) -> Result<(), SnapshotStoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn stale_candidates_in(
    root: &Path,
    referenced: &BTreeSet<DocumentId>,
    now: SystemTime,
) -> Vec<(PathBuf, u64)> {
    let ordinary_root = std::fs::symlink_metadata(root).is_ok_and(|metadata| {
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && !crate::platform::file_operations::is_reparse_point(&metadata)
    });
    if !ordinary_root {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.parent() != Some(root) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !name.ends_with(".snap") {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink()
            || crate::platform::file_operations::is_reparse_point(&metadata)
            || !metadata.is_file()
        {
            continue;
        }
        let stale = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= SNAPSHOT_STALE_AGE);
        if !stale || metadata.len() > SNAPSHOT_FILE_LIMIT_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // 文件名不是身份：按信封头判定引用；损坏文件跳过留给启动隔离。
        let Ok(snapshot) = DocumentSnapshot::decode(&bytes) else {
            continue;
        };
        if referenced.contains(&snapshot.document_id()) {
            continue;
        }
        candidates.push((path, metadata.len()));
    }
    candidates.sort();
    candidates
}
