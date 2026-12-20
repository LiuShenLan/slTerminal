//! 文件树单项操作：先捕获不可变计划，执行前重新解析、授权并比对真实状态。
//! 本服务含阻塞 I/O，只允许在后台执行体调用。

use std::{
    io::{self, Read as _},
    sync::Arc,
    time::UNIX_EPOCH,
};

use sha2::{Digest as _, Sha256};
use slterm_path::{
    CanonicalPath, FileIdentity, PathGrant, PathOperation, PathPolicy, PathRequest, ResolvedPath,
};
use slterm_sidebar::FileTreeRoot;
use uuid::Uuid;

use super::paste_journal::{PastePath, PasteSnapshot};
use crate::platform::{
    document_paths::{DocumentPathResolver, SystemDocumentPathResolver},
    file_operations,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileOperationKind {
    CreateFile,
    CreateDirectory,
    Copy,
    Rename,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecyclePolicy {
    NotApplicable,
    RecycleBin,
    /// 用户显式确认的永久删除；仍走同一身份/父目录/授权复核。
    Permanent,
}

#[derive(Clone, Debug)]
struct OperationDestination {
    lexical_path: CanonicalPath,
    canonical_path: CanonicalPath,
    file_identity: Option<FileIdentity>,
    parent: ResolvedPath,
}

/// 已授权的计划只保存预期事实，不保存可沿用到执行时的授权结果。
#[derive(Clone, Debug)]
pub(crate) struct OperationPlan {
    kind: FileOperationKind,
    root_id: FileTreeRoot,
    source_root_id: Option<FileTreeRoot>,
    authorization_generation: u64,
    lexical_path: CanonicalPath,
    canonical_path: CanonicalPath,
    file_identity: Option<FileIdentity>,
    expected_fingerprint: Option<[u8; 32]>,
    parent: Option<ResolvedPath>,
    destination: Option<OperationDestination>,
    recycle_policy: RecyclePolicy,
    document_revision: Option<u64>,
    operation_id: Uuid,
    /// 计划是否经链接访问目标；执行成功或失败都进入审计通道。
    link_origin: Option<CanonicalPath>,
}

impl OperationPlan {
    #[cfg(test)]
    pub(super) fn authorization_generation_for_test(&self) -> u64 {
        self.authorization_generation
    }

    pub(super) fn paste_snapshot(&self) -> PasteSnapshot {
        PasteSnapshot {
            lexical_path: self.lexical_path.clone(),
            resolved: ResolvedPath::new(self.canonical_path.clone(), self.file_identity),
            fingerprint: self
                .expected_fingerprint
                .expect("持久化文件操作必须具有预期指纹"),
            authorization_generation: self.authorization_generation,
        }
    }

    pub(super) fn paste_destination(&self) -> PastePath {
        let destination = self
            .destination
            .as_ref()
            .expect("复制或移动计划必须包含目标");
        PastePath {
            lexical_path: destination.lexical_path.clone(),
            canonical_path: destination.canonical_path.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileOperationOutcome {
    Completed,
    AlreadyAbsent,
}

#[derive(Debug)]
pub(crate) enum FileOperationError {
    Unauthorized,
    Changed,
    Journal,
    /// 计划层明确拒绝该操作语义（如永久删除普通目录）。
    Unsupported,
    /// 回收站不可用：唯一的「允许改为永久删除」失败类别。
    RecycleBin(io::Error),
    Io(io::Error),
}

impl From<io::Error> for FileOperationError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 文件操作失败的封闭类别；UI 按类别给原因，不展示底层错误文本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileOperationFailure {
    Unauthorized,
    Changed,
    Journal,
    Unsupported,
    RecycleBin,
    PermissionDenied,
    Locked,
    DiskFull,
    PathMissing,
    Other,
}

pub(crate) fn classify_operation_error(error: &FileOperationError) -> FileOperationFailure {
    use crate::text_document::{SaveIoFailure, classify_save_io};
    match error {
        FileOperationError::Unauthorized => FileOperationFailure::Unauthorized,
        FileOperationError::Changed => FileOperationFailure::Changed,
        FileOperationError::Journal => FileOperationFailure::Journal,
        FileOperationError::Unsupported => FileOperationFailure::Unsupported,
        FileOperationError::RecycleBin(_) => FileOperationFailure::RecycleBin,
        FileOperationError::Io(error) => match classify_save_io(error) {
            SaveIoFailure::PermissionDenied => FileOperationFailure::PermissionDenied,
            SaveIoFailure::Locked => FileOperationFailure::Locked,
            SaveIoFailure::DiskFull => FileOperationFailure::DiskFull,
            SaveIoFailure::PathMissing => FileOperationFailure::PathMissing,
            SaveIoFailure::Other => FileOperationFailure::Other,
        },
    }
}

pub(crate) trait RecycleBin: Send + Sync {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> io::Result<()>;
}

struct SystemRecycleBin;

impl RecycleBin for SystemRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> io::Result<()> {
        file_operations::send_to_recycle_bin(path).map_err(io::Error::other)
    }
}

#[derive(Clone)]
pub(crate) struct FileOperationService {
    resolver: Arc<dyn DocumentPathResolver>,
    recycle_bin: Arc<dyn RecycleBin>,
}

impl Default for FileOperationService {
    fn default() -> Self {
        Self {
            resolver: Arc::new(SystemDocumentPathResolver),
            recycle_bin: Arc::new(SystemRecycleBin),
        }
    }
}

impl FileOperationService {
    #[cfg(test)]
    pub(crate) fn with_recycle_bin_for_test(recycle_bin: Arc<dyn RecycleBin>) -> Self {
        Self {
            recycle_bin,
            ..Self::default()
        }
    }

    /// 导航历史来源回收站删除：来源来自扫描结果，不经项目文件树计划与授权。
    pub(crate) fn recycle_history_source(&self, path: &std::path::Path) -> io::Result<()> {
        self.recycle_bin.send_to_recycle_bin(path)
    }

    pub(crate) fn plan_create_file(
        &self,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        self.plan_create(FileOperationKind::CreateFile, root_id, target, grants)
    }

    pub(crate) fn plan_create_directory(
        &self,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        self.plan_create(FileOperationKind::CreateDirectory, root_id, target, grants)
    }

    fn plan_create(
        &self,
        kind: FileOperationKind,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        validate_entry_path(target)?;
        let generation = crate::app_shell::authorization::current_generation();
        let resolved = self.resolver.resolve_write_target(target)?;
        if resolved.file_identity().is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "目标已存在").into());
        }
        let resolved = self.authorize(target, &resolved, grants, generation, generation)?;
        let parent = self.resolve_parent(&resolved)?;
        Ok(OperationPlan {
            kind,
            root_id,
            source_root_id: None,
            authorization_generation: generation,
            lexical_path: target.clone(),
            canonical_path: resolved.canonical_path().clone(),
            file_identity: None,
            expected_fingerprint: None,
            parent: Some(parent),
            destination: None,
            recycle_policy: RecyclePolicy::NotApplicable,
            document_revision: None,
            operation_id: Uuid::now_v7(),
            link_origin: resolved.link_origin().cloned(),
        })
    }

    pub(crate) fn check_source(
        &self,
        source: &CanonicalPath,
        operation: PathOperation,
        grants: &[PathGrant],
    ) -> Result<PasteSnapshot, FileOperationError> {
        let generation = crate::app_shell::authorization::current_generation();
        self.check_source_at_generation(source, operation, grants, generation)
    }

    fn check_source_at_generation(
        &self,
        source: &CanonicalPath,
        operation: PathOperation,
        grants: &[PathGrant],
        generation: u64,
    ) -> Result<PasteSnapshot, FileOperationError> {
        let resolved = self.resolver.resolve_entry(source)?;
        let resolved =
            self.authorize_with(operation, source, &resolved, grants, generation, generation)?;
        let fingerprint = entry_fingerprint(&resolved)?;
        Ok(PasteSnapshot {
            lexical_path: source.clone(),
            resolved,
            fingerprint,
            authorization_generation: generation,
        })
    }

    pub(crate) fn plan_copy(
        &self,
        source_root: FileTreeRoot,
        destination_root: FileTreeRoot,
        source: &CanonicalPath,
        destination: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        validate_entry_path(destination)?;
        let generation = crate::app_shell::authorization::current_generation();
        let snapshot =
            self.check_source_at_generation(source, PathOperation::Read, grants, generation)?;
        let resolved = snapshot.resolved.clone();
        let expected_fingerprint = snapshot.fingerprint;
        let destination_resolved = self.resolver.resolve_write_target(destination)?;
        if destination_resolved.file_identity().is_some() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "目标已存在").into());
        }
        let destination_resolved = self.authorize(
            destination,
            &destination_resolved,
            grants,
            generation,
            generation,
        )?;
        let destination_parent = self.resolve_parent(&destination_resolved)?;
        Ok(OperationPlan {
            kind: FileOperationKind::Copy,
            root_id: destination_root,
            source_root_id: Some(source_root),
            authorization_generation: generation,
            lexical_path: source.clone(),
            canonical_path: resolved.canonical_path().clone(),
            file_identity: resolved.file_identity(),
            expected_fingerprint: Some(expected_fingerprint),
            parent: None,
            destination: Some(OperationDestination {
                lexical_path: destination.clone(),
                canonical_path: destination_resolved.canonical_path().clone(),
                file_identity: None,
                parent: destination_parent,
            }),
            recycle_policy: RecyclePolicy::NotApplicable,
            document_revision: None,
            operation_id: Uuid::now_v7(),
            link_origin: resolved
                .link_origin()
                .or(destination_resolved.link_origin())
                .cloned(),
        })
    }

    pub(crate) fn plan_rename(
        &self,
        root_id: FileTreeRoot,
        source: &CanonicalPath,
        destination: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        validate_entry_path(destination)?;
        let generation = crate::app_shell::authorization::current_generation();
        let resolved = self.resolver.resolve_entry(source)?;
        let resolved = self.authorize(source, &resolved, grants, generation, generation)?;
        let expected_fingerprint = entry_fingerprint(&resolved)?;
        let destination_resolved = self.resolve_existing_entry(destination)?;
        if destination_resolved.file_identity().is_some()
            && destination_resolved.file_identity() != resolved.file_identity()
        {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "目标已存在").into());
        }
        let destination_resolved = self.authorize(
            destination,
            &destination_resolved,
            grants,
            generation,
            generation,
        )?;
        let destination_parent = self.resolve_parent(&destination_resolved)?;
        Ok(OperationPlan {
            kind: FileOperationKind::Rename,
            root_id,
            source_root_id: None,
            authorization_generation: generation,
            lexical_path: source.clone(),
            canonical_path: resolved.canonical_path().clone(),
            file_identity: resolved.file_identity(),
            expected_fingerprint: Some(expected_fingerprint),
            parent: None,
            destination: Some(OperationDestination {
                lexical_path: destination.clone(),
                canonical_path: destination_resolved.canonical_path().clone(),
                file_identity: destination_resolved.file_identity(),
                parent: destination_parent,
            }),
            recycle_policy: RecyclePolicy::NotApplicable,
            document_revision: None,
            operation_id: Uuid::now_v7(),
            link_origin: resolved
                .link_origin()
                .or(destination_resolved.link_origin())
                .cloned(),
        })
    }

    pub(crate) fn plan_delete(
        &self,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        self.plan_delete_with_policy(root_id, target, grants, RecyclePolicy::RecycleBin)
    }

    /// 用户显式确认后的永久删除计划：与非永久删除共享全部身份与授权复核。
    pub(crate) fn plan_delete_permanent(
        &self,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
    ) -> Result<OperationPlan, FileOperationError> {
        self.plan_delete_with_policy(root_id, target, grants, RecyclePolicy::Permanent)
    }

    fn plan_delete_with_policy(
        &self,
        root_id: FileTreeRoot,
        target: &CanonicalPath,
        grants: &[PathGrant],
        recycle_policy: RecyclePolicy,
    ) -> Result<OperationPlan, FileOperationError> {
        let generation = crate::app_shell::authorization::current_generation();
        let resolved = self.resolver.resolve_entry(target)?;
        let resolved = self.authorize(target, &resolved, grants, generation, generation)?;
        if matches!(recycle_policy, RecyclePolicy::Permanent) {
            let metadata = std::fs::symlink_metadata(resolved.canonical_path().as_path())?;
            if metadata.is_dir() && !file_operations::is_reparse_point(&metadata) {
                return Err(FileOperationError::Unsupported);
            }
        }
        let expected_fingerprint = entry_fingerprint(&resolved)?;
        Ok(OperationPlan {
            kind: FileOperationKind::Delete,
            root_id,
            source_root_id: None,
            authorization_generation: generation,
            lexical_path: target.clone(),
            canonical_path: resolved.canonical_path().clone(),
            file_identity: resolved.file_identity(),
            expected_fingerprint: Some(expected_fingerprint),
            parent: None,
            destination: None,
            recycle_policy,
            document_revision: None,
            operation_id: Uuid::now_v7(),
            link_origin: resolved.link_origin().cloned(),
        })
    }

    pub(crate) fn execute(
        &self,
        plan: &OperationPlan,
        grants: &[PathGrant],
    ) -> Result<FileOperationOutcome, FileOperationError> {
        let current_authorization_generation =
            crate::app_shell::authorization::current_generation();
        let result = if plan.authorization_generation == current_authorization_generation {
            match plan.kind {
                FileOperationKind::CreateFile | FileOperationKind::CreateDirectory => {
                    self.execute_create(plan, grants, current_authorization_generation)?;
                    Ok(FileOperationOutcome::Completed)
                }
                FileOperationKind::Rename => {
                    self.execute_rename(plan, grants, current_authorization_generation)?;
                    Ok(FileOperationOutcome::Completed)
                }
                FileOperationKind::Copy => {
                    self.execute_copy(plan, grants, current_authorization_generation)?;
                    Ok(FileOperationOutcome::Completed)
                }
                FileOperationKind::Delete => {
                    self.execute_delete(plan, grants, current_authorization_generation)
                }
            }
        } else {
            Err(FileOperationError::Unauthorized)
        };
        if plan.link_origin.is_some() {
            let operation = match plan.kind {
                FileOperationKind::Delete => "file_link_delete",
                _ => "file_link_write",
            };
            crate::audit::record(
                crate::audit::AuditEvent::new(
                    operation,
                    "link_target",
                    if result.is_ok() {
                        crate::audit::AuditResult::Ok
                    } else {
                        crate::audit::AuditResult::Error
                    },
                )
                .with_path(plan.canonical_path.as_path()),
            );
        }
        result
    }

    fn execute_create(
        &self,
        plan: &OperationPlan,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> Result<(), FileOperationError> {
        let resolved = self.resolver.resolve_write_target(&plan.lexical_path)?;
        let resolved = self.authorize(
            &plan.lexical_path,
            &resolved,
            grants,
            plan.authorization_generation,
            current_authorization_generation,
        )?;
        if resolved.canonical_path() != &plan.canonical_path || resolved.file_identity().is_some() {
            return Err(FileOperationError::Changed);
        }
        self.recheck_parent(plan.parent.as_ref().expect("新建计划必须包含父目录"))?;
        match plan.kind {
            FileOperationKind::CreateFile => {
                file_operations::create_file(plan.lexical_path.as_path())?;
            }
            FileOperationKind::CreateDirectory => {
                file_operations::create_directory(plan.lexical_path.as_path())?;
            }
            FileOperationKind::Copy | FileOperationKind::Rename | FileOperationKind::Delete => {
                unreachable!("新建执行体只接受新建计划");
            }
        }
        Ok(())
    }

    fn execute_copy(
        &self,
        plan: &OperationPlan,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> Result<(), FileOperationError> {
        self.recheck_existing(
            plan,
            PathOperation::Read,
            grants,
            current_authorization_generation,
        )?;
        let destination = plan.destination.as_ref().expect("复制计划必须包含目标");
        let resolved = self
            .resolver
            .resolve_write_target(&destination.lexical_path)?;
        let resolved = self.authorize(
            &destination.lexical_path,
            &resolved,
            grants,
            plan.authorization_generation,
            current_authorization_generation,
        )?;
        if resolved.canonical_path() != &destination.canonical_path
            || resolved.file_identity() != destination.file_identity
        {
            return Err(FileOperationError::Changed);
        }
        self.recheck_parent(&destination.parent)?;
        file_operations::copy_path(
            plan.lexical_path.as_path(),
            destination.lexical_path.as_path(),
        )?;
        Ok(())
    }

    fn execute_rename(
        &self,
        plan: &OperationPlan,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> Result<(), FileOperationError> {
        self.recheck_existing(
            plan,
            PathOperation::Write,
            grants,
            current_authorization_generation,
        )?;
        let destination = plan.destination.as_ref().expect("重命名计划必须包含目标");
        let resolved = self.resolve_existing_entry(&destination.lexical_path)?;
        let resolved = self.authorize(
            &destination.lexical_path,
            &resolved,
            grants,
            plan.authorization_generation,
            current_authorization_generation,
        )?;
        if resolved.canonical_path() != &destination.canonical_path
            || resolved.file_identity() != destination.file_identity
        {
            return Err(FileOperationError::Changed);
        }
        self.recheck_parent(&destination.parent)?;
        file_operations::rename_path(
            plan.lexical_path.as_path(),
            destination.lexical_path.as_path(),
        )?;
        Ok(())
    }

    fn execute_delete(
        &self,
        plan: &OperationPlan,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> Result<FileOperationOutcome, FileOperationError> {
        match self.recheck_existing(
            plan,
            PathOperation::Write,
            grants,
            current_authorization_generation,
        ) {
            Ok(()) => {}
            Err(FileOperationError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return match std::fs::symlink_metadata(plan.lexical_path.as_path()) {
                    Ok(_) => Err(FileOperationError::Changed),
                    Err(metadata_error) if metadata_error.kind() == io::ErrorKind::NotFound => {
                        Ok(FileOperationOutcome::AlreadyAbsent)
                    }
                    Err(metadata_error) => Err(FileOperationError::Io(metadata_error)),
                };
            }
            Err(error) => return Err(error),
        }
        match plan.recycle_policy {
            RecyclePolicy::RecycleBin => {
                self.recycle_bin
                    .send_to_recycle_bin(plan.lexical_path.as_path())
                    .map_err(FileOperationError::RecycleBin)?;
            }
            RecyclePolicy::Permanent => {
                remove_entry_permanently(plan.lexical_path.as_path())?;
            }
            RecyclePolicy::NotApplicable => {
                unreachable!("删除计划必须携带删除策略");
            }
        }
        Ok(FileOperationOutcome::Completed)
    }

    fn recheck_existing(
        &self,
        plan: &OperationPlan,
        operation: PathOperation,
        grants: &[PathGrant],
        current_authorization_generation: u64,
    ) -> Result<(), FileOperationError> {
        let resolved = self.resolver.resolve_entry(&plan.lexical_path)?;
        let resolved = self.authorize_with(
            operation,
            &plan.lexical_path,
            &resolved,
            grants,
            plan.authorization_generation,
            current_authorization_generation,
        )?;
        if resolved.canonical_path() != &plan.canonical_path
            || resolved.file_identity() != plan.file_identity
        {
            return Err(FileOperationError::Changed);
        }
        if Some(entry_fingerprint(&resolved)?) != plan.expected_fingerprint {
            return Err(FileOperationError::Changed);
        }
        Ok(())
    }

    /// 既有目标按条目解析（不跟随最终链接）；不存在的名称才按写入目标解析。
    fn resolve_existing_entry(
        &self,
        lexical: &CanonicalPath,
    ) -> Result<ResolvedPath, FileOperationError> {
        match std::fs::symlink_metadata(lexical.as_path()) {
            Ok(_) => Ok(self.resolver.resolve_entry(lexical)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(self.resolver.resolve_write_target(lexical)?)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn resolve_parent(&self, target: &ResolvedPath) -> Result<ResolvedPath, FileOperationError> {
        let parent = target
            .canonical_path()
            .as_path()
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "目标缺少父目录"))?;
        let parent = CanonicalPath::new(parent)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        Ok(self.resolver.resolve(&parent)?)
    }

    fn recheck_parent(&self, expected: &ResolvedPath) -> Result<(), FileOperationError> {
        let current = self.resolver.resolve(expected.canonical_path())?;
        if current.canonical_path() != expected.canonical_path()
            || current.file_identity() != expected.file_identity()
        {
            return Err(FileOperationError::Changed);
        }
        Ok(())
    }

    fn authorize(
        &self,
        lexical: &CanonicalPath,
        resolved: &ResolvedPath,
        grants: &[PathGrant],
        expected_generation: u64,
        current_generation: u64,
    ) -> Result<ResolvedPath, FileOperationError> {
        self.authorize_with(
            PathOperation::Write,
            lexical,
            resolved,
            grants,
            expected_generation,
            current_generation,
        )
    }

    fn authorize_with(
        &self,
        operation: PathOperation,
        lexical: &CanonicalPath,
        resolved: &ResolvedPath,
        grants: &[PathGrant],
        expected_generation: u64,
        current_generation: u64,
    ) -> Result<ResolvedPath, FileOperationError> {
        let request = PathRequest {
            operation,
            lexical_path: lexical.as_path().to_path_buf(),
            root_hints: Vec::new(),
            session_grant: None,
            expected_authorization_generation: expected_generation,
        };
        let resolved = PathPolicy::authorize(&request, resolved, grants, current_generation)
            .map_err(|_| FileOperationError::Unauthorized)?
            .resolved_path()
            .clone();
        let path = resolved.canonical_path().as_path();
        if crate::ai_hook::is_protected_path(path) || crate::ai_hook::is_managed_cli_config(path) {
            return Err(FileOperationError::Unauthorized);
        }
        Ok(resolved)
    }
}

fn validate_entry_path(path: &CanonicalPath) -> Result<(), FileOperationError> {
    let name = path
        .as_path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "目标缺少有效名称"))?;
    file_operations::validate_entry_name(name)?;
    Ok(())
}

/// 条目指纹覆盖条目自身元数据与字节；链接条目额外覆盖目标文本。
///
/// 链接目标被改指时目标文本变化，计划与执行之间的复核必然失败。
fn entry_fingerprint(resolved: &ResolvedPath) -> io::Result<[u8; 32]> {
    use std::os::windows::ffi::OsStrExt as _;

    let path = resolved.canonical_path().as_path();
    let metadata = std::fs::symlink_metadata(path)?;
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "文件时间早于 Unix epoch"))?;
    let mut hasher = Sha256::new();
    hasher.update([u8::from(metadata.file_type().is_dir())]);
    hasher.update(metadata.len().to_le_bytes());
    hasher.update(modified.as_nanos().to_le_bytes());
    if file_operations::is_reparse_point(&metadata) {
        let target = std::fs::read_link(path)?;
        for unit in target.as_os_str().encode_wide() {
            hasher.update(unit.to_le_bytes());
        }
    } else if metadata.is_file() {
        let mut file = std::fs::File::open(path)?;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(hasher.finalize().into())
}

/// 永久删除只作用于条目本身：链接目录必须移除链接对象而不是跟随目标。
fn remove_entry_permanently(path: &std::path::Path) -> io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if file_operations::is_reparse_point(&metadata) {
        match std::fs::remove_dir(path) {
            Ok(()) => Ok(()),
            Err(directory_error) => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(_) => Err(directory_error),
            },
        }
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod operation_failure_tests {
    use super::*;

    #[test]
    fn operation_errors_classify_for_user_facing_messages() {
        use std::io;

        assert_eq!(
            classify_operation_error(&FileOperationError::Unauthorized),
            FileOperationFailure::Unauthorized
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Changed),
            FileOperationFailure::Changed
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Journal),
            FileOperationFailure::Journal
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Unsupported),
            FileOperationFailure::Unsupported
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::RecycleBin(io::Error::other("x"))),
            FileOperationFailure::RecycleBin
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Io(io::Error::from_raw_os_error(5))),
            FileOperationFailure::PermissionDenied
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Io(io::Error::from_raw_os_error(32))),
            FileOperationFailure::Locked
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Io(io::Error::from_raw_os_error(112))),
            FileOperationFailure::DiskFull
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Io(io::Error::from_raw_os_error(2))),
            FileOperationFailure::PathMissing
        );
        assert_eq!(
            classify_operation_error(&FileOperationError::Io(io::Error::other("x"))),
            FileOperationFailure::Other
        );
    }
}
