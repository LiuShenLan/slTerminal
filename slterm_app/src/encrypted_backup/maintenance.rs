//! 备份恢复的 staged 维护请求：启动维护期按类别应用，失败或中断全回滚。
//!
//! 运行期只投影所选类别并原子暂存，不落口令、不写目标文件；staged 条目与
//! 恢复点正文都经 DPAPI CurrentUser 加密，应用中断后重启只回滚、不重放未知
//! 副作用。应用成功才在同一事务内更换 `store_epoch` 并推进 `Applied`，使
//! 旧世代的 Journal／Operation 写全部失效。

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use slterm_path::AppPaths;
use zeroize::Zeroizing;

use super::recovery::{
    OriginalFile, RestoreTarget, decode_point, read_original, write_originals, write_point,
};
use super::workspace::{
    WORKSPACE_ENTRY_NAME, WorkspaceCapture, WorkspaceGeometryBackup, WorkspaceViewStateBackup,
    capture_workspace, decode_workspace, restore_workspace,
};
use super::{
    ARCHIVE_VERSION, BackupArchive, BackupCategory, BackupEntry, BackupManifest, BackupSelection,
    category_root, restore_directory_path, restore_path, validate_archive,
};
use crate::persistence::maintenance_request::{
    MaintenanceRequest, MaintenanceRequestStatus, RecoveryPointRecord, RecoveryPointStatus,
};
use crate::persistence::startup::{MaintenanceRequestError, MaintenanceRequestRecoverer};
use crate::persistence::workspace::WorkspaceDatabase;
use crate::persistence::workspace_writer::collect_workspace_parts;
use slterm_workspace::ViewStateRegistry;

/// 备份恢复维护请求的 kind；只有本模块恢复器解释 staged 材料。
pub(crate) const BACKUP_RESTORE_KIND: &str = "backup.restore";

/// 测试注入的应用故障点（仅测试构建存在）；`None` = 关闭。
#[cfg(test)]
static MAINTENANCE_APPLY_FAILPOINT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[derive(Serialize, Deserialize)]
struct StagedRestore {
    entries: Vec<BackupEntry>,
}

const fn category_key(category: BackupCategory) -> &'static str {
    match category {
        BackupCategory::Settings => "settings",
        BackupCategory::Workspace => "workspace",
    }
}

/// 恢复点行的对象键：类别前缀 + 根内相对名，禁止跨根同名混叠。
pub(super) fn object_key(target: &RestoreTarget) -> String {
    format!("{}:{}", category_key(target.category), target.name)
}

pub(super) fn point_relative(request_id: &str) -> String {
    format!("backup-recovery/{request_id}.slterm-recovery")
}

fn point_file_name(request_id: &str) -> String {
    format!("{request_id}.slterm-recovery")
}

fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("清理维护材料失败: {error}")),
    }
}

/// 运行期入口：全量校验所选类别 → 加密并登记 Prepared 请求 → 原子写暂存。
///
/// 口令与解密明文不落盘；暂存内容经导入侧敏感键复验，外部含凭据字段的
/// 归档整单拒绝。先有 owner 行再有材料，失败时显式撤销 owner。
pub(crate) fn stage_restore(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
    archive: &BackupArchive,
    selection: BackupSelection,
) -> Result<MaintenanceRequest, String> {
    validate_archive(archive)?;
    let categories: HashSet<_> = selection.categories().collect();
    if categories.is_empty() {
        return Err("至少选择一个恢复类别".to_owned());
    }
    let entries: Vec<BackupEntry> = archive
        .entries
        .iter()
        .filter(|entry| categories.contains(&entry.category))
        .cloned()
        .collect();
    if entries.is_empty() {
        return Err("所选类别没有可恢复文件".to_owned());
    }
    let request_id = uuid::Uuid::now_v7().to_string();
    let relative = format!("maintenance/{request_id}/staged.restore");
    let maintenance_root = restore_directory_path(paths.local_root(), "maintenance")?;
    crate::atomic_file::create_dir_current_user(&maintenance_root)
        .map_err(|error| format!("创建维护目录失败: {error}"))?;
    let request_directory_relative = format!("maintenance/{request_id}");
    let request_directory =
        restore_directory_path(paths.local_root(), &request_directory_relative)?;
    crate::atomic_file::create_dir_current_user(&request_directory)
        .map_err(|error| format!("创建暂存目录失败: {error}"))?;
    let path = restore_path(paths.local_root(), &relative)?;
    let plaintext = Zeroizing::new(
        serde_json::to_vec(&StagedRestore { entries })
            .map_err(|error| format!("序列化暂存材料失败: {error}"))?,
    );
    // 暂存件不得以明文携带解密条目：与恢复点同一 DPAPI CurrentUser 保护。
    let payload = crate::platform::dpapi::protect(&plaintext)
        .map_err(|error| format!("加密暂存材料失败: {error}"))?;
    let epoch = store
        .metadata()
        .map_err(|error| format!("读取工作区世代失败: {error}"))?
        .ok_or("工作区运行元数据缺失")?
        .store_epoch;
    let request = MaintenanceRequest {
        request_id,
        kind: BACKUP_RESTORE_KIND.to_owned(),
        status: MaintenanceRequestStatus::Prepared,
        staged_fingerprint: Sha256::digest(&payload).into(),
        store_epoch: epoch,
        staged_path: relative,
    };
    // owner 行先落定，材料随后写入：崩溃只留下可判定的 Prepared 缺失材料，
    // 不会产生无主文件；写失败时显式撤掉该 owner。
    if let Err(error) = store.register_maintenance_request(&request) {
        audit_backup(
            "backup_restore_stage",
            &path,
            crate::audit::AuditResult::Error,
        );
        return Err(format!("登记维护请求失败: {error}"));
    }
    if let Err(error) = crate::atomic_file::write_current_user(&path, &payload) {
        audit_backup(
            "backup_restore_stage",
            &path,
            crate::audit::AuditResult::Error,
        );
        let cleanup = store.discard_prepared_maintenance_request(&request.request_id);
        return Err(match cleanup {
            Ok(()) => format!("写入暂存材料失败: {error}"),
            Err(cleanup) => format!("写入暂存材料失败: {error}; 撤销维护请求失败: {cleanup}"),
        });
    }
    audit_backup("backup_restore_stage", &path, crate::audit::AuditResult::Ok);
    Ok(request)
}

/// 运行期撤回入口：校验目标恢复点已完成应用，再登记 `backup.undo` 请求。
pub(crate) fn stage_undo(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
    point_id: &str,
) -> Result<MaintenanceRequest, String> {
    let rows = store
        .recovery_points(point_id)
        .map_err(|error| format!("读取恢复点失败: {error}"))?;
    if rows.is_empty() {
        return Err("撤回目标恢复点不存在".to_owned());
    }
    if rows
        .iter()
        .any(|row| row.status != RecoveryPointStatus::Applied)
    {
        return Err("恢复点尚未完成应用".to_owned());
    }
    let relative = point_relative(point_id);
    let path = restore_path(paths.local_root(), &relative)?;
    let packet = crate::platform::file_operations::read_regular_file_no_follow(&path)
        .map_err(|error| format!("读取恢复点材料失败: {error}"))?;
    let epoch = store
        .metadata()
        .map_err(|error| format!("读取工作区世代失败: {error}"))?
        .ok_or("工作区运行元数据缺失")?
        .store_epoch;
    let request = MaintenanceRequest {
        request_id: uuid::Uuid::now_v7().to_string(),
        kind: super::undo::BACKUP_UNDO_KIND.to_owned(),
        status: MaintenanceRequestStatus::Prepared,
        staged_fingerprint: Sha256::digest(&packet).into(),
        store_epoch: epoch,
        staged_path: relative,
    };
    if let Err(error) = store.register_maintenance_request(&request) {
        audit_backup(
            "backup_restore_undo_stage",
            &path,
            crate::audit::AuditResult::Error,
        );
        return Err(format!("登记撤回请求失败: {error}"));
    }
    audit_backup(
        "backup_restore_undo_stage",
        &path,
        crate::audit::AuditResult::Ok,
    );
    Ok(request)
}

fn audit_backup(operation: &'static str, path: &Path, result: crate::audit::AuditResult) {
    crate::audit::record(
        crate::audit::AuditEvent::new(operation, "encrypted_backup::maintenance", result)
            .with_path(path),
    );
}

/// 从持久事实采集工作区逻辑投影；恢复点、撤回与导出共用同一采集入口。
pub(super) fn capture_workspace_snapshot(
    store: &mut WorkspaceDatabase,
    machine_key: &str,
) -> Result<super::workspace::WorkspaceBackup, String> {
    let parts = collect_workspace_parts(store, machine_key)?;
    capture_workspace(WorkspaceCapture {
        snapshot: &parts.snapshot,
        view_states: parts
            .view_states
            .into_iter()
            .map(|(view_key, state)| WorkspaceViewStateBackup { view_key, state })
            .collect(),
        sidebar: parts.sidebar,
        geometry: parts
            .window_geometry
            .map(|geometry| WorkspaceGeometryBackup {
                machine_key: machine_key.to_owned(),
                geometry,
            }),
        source_machine: machine_key,
    })
}

/// 应用单个条目：设置文件经统一 settings_store 合并写，其余为原子文件写。
///
/// 设置合并保留本机未知命名空间；大小与导出白名单已在归档校验时锁定。
fn write_backup_entry(target: &Path, entry: &BackupEntry) -> Result<(), String> {
    if entry.name == "settings.json" {
        let raw = slterm_settings::RawSettings::from_json_bytes(&entry.bytes);
        let updates = slterm_settings::keys::KEYS
            .iter()
            .filter(|def| def.exportable && !def.sensitive)
            .filter_map(|def| {
                raw.persisted_value(def.key)
                    .map(|value| (def.key, value.clone()))
            })
            .collect::<Vec<_>>();
        crate::settings_store::save_settings_blocking_at(target, &updates)
            .map_err(|error| format!("应用 {} 失败: {error}", entry.name))?;
    } else {
        crate::atomic_file::write(target, &entry.bytes)
            .map_err(|error| format!("应用 {} 失败: {error}", entry.name))?;
    }
    Ok(())
}

/// 启动维护期恢复器：Prepared 应用，Applying 中断回滚，其他交由人工处理。
pub(crate) struct BackupRestoreRecoverer {
    paths: AppPaths,
    /// 工作区恢复的 ViewState 完整注册表；由 application 组合点注入。
    registry: Arc<ViewStateRegistry>,
}

impl BackupRestoreRecoverer {
    pub(crate) fn new(paths: AppPaths, registry: Arc<ViewStateRegistry>) -> Self {
        Self { paths, registry }
    }

    /// 采集当前工作区逻辑投影，作为恢复点原值或比对材料。
    fn capture_current_workspace(&self, store: &mut WorkspaceDatabase) -> Result<Vec<u8>, String> {
        let payload = capture_workspace_snapshot(store, &crate::platform::machine::machine_key())?;
        serde_json::to_vec(&payload).map_err(|error| format!("工作区恢复点编码失败: {error}"))
    }

    /// 恢复后指纹：工作区取当前逻辑投影，文件类别读取真实目标文件。
    fn entry_after_fingerprint(
        &self,
        store: &mut WorkspaceDatabase,
        entry: &BackupEntry,
    ) -> Option<[u8; 32]> {
        if entry.category == BackupCategory::Workspace {
            return self
                .capture_current_workspace(store)
                .ok()
                .map(|bytes| Sha256::digest(bytes).into());
        }
        let path = restore_path(category_root(&self.paths, entry.category), &entry.name).ok()?;
        crate::platform::file_operations::read_regular_file_no_follow(&path)
            .ok()
            .map(|bytes| Sha256::digest(bytes).into())
    }

    /// 回滚工作区对象：恢复点原值经同一快照写通道写回。
    fn restore_workspace_originals(
        &self,
        store: &mut WorkspaceDatabase,
        originals: &[OriginalFile],
    ) -> Result<(), String> {
        let machine_key = crate::platform::machine::machine_key();
        for original in originals
            .iter()
            .filter(|original| original.target.category == BackupCategory::Workspace)
        {
            let Some(bytes) = original.bytes.as_deref() else {
                return Err("工作区恢复点缺少原值".to_owned());
            };
            let payload = decode_workspace(bytes)?;
            restore_workspace(store, &payload, &machine_key, &self.registry)?;
        }
        Ok(())
    }

    fn write_file_originals(&self, originals: &[OriginalFile]) -> Result<(), String> {
        let files = originals
            .iter()
            .filter(|original| original.target.category != BackupCategory::Workspace)
            .cloned()
            .collect::<Vec<_>>();
        write_originals(&self.paths, &files)
    }

    fn apply(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
    ) -> Result<(), String> {
        let staged_path = restore_path(self.paths.local_root(), &request.staged_path)?;
        let staged_bytes =
            crate::platform::file_operations::read_regular_file_no_follow(&staged_path)
                .map_err(|error| format!("读取暂存材料失败: {error}"))?;
        let fingerprint: [u8; 32] = Sha256::digest(&staged_bytes).into();
        if fingerprint != request.staged_fingerprint {
            return self.block(store, request, "暂存材料指纹不符");
        }
        let staged_plaintext = match crate::platform::dpapi::unprotect(&staged_bytes) {
            Ok(plaintext) => plaintext,
            Err(_) => return self.block(store, request, "暂存材料无法解密"),
        };
        let staged: StagedRestore = match serde_json::from_slice(&staged_plaintext) {
            Ok(staged) => staged,
            Err(_) => return self.block(store, request, "暂存材料内容无效"),
        };
        let mut categories = Vec::new();
        for entry in &staged.entries {
            if !categories.contains(&entry.category) {
                categories.push(entry.category);
            }
        }
        let archive = BackupArchive {
            manifest: BackupManifest {
                version: ARCHIVE_VERSION,
                categories,
            },
            entries: staged.entries,
        };
        if let Err(error) = super::validate_archive_with_registry(&archive, &self.registry) {
            return self.block(store, request, &error);
        }
        // 原现场必须在任何目标写入之前落定并加密保存；
        // 工作区对象以逻辑投影采样，文件类别读取目标现场。
        let mut originals = Vec::with_capacity(archive.entries.len());
        for entry in &archive.entries {
            if entry.category == BackupCategory::Workspace {
                let bytes = self.capture_current_workspace(store)?;
                originals.push(OriginalFile {
                    target: RestoreTarget {
                        category: entry.category,
                        name: WORKSPACE_ENTRY_NAME.to_owned(),
                    },
                    bytes: Some(Zeroizing::new(bytes)),
                    after: None,
                });
            } else {
                originals.push(read_original(&self.paths, entry)?);
            }
        }
        store
            .clear_recovery_points(&request.request_id)
            .map_err(|error| format!("清理恢复点登记失败: {error}"))?;
        write_point(
            &self.paths,
            &point_file_name(&request.request_id),
            &originals,
        )?;
        for original in &originals {
            store
                .record_recovery_point(&RecoveryPointRecord {
                    recovery_point_id: request.request_id.clone(),
                    object_key: object_key(&original.target),
                    status: RecoveryPointStatus::Prepared,
                    before_fingerprint: original
                        .bytes
                        .as_deref()
                        .map(|bytes| Sha256::digest(bytes).into()),
                    after_fingerprint: None,
                    dpapi_path: point_relative(&request.request_id),
                })
                .map_err(|error| format!("登记恢复点失败: {error}"))?;
        }
        store
            .transition_maintenance_request(
                &request.request_id,
                MaintenanceRequestStatus::Prepared,
                MaintenanceRequestStatus::Applying,
            )
            .map_err(|error| format!("推进维护请求失败: {error}"))?;

        for entry in &archive.entries {
            #[cfg(test)]
            if MAINTENANCE_APPLY_FAILPOINT
                .lock()
                .expect("应用故障点锁")
                .as_deref()
                == Some(entry.name.as_str())
            {
                return self.roll_back_after_failure(
                    store,
                    request,
                    &originals,
                    "应用故障注入".to_owned(),
                );
            }
            if entry.category == BackupCategory::Workspace {
                match decode_workspace(&entry.bytes).and_then(|payload| {
                    restore_workspace(
                        store,
                        &payload,
                        &crate::platform::machine::machine_key(),
                        &self.registry,
                    )
                }) {
                    Ok(()) => audit_backup(
                        "backup_restore_apply",
                        Path::new(&entry.name),
                        crate::audit::AuditResult::Ok,
                    ),
                    Err(error) => {
                        audit_backup(
                            "backup_restore_apply",
                            Path::new(&entry.name),
                            crate::audit::AuditResult::Error,
                        );
                        return self.roll_back_after_failure(store, request, &originals, error);
                    }
                }
                continue;
            }
            let target = restore_path(category_root(&self.paths, entry.category), &entry.name)?;
            match write_backup_entry(&target, entry) {
                Ok(()) => audit_backup(
                    "backup_restore_apply",
                    &target,
                    crate::audit::AuditResult::Ok,
                ),
                Err(error) => {
                    audit_backup(
                        "backup_restore_apply",
                        &target,
                        crate::audit::AuditResult::Error,
                    );
                    return self.roll_back_after_failure(store, request, &originals, error);
                }
            }
        }

        // 逐项回填恢复后指纹并标记可撤回；失败回到全量回滚。
        for entry in &archive.entries {
            let target = RestoreTarget {
                category: entry.category,
                name: entry.name.clone(),
            };
            let after = self.entry_after_fingerprint(store, entry);
            if let Err(error) =
                store.mark_recovery_point_applied(&request.request_id, &object_key(&target), after)
            {
                return self.roll_back_after_failure(
                    store,
                    request,
                    &originals,
                    format!("回填恢复点指纹失败: {error}"),
                );
            }
        }

        // 应用成功才更换世代：旧 Journal／Operation 写从此失效。
        // 轮换与 `Applied` 必须原子提交，否则中间崩溃会让重启看到
        // 「请求 Applying + 当前世代已更换」而永久阻断。
        let staged = restore_path(self.paths.local_root(), &request.staged_path)?;
        let metadata = match store.metadata() {
            Ok(Some(metadata)) => metadata,
            Ok(None) => {
                audit_backup(
                    "backup_restore_commit",
                    &staged,
                    crate::audit::AuditResult::Error,
                );
                return self.roll_back_after_failure(
                    store,
                    request,
                    &originals,
                    "工作区运行元数据缺失".to_owned(),
                );
            }
            Err(error) => {
                audit_backup(
                    "backup_restore_commit",
                    &staged,
                    crate::audit::AuditResult::Error,
                );
                return self.roll_back_after_failure(
                    store,
                    request,
                    &originals,
                    format!("读取工作区运行事实失败: {error}"),
                );
            }
        };
        if let Err(error) = store.complete_maintenance_apply(
            &request.request_id,
            &metadata.run.run_id,
            &request.store_epoch,
            &uuid::Uuid::now_v7().to_string(),
        ) {
            audit_backup(
                "backup_restore_commit",
                &staged,
                crate::audit::AuditResult::Error,
            );
            return self.roll_back_after_failure(
                store,
                request,
                &originals,
                format!("完成维护应用失败: {error}"),
            );
        }
        audit_backup(
            "backup_restore_commit",
            &staged,
            crate::audit::AuditResult::Ok,
        );
        match self.cleanup(store, request, true) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = store.transition_maintenance_request(
                    &request.request_id,
                    MaintenanceRequestStatus::Applied,
                    MaintenanceRequestStatus::CleanupPendingApplied,
                );
                Err(error)
            }
        }
    }

    /// 应用中途失败：全回滚；回滚失败保留恢复点材料并转入人工处理。
    fn roll_back_after_failure(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
        originals: &[OriginalFile],
        failure: String,
    ) -> Result<(), String> {
        match self
            .restore_workspace_originals(store, originals)
            .and_then(|()| self.write_file_originals(originals))
        {
            Ok(()) => {
                store
                    .transition_maintenance_request(
                        &request.request_id,
                        MaintenanceRequestStatus::Applying,
                        MaintenanceRequestStatus::RolledBack,
                    )
                    .map_err(|error| format!("{failure}; 标记回滚失败: {error}"))?;
                match self.cleanup(store, request, false) {
                    Ok(()) => Err(failure),
                    Err(cleanup) => {
                        let _ = store.transition_maintenance_request(
                            &request.request_id,
                            MaintenanceRequestStatus::RolledBack,
                            MaintenanceRequestStatus::CleanupPendingRolledBack,
                        );
                        Err(format!("{failure}; 清理失败: {cleanup}"))
                    }
                }
            }
            Err(rollback) => {
                let _ = store.transition_maintenance_request(
                    &request.request_id,
                    MaintenanceRequestStatus::Applying,
                    MaintenanceRequestStatus::NeedsAttention,
                );
                Err(format!("{failure}; 回滚失败: {rollback}"))
            }
        }
    }

    /// 重启后的 Applying 请求：按恢复点全量回滚，不重放未知副作用。
    fn roll_back(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
    ) -> Result<(), String> {
        let rows = store
            .recovery_points(&request.request_id)
            .map_err(|error| format!("读取恢复点登记失败: {error}"))?;
        if rows.is_empty() {
            return self.block(store, request, "中断的应用缺少恢复点");
        }
        let expected_point = point_relative(&request.request_id);
        if rows.iter().any(|row| row.dpapi_path != expected_point) {
            return self.block(store, request, "恢复点登记指向外部位置");
        }
        let point = restore_path(self.paths.local_root(), &expected_point)?;
        let packet = match crate::platform::file_operations::read_regular_file_no_follow(&point) {
            Ok(packet) => packet,
            Err(_) => return self.block(store, request, "恢复点材料缺失或不可读"),
        };
        let originals = match decode_point(&packet) {
            Ok(originals) => originals,
            Err(_) => return self.block(store, request, "恢复点材料无法解密"),
        };
        let expected: BTreeSet<String> = rows.iter().map(|row| row.object_key.clone()).collect();
        let actual: BTreeSet<String> = originals
            .iter()
            .map(|original| object_key(&original.target))
            .collect();
        if expected != actual {
            return self.block(store, request, "恢复点集合与登记事实不一致");
        }
        if let Err(error) = self
            .restore_workspace_originals(store, &originals)
            .and_then(|()| self.write_file_originals(&originals))
        {
            return self.block(store, request, &format!("中断恢复回滚失败: {error}"));
        }
        store
            .transition_maintenance_request(
                &request.request_id,
                MaintenanceRequestStatus::Applying,
                MaintenanceRequestStatus::RolledBack,
            )
            .map_err(|error| format!("标记回滚失败: {error}"))?;
        match self.cleanup(store, request, false) {
            Ok(()) => Ok(()),
            Err(cleanup) => {
                let _ = store.transition_maintenance_request(
                    &request.request_id,
                    MaintenanceRequestStatus::RolledBack,
                    MaintenanceRequestStatus::CleanupPendingRolledBack,
                );
                Err(cleanup)
            }
        }
    }

    /// 清理待重试：材料清理成功后才恢复对应终态；失败保持待重试状态。
    fn retry_cleanup(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
        keep_point: bool,
        terminal: MaintenanceRequestStatus,
    ) -> Result<(), String> {
        self.cleanup(store, request, keep_point)?;
        store
            .transition_maintenance_request(&request.request_id, request.status, terminal)
            .map_err(|error| format!("标记清理完成终态失败: {error}"))?;
        Ok(())
    }

    /// 不可安全推进的请求显式标记人工处理；材料保留供诊断。
    fn block(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
        detail: &str,
    ) -> Result<(), String> {
        let _ = store.transition_maintenance_request(
            &request.request_id,
            request.status,
            MaintenanceRequestStatus::NeedsAttention,
        );
        Err(detail.to_owned())
    }

    /// 清理暂存材料；`keep_point` 时保留可撤回的恢复点行与密文。
    fn cleanup(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
        keep_point: bool,
    ) -> Result<(), String> {
        // 先删材料再清登记：删文件失败时登记仍在，留下可判定的阻断事实；
        // 反过来会在清理失败后丢失材料身份。
        let staged = restore_path(self.paths.local_root(), &request.staged_path)?;
        let result = (|| -> Result<(), String> {
            if !keep_point {
                remove_file(&restore_path(
                    self.paths.local_root(),
                    &point_relative(&request.request_id),
                )?)?;
            }
            remove_file(&staged)?;
            if let Some(parent) = staged.parent() {
                match fs::remove_dir(parent) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(format!("清理暂存目录失败: {error}")),
                }
            }
            if !keep_point {
                store
                    .clear_recovery_points(&request.request_id)
                    .map_err(|error| format!("清理恢复点登记失败: {error}"))?;
            }
            Ok(())
        })();
        audit_backup(
            "backup_restore_cleanup",
            &staged,
            if result.is_ok() {
                crate::audit::AuditResult::Ok
            } else {
                crate::audit::AuditResult::Error
            },
        );
        result
    }
}

impl MaintenanceRequestRecoverer for BackupRestoreRecoverer {
    fn recover(
        &self,
        store: &mut WorkspaceDatabase,
        request: &MaintenanceRequest,
    ) -> Result<(), MaintenanceRequestError> {
        let outcome = match request.status {
            MaintenanceRequestStatus::Prepared => self.apply(store, request),
            MaintenanceRequestStatus::Applying => self.roll_back(store, request),
            MaintenanceRequestStatus::CleanupPendingApplied => {
                self.retry_cleanup(store, request, true, MaintenanceRequestStatus::Applied)
            }
            MaintenanceRequestStatus::CleanupPendingRolledBack => {
                self.retry_cleanup(store, request, false, MaintenanceRequestStatus::RolledBack)
            }
            MaintenanceRequestStatus::NeedsAttention => Err("维护请求需要人工处理".to_owned()),
            MaintenanceRequestStatus::Applied | MaintenanceRequestStatus::RolledBack => Ok(()),
        };
        outcome.map_err(MaintenanceRequestError::new)
    }
}

#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod maintenance_restore_tests;
