use std::fs;

use sha2::{Digest as _, Sha256};
use slterm_path::AppPaths;
use tempfile::TempDir;

use super::super::recovery::{OriginalFile, RestoreTarget, write_point};
use super::super::{BackupArchive, BackupCategory, BackupEntry, BackupManifest, BackupSelection};
use super::{BACKUP_RESTORE_KIND, BackupRestoreRecoverer, stage_restore, write_backup_entry};
use crate::persistence::journal::{JournalError, JournalRegistration, JournalStepRegistration};
use crate::persistence::maintenance_request::{
    MaintenanceRequestStatus, RecoveryPointRecord, RecoveryPointStatus,
};
use crate::persistence::metadata::RunMarker;
use crate::persistence::startup::{
    JournalRecovererRegistry, MaintenanceError, MaintenanceOutcome, MaintenanceRequestRecoverer,
    MaintenanceRequestRecovererRegistry, MaintenanceRunner,
};
use crate::persistence::workspace::WorkspaceDatabase;
use slterm_workspace::ViewStateRegistry;
use std::sync::Arc;

const EPOCH: &str = "epoch-1";
const OLD_SETTINGS: &[u8] = br#"{"appearance":{"theme":"Linear"}}"#;
const NEW_SETTINGS: &[u8] = br#"{"appearance":{"theme":"Nord"}}"#;

fn fixture(temp: &TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

fn assert_current_user_only(path: &std::path::Path) {
    let dacl = crate::atomic_file::dacl_sddl(path).expect("读取 DACL");
    let (control, aces) = dacl.split_once('(').expect("SDDL 必须包含 ACE");
    assert!(matches!(control, "D:P" | "D:PAI"), "必须禁止继承: {dacl}");
    assert!(
        aces.starts_with("A;") && !aces.contains(")("),
        "唯一显式 ACE: {dacl}"
    );
}

fn begin_run(store: &mut WorkspaceDatabase) {
    store
        .begin_run(
            EPOCH,
            RunMarker {
                run_id: "run-1".into(),
                process_id: 1,
                process_created_at_ms: 1,
            },
        )
        .unwrap();
}

fn archive() -> BackupArchive {
    BackupArchive {
        manifest: BackupManifest {
            version: super::super::ARCHIVE_VERSION,
            categories: vec![BackupCategory::Settings],
        },
        entries: vec![BackupEntry {
            category: BackupCategory::Settings,
            name: "settings.json".into(),
            bytes: NEW_SETTINGS.to_vec().into(),
        }],
    }
}

fn selection() -> BackupSelection {
    BackupSelection::from_categories([BackupCategory::Settings])
}

fn maintenance(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
) -> Result<MaintenanceOutcome, MaintenanceError> {
    let registry = Arc::new(ViewStateRegistry::new(&[]).unwrap());
    let recoverer = BackupRestoreRecoverer::new(paths.clone(), registry.clone());
    let undo = crate::encrypted_backup::undo::BackupUndoRecoverer::new(paths.clone(), registry);
    let journals = JournalRecovererRegistry::default();
    let requests = MaintenanceRequestRecovererRegistry::from([
        (
            BACKUP_RESTORE_KIND,
            &recoverer as &dyn MaintenanceRequestRecoverer,
        ),
        (
            crate::encrypted_backup::undo::BACKUP_UNDO_KIND,
            &undo as &dyn MaintenanceRequestRecoverer,
        ),
    ]);
    let epoch = store.metadata().unwrap().unwrap().store_epoch;
    MaintenanceRunner::new(store, &epoch, &journals, &requests).run()
}

fn undo_request(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
    point_id: &str,
) -> crate::persistence::maintenance_request::MaintenanceRequest {
    use sha2::Digest as _;
    let packet = fs::read(paths.local_root().join(point_relative(point_id))).unwrap();
    let epoch = store.metadata().unwrap().unwrap().store_epoch;
    let request = crate::persistence::maintenance_request::MaintenanceRequest {
        request_id: uuid::Uuid::now_v7().to_string(),
        kind: crate::encrypted_backup::undo::BACKUP_UNDO_KIND.to_owned(),
        status: MaintenanceRequestStatus::Prepared,
        staged_fingerprint: Sha256::digest(&packet).into(),
        store_epoch: epoch,
        staged_path: point_relative(point_id),
    };
    store.register_maintenance_request(&request).unwrap();
    request
}

fn applied_restore(
    temp: &TempDir,
) -> (
    AppPaths,
    WorkspaceDatabase,
    crate::persistence::maintenance_request::MaintenanceRequest,
) {
    let (paths, mut store) = setup(temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    (paths, store, request)
}

fn named_snapshot(name: &str) -> slterm_workspace::ProjectSnapshot {
    use std::str::FromStr as _;
    let project_id =
        slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = slterm_workspace::ProjectRegistry::new();
    registry
        .add_project(
            project_id,
            slterm_path::CanonicalPath::new("D:/work/a").unwrap(),
        )
        .unwrap();
    registry.rename_project(project_id, name).unwrap();
    slterm_workspace::ProjectSnapshot::restore(registry, Vec::new()).unwrap()
}

fn workspace_archive(store: &mut WorkspaceDatabase) -> BackupArchive {
    use crate::encrypted_backup::workspace::{
        WORKSPACE_ENTRY_NAME, WorkspaceCapture, WorkspaceGeometryBackup, WorkspaceViewStateBackup,
        capture_workspace,
    };
    let machine_key = crate::platform::machine::machine_key();
    let parts =
        crate::persistence::workspace_writer::collect_workspace_parts(store, &machine_key).unwrap();
    let payload = capture_workspace(WorkspaceCapture {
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
                machine_key: machine_key.clone(),
                geometry,
            }),
        source_machine: &machine_key,
    })
    .unwrap();
    BackupArchive {
        manifest: BackupManifest {
            version: super::super::ARCHIVE_VERSION,
            categories: vec![BackupCategory::Workspace],
        },
        entries: vec![BackupEntry {
            category: BackupCategory::Workspace,
            name: WORKSPACE_ENTRY_NAME.to_owned(),
            bytes: serde_json::to_vec(&payload).unwrap().into(),
        }],
    }
}

fn workspace_selection() -> BackupSelection {
    BackupSelection::from_categories([BackupCategory::Workspace])
}

fn setup(temp: &TempDir) -> (AppPaths, WorkspaceDatabase) {
    let paths = fixture(temp);
    fs::create_dir_all(paths.config_root()).unwrap();
    fs::create_dir_all(paths.local_root()).unwrap();
    fs::write(paths.settings_path(), OLD_SETTINGS).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    begin_run(&mut store);
    (paths, store)
}

fn point_relative(request_id: &str) -> String {
    format!("backup-recovery/{request_id}.slterm-recovery")
}

fn seed_interrupted_apply(
    store: &mut WorkspaceDatabase,
    paths: &AppPaths,
    request_id: &str,
    originals: &[OriginalFile],
) {
    write_point(paths, &format!("{request_id}.slterm-recovery"), originals).unwrap();
    for original in originals {
        store
            .record_recovery_point(&RecoveryPointRecord {
                recovery_point_id: request_id.to_owned(),
                object_key: super::object_key(&original.target),
                status: crate::persistence::maintenance_request::RecoveryPointStatus::Prepared,
                before_fingerprint: None,
                after_fingerprint: None,
                dpapi_path: point_relative(request_id),
            })
            .unwrap();
    }
    store
        .transition_maintenance_request(
            request_id,
            MaintenanceRequestStatus::Prepared,
            MaintenanceRequestStatus::Applying,
        )
        .unwrap();
}

/// 恢复设置时退休键被丢弃，只写当前登记字段。
#[test]
fn settings_restore_drops_retired_keys() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("settings.json");
    let entry = BackupEntry {
        category: BackupCategory::Settings,
        name: "settings.json".into(),
        bytes: br#"{"appearance":{"ui_font_size":18,"font_size":16},"interaction":{"ctrl_wheel_font_zoom":false}}"#
            .to_vec()
            .into(),
    };
    write_backup_entry(&target, &entry).unwrap();
    let raw = slterm_settings::RawSettings::from_json_bytes(&fs::read(&target).unwrap());
    assert_eq!(raw.f32("font_size"), Some(16.0));
    assert_eq!(raw.value("ui_font_size"), None, "退休键不得写回");
    assert_eq!(raw.value("ctrl_wheel_font_zoom"), None, "退休键不得写回");
}

#[test]
fn staged_restore_is_applied_at_startup_and_rotates_store_epoch() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    assert_eq!(request.status, MaintenanceRequestStatus::Prepared);
    assert!(paths.local_root().join(&request.staged_path).is_file());

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let restored =
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap());
    assert_eq!(restored.value("theme"), Some("Nord"));
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
    let points = store.recovery_points(&request.request_id).unwrap();
    assert_eq!(points.len(), 1, "恢复点必须保留为可撤回材料");
    assert!(points.iter().all(|point| {
        point.status == RecoveryPointStatus::Applied && point.after_fingerprint.is_some()
    }));
    assert_ne!(store.metadata().unwrap().unwrap().store_epoch, EPOCH);
    assert!(!paths.local_root().join(&request.staged_path).exists());
    assert!(
        paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists(),
        "DPAPI 恢复点跨重启保留"
    );

    // 应用成功后旧代次写全部失效：Journal 登记必须使用新世代。
    let stale = JournalRegistration {
        journal_id: "journal-stale".into(),
        kind: "test.stale".into(),
        store_epoch: EPOCH.into(),
        before_fingerprint: Some([1; 32]),
        steps: vec![JournalStepRegistration {
            step_key: "step-a".into(),
            kind: "replace".into(),
            target: serde_json::json!({"version": 1}),
            authorization_generation: 1,
            before_fingerprint: Some([2; 32]),
        }],
    };
    assert!(matches!(
        store.register_journal(stale),
        Err(JournalError::StoreEpochConflict)
    ));
}

/// 设置恢复经 settings_store 合并：覆盖导出字段，同时保留本机未知命名空间。
#[test]
fn settings_restore_merges_exported_values_and_preserves_local_fields() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    fs::write(
        paths.settings_path(),
        br#"{"appearance":{"theme":"Linear","font_family":"LocalFont"},"handmade":{"note":"keep"}}"#,
    )
    .unwrap();
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let restored = fs::read_to_string(paths.settings_path()).unwrap();
    assert!(restored.contains("Nord"), "导出字段必须覆盖: {restored}");
    assert!(
        restored.contains("LocalFont"),
        "未入包的已登记字段保持本机值: {restored}"
    );
    assert!(
        restored.contains("handmade") && restored.contains("keep"),
        "未知命名空间必须原位保留: {restored}"
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
}

/// 设置条目超过设置写通道 1 MiB 上限时整单拒绝。
#[test]
fn oversized_settings_entry_is_rejected_before_staging() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let mut oversized = archive();
    let padding = "x".repeat(slterm_settings::MAX_PERSIST_BYTES);
    oversized.entries[0].bytes = format!(r#"{{"appearance":{{"font_family":"{padding}"}}}}"#)
        .into_bytes()
        .into();
    assert!(stage_restore(&mut store, &paths, &oversized, selection()).is_err());
    assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
}

/// 暂存、应用、提交与清理都产生 audit 事件；事件不含内容或凭据。
#[test]
fn backup_restore_emits_audit_events_for_each_security_write() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let captured = crate::audit::test_support::capture_events();
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let text = captured.text();
    for operation in [
        "backup_restore_stage",
        "backup_restore_apply",
        "backup_restore_commit",
        "backup_restore_cleanup",
        "backup_recovery_point",
    ] {
        assert!(
            text.contains(&format!("operation={operation}"))
                || text.contains(&format!("operation=\"{operation}\"")),
            "缺少审计事件 {operation}: {text}"
        );
    }
    assert!(
        text.contains("target=audit") || text.contains("audit"),
        "{text}"
    );
    for line in text.lines().filter(|line| line.contains("operation=")) {
        assert!(line.contains("path="), "审计事件缺少 path: {line}");
        assert!(
            !line.contains("path=None") && !line.contains("path=null"),
            "安全写审计不得缺少路径: {line}"
        );
        assert!(line.contains("source="), "审计事件缺少 source: {line}");
        assert!(line.contains("result="), "审计事件缺少 result: {line}");
    }
    assert!(!text.contains("Nord"), "审计不得携带设置内容: {text}");
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
}

/// 撤销 owner 只允许未开始的 Prepared 请求。
#[test]
fn discard_prepared_request_never_removes_started_material() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let first = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    store
        .discard_prepared_maintenance_request(&first.request_id)
        .unwrap();
    assert!(
        store
            .maintenance_request(&first.request_id)
            .unwrap()
            .is_none(),
        "Prepared 请求可撤销"
    );

    let second = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    store
        .transition_maintenance_request(
            &second.request_id,
            MaintenanceRequestStatus::Prepared,
            MaintenanceRequestStatus::Applying,
        )
        .unwrap();
    assert!(
        store
            .discard_prepared_maintenance_request(&second.request_id)
            .is_err(),
        "已开始应用的事实不得删除"
    );
    assert!(
        store
            .maintenance_request(&second.request_id)
            .unwrap()
            .is_some()
    );
}

/// 暂存件以 DPAPI 保护，不得在磁盘上泄露解密条目。
#[test]
fn staged_restore_is_dpapi_protected_and_carries_no_plaintext() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let mut candidate = archive();
    candidate.entries[0].bytes =
        br#"{"appearance":{"font_family":"SecretMarker"}}"#.to_vec().into();
    let request = stage_restore(&mut store, &paths, &candidate, selection()).unwrap();
    let staged_path = paths.local_root().join(&request.staged_path);
    assert_current_user_only(&staged_path);
    assert_current_user_only(staged_path.parent().unwrap());
    assert_current_user_only(&paths.local_root().join("maintenance"));
    let staged = fs::read(&staged_path).unwrap();
    assert!(
        !staged
            .windows("SecretMarker".len())
            .any(|window| window == b"SecretMarker"),
        "暂存件不得以明文携带条目"
    );
    let plaintext = crate::platform::dpapi::unprotect(&staged).expect("暂存件可由当前用户解密");
    let decoded: super::StagedRestore = serde_json::from_slice(&plaintext).unwrap();
    assert!(
        decoded.entries[0]
            .bytes
            .windows("SecretMarker".len())
            .any(|window| window == b"SecretMarker"),
        "DPAPI 明文应还原原始条目"
    );
    assert_eq!(
        request.staged_fingerprint,
        <[u8; 32]>::from(Sha256::digest(&staged)),
        "指纹绑定 DPAPI 密文"
    );
}

/// 世代轮换与 Applied 在同一事务提交；错误旧世代不得留下半提交事实。
#[test]
fn apply_completion_rotates_and_transitions_atomically() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    store
        .transition_maintenance_request(
            &request.request_id,
            MaintenanceRequestStatus::Prepared,
            MaintenanceRequestStatus::Applying,
        )
        .unwrap();
    let before = store.metadata().unwrap().unwrap();
    assert!(
        store
            .complete_maintenance_apply(
                &request.request_id,
                &before.run.run_id,
                "wrong-epoch",
                "epoch-after",
            )
            .is_err(),
        "旧世代不符必须拒绝"
    );
    let unchanged = store.metadata().unwrap().unwrap();
    assert_eq!(
        unchanged.store_epoch, before.store_epoch,
        "失败不得轮换世代"
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applying,
        "失败不得推进终态"
    );

    store
        .complete_maintenance_apply(
            &request.request_id,
            &before.run.run_id,
            &request.store_epoch,
            "epoch-after",
        )
        .expect("原子提交应用完成");
    assert_eq!(
        store.metadata().unwrap().unwrap().store_epoch,
        "epoch-after"
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
}

#[test]
fn interrupted_apply_is_rolled_back_on_restart() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let originals = vec![OriginalFile {
        target: RestoreTarget {
            category: BackupCategory::Settings,
            name: "settings.json".into(),
        },
        bytes: Some(OLD_SETTINGS.to_vec().into()),
        after: None,
    }];
    seed_interrupted_apply(&mut store, &paths, &request.request_id, &originals);
    // 中断现场：第一项已写为新内容。
    fs::write(paths.settings_path(), NEW_SETTINGS).unwrap();

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
    assert!(
        store
            .recovery_points(&request.request_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
    assert!(!paths.local_root().join(&request.staged_path).exists());
    assert_eq!(store.metadata().unwrap().unwrap().store_epoch, EPOCH);
}

#[test]
fn apply_failure_rolls_back_in_process() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();

    *super::MAINTENANCE_APPLY_FAILPOINT.lock().unwrap() = Some("settings.json".into());
    let result = maintenance(&mut store, &paths);
    *super::MAINTENANCE_APPLY_FAILPOINT.lock().unwrap() = None;

    assert!(matches!(result, Err(MaintenanceError::Request(_))));
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
    assert!(
        store
            .recovery_points(&request.request_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
    assert!(!paths.local_root().join(&request.staged_path).exists());
}

/// 恢复后指纹回写失败：已写入目标必须全量回滚，不留下半应用状态。
#[test]
fn fingerprint_writeback_failure_rolls_back_all_writes() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();

    // 用真实 SQLite 触发器注入回填失败，覆盖恢复点状态写入这一提交边界。
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_recovery_point_backfill \
             BEFORE UPDATE ON recovery_points \
             BEGIN SELECT RAISE(ABORT, 'injected backfill failure'); END;",
        )
        .unwrap();
    drop(connection);

    let error = match maintenance(&mut store, &paths) {
        Err(MaintenanceError::Request(error)) => error,
        other => panic!("指纹回填失败必须作为维护错误上抛: {other:?}"),
    };
    assert!(
        error.detail().contains("回填恢复点指纹失败"),
        "必须命中指纹回填分支: {}",
        error.detail()
    );
    assert_eq!(
        fs::read(paths.settings_path()).unwrap(),
        OLD_SETTINGS,
        "已应用的设置必须回滚"
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
    assert!(
        store
            .recovery_points(&request.request_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
    assert!(!paths.local_root().join(&request.staged_path).exists());
    assert_eq!(store.metadata().unwrap().unwrap().store_epoch, EPOCH);
}

#[test]
fn stage_restore_rejects_unsanitized_or_empty_material_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);

    let mut unsanitized = archive();
    unsanitized.entries[0].bytes = br#"{"api_key":"sk-test"}"#.to_vec().into();
    assert!(stage_restore(&mut store, &paths, &unsanitized, selection()).is_err());
    assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
    assert!(!paths.local_root().join("maintenance").exists());

    assert!(
        stage_restore(
            &mut store,
            &paths,
            &archive(),
            BackupSelection::from_categories([])
        )
        .is_err()
    );
    assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
}

#[test]
fn tampered_staged_material_blocks_and_marks_needs_attention() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let staged = paths.local_root().join(&request.staged_path);
    let mut bytes = fs::read(&staged).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(&staged, bytes).unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    assert!(staged.exists(), "待人工处理的材料必须保留");
}

#[test]
fn interrupted_apply_without_recovery_point_blocks() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    store
        .transition_maintenance_request(
            &request.request_id,
            MaintenanceRequestStatus::Prepared,
            MaintenanceRequestStatus::Applying,
        )
        .unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
}

#[test]
fn maintenance_restore_leaves_credentials_and_unlisted_files_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let credentials = paths.config_root().join("credentials-guard.json");
    let sessions = paths.local_root().join("sessions.db");
    fs::write(&credentials, b"placeholder").unwrap();
    fs::write(&sessions, b"placeholder").unwrap();
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert_eq!(fs::read(&credentials).unwrap(), b"placeholder");
    assert_eq!(fs::read(&sessions).unwrap(), b"placeholder");
    assert!(
        !fs::read_to_string(paths.settings_path())
            .unwrap()
            .contains("api_key")
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
}
/// 工作区类别经维护期写入同一快照通道，失败回滚恢复原投影。
#[test]
fn staged_workspace_restore_replaces_projects_sidebar_and_geometry() {
    let source_temp = tempfile::tempdir().unwrap();
    let (source_paths, mut source) = setup(&source_temp);
    source
        .save_project_snapshot(&named_snapshot("from-backup"))
        .unwrap();
    let mut sidebar = slterm_sidebar::SidebarState::default();
    sidebar.set_width(333);
    source.save_sidebar_state(&sidebar).unwrap();
    source
        .save_window_geometry(
            &crate::platform::machine::machine_key(),
            &crate::windowing::geometry::WindowGeometry {
                x: 41.0,
                y: 42.0,
                width: 900.0,
                height: 640.0,
                maximized: false,
                display: None,
            },
        )
        .unwrap();
    let archive = workspace_archive(&mut source);

    let target_temp = tempfile::tempdir().unwrap();
    let (target_paths, mut target) = setup(&target_temp);
    target
        .save_project_snapshot(&named_snapshot("local-old"))
        .unwrap();
    let request =
        stage_restore(&mut target, &target_paths, &archive, workspace_selection()).unwrap();
    assert_eq!(request.status, MaintenanceRequestStatus::Prepared);

    let outcome = maintenance(&mut target, &target_paths).unwrap();
    assert_eq!(outcome, MaintenanceOutcome::Ready);
    let restored = target.load_project_snapshot().unwrap();
    assert_eq!(
        restored.registry().projects()[0].display_name(),
        "from-backup"
    );
    assert_eq!(target.sidebar_state().unwrap().unwrap().state.width(), 333);
    let geometry = target
        .window_geometry(&crate::platform::machine::machine_key())
        .unwrap()
        .expect("同机几何随工作区恢复");
    assert_eq!(geometry.x, 41.0);
    assert_eq!(
        target
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
    let _ = source_paths;
}
/// 撤回：指纹匹配项回到恢复前状态，完整成功后清理恢复点材料。
#[test]
fn staged_undo_restores_originals_and_removes_recovery_point() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );

    let captured = crate::audit::test_support::capture_events();
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let text = captured.text();
    let undo_lines = text
        .lines()
        .filter(|line| {
            line.contains("operation=\"backup_restore_undo\"")
                || line.contains("operation=backup_restore_undo")
        })
        .collect::<Vec<_>>();
    assert!(!undo_lines.is_empty(), "撤回必须产生审计事件: {text}");
    for line in undo_lines {
        assert!(
            line.contains("path=") && !line.contains("path=None"),
            "{line}"
        );
        assert!(
            line.contains("source=") && line.contains("result="),
            "{line}"
        );
    }
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Linear"),
        "撤回必须回到恢复前设置"
    );
    assert!(
        store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty(),
        "完整撤回后恢复点行必须清理"
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&restore_request.request_id))
            .exists()
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

/// 撤回遇到指纹变化：保留当前内容与恢复点，供再次撤回或诊断。
#[test]
fn staged_undo_keeps_conflicting_target_and_recovery_point() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    fs::write(paths.settings_path(), OLD_SETTINGS).unwrap();
    let captured = crate::audit::test_support::capture_events();
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let text = captured.text();
    let undo_lines = text
        .lines()
        .filter(|line| {
            line.contains("operation=\"backup_restore_undo\"")
                || line.contains("operation=backup_restore_undo")
        })
        .collect::<Vec<_>>();
    assert!(!undo_lines.is_empty(), "撤回必须产生审计事件: {text}");
    for line in undo_lines {
        assert!(
            line.contains("path=") && !line.contains("path=None"),
            "{line}"
        );
        assert!(
            line.contains("source=") && line.contains("result="),
            "{line}"
        );
    }
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Linear"),
        "冲突目标保留当前内容"
    );
    let points = store.recovery_points(&restore_request.request_id).unwrap();
    assert!(!points.is_empty(), "冲突时恢复点必须保留");
    assert!(
        paths
            .local_root()
            .join(point_relative(&restore_request.request_id))
            .exists()
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

fn create_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            link.to_str().unwrap(),
            target.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "Windows 必须能创建临时目录 junction");
}

/// 应用目标最终分量为 junction 时整单拒绝且不跟随写入。
#[test]
fn apply_rejects_reparsed_final_target_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("settings.json"), b"outside").unwrap();
    fs::remove_file(paths.settings_path()).unwrap();
    create_junction(&paths.settings_path(), &outside);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(outside.join("settings.json")).unwrap(), b"outside");
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Prepared
    );
}

/// 中断应用回滚遇到最终 junction：阻断为人工处理，不写穿外部目标。
#[test]
fn rollback_rejects_reparsed_final_target_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let originals = vec![OriginalFile {
        target: RestoreTarget {
            category: BackupCategory::Settings,
            name: "settings.json".into(),
        },
        bytes: Some(OLD_SETTINGS.to_vec().into()),
        after: None,
    }];
    seed_interrupted_apply(&mut store, &paths, &request.request_id, &originals);
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("settings.json"), b"outside").unwrap();
    fs::remove_file(paths.settings_path()).unwrap();
    create_junction(&paths.settings_path(), &outside);

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(outside.join("settings.json")).unwrap(), b"outside");
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    assert!(
        paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
}

/// 撤回目标的最终分量为 junction：判冲突保点，不沿链接改写外部文件。
#[test]
fn undo_rejects_reparsed_final_target_without_following() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("settings.json"), NEW_SETTINGS).unwrap();
    fs::remove_file(paths.settings_path()).unwrap();
    create_junction(&paths.settings_path(), &outside);
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert_eq!(
        fs::read(outside.join("settings.json")).unwrap(),
        NEW_SETTINGS
    );
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty(),
        "链接冲突必须保留恢复点"
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

/// 暂存父目录为 junction 时拒绝，不沿链接创建暂存材料。
#[test]
fn stage_restore_rejects_reparsed_parent_chain() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    create_junction(&paths.local_root().join("maintenance"), &outside);

    assert!(stage_restore(&mut store, &paths, &archive(), selection()).is_err());
    assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

/// 撤回逐项写入失败：失败项保留当前内容，恢复点材料保留供重试。
#[test]
fn undo_partial_failure_keeps_failed_target_and_recovery_point() {
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let mut combined = archive();
    combined.manifest.categories.push(BackupCategory::Workspace);
    combined
        .entries
        .extend(workspace_archive(&mut store).entries);
    let restore_request =
        stage_restore(&mut store, &paths, &combined, BackupSelection::default()).unwrap();
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );
    let settings_before_undo = fs::read(paths.settings_path()).unwrap();
    // 真实句柄拒绝删除共享：读取指纹仍可进行，替换设置目标必然失败。
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(paths.settings_path())
        .unwrap();

    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    let outcome = maintenance(&mut store, &paths);
    drop(locked);

    assert_eq!(outcome.unwrap(), MaintenanceOutcome::Ready);
    assert_eq!(
        fs::read(paths.settings_path()).unwrap(),
        settings_before_undo,
        "失败项保留当前内容"
    );
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty(),
        "逐项失败必须保留恢复点"
    );
    assert!(
        paths
            .local_root()
            .join(point_relative(&restore_request.request_id))
            .exists()
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

/// 无效工作区 ViewState 与非法侧栏在暂存前被完整校验拒绝，零落盘。
#[test]
fn archive_validation_rejects_invalid_workspace_before_staging_or_apply() {
    use std::str::FromStr as _;

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let workspace_entry = workspace_archive(&mut store).entries.remove(0);
    let base_payload = super::super::workspace::decode_workspace(&workspace_entry.bytes).unwrap();

    let mut invalid_view = base_payload.clone();
    let project_id =
        slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let terminal_id =
        slterm_workspace::TerminalId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a").unwrap();
    let key = slterm_workspace::ViewKey::Terminal {
        project_id,
        terminal_id,
    };
    invalid_view
        .view_states
        .push(super::super::workspace::WorkspaceViewStateBackup {
            view_key: key.to_canonical_json().unwrap(),
            state: r#"{"version":1}"#.to_owned(),
        });
    let mut combined = archive();
    combined.manifest.categories.push(BackupCategory::Workspace);
    combined.entries.push(BackupEntry {
        category: BackupCategory::Workspace,
        name: workspace_entry.name.clone(),
        bytes: serde_json::to_vec(&invalid_view).unwrap().into(),
    });
    assert!(stage_restore(&mut store, &paths, &combined, BackupSelection::default()).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
    assert!(!paths.local_root().join("maintenance").exists());

    let mut invalid_sidebar = base_payload;
    invalid_sidebar.sidebar = Some("{ not canonical sidebar".to_owned());
    combined.entries[1] = BackupEntry {
        category: BackupCategory::Workspace,
        name: workspace_entry.name.clone(),
        bytes: serde_json::to_vec(&invalid_sidebar).unwrap().into(),
    };
    assert!(stage_restore(&mut store, &paths, &combined, BackupSelection::default()).is_err());

    // 绕过暂存直接构造已登记维护请求：apply 亦在写任何目标前拒绝。
    let request_id = uuid::Uuid::now_v7().to_string();
    let relative = format!("maintenance/{request_id}/staged.restore");
    let staged_path = paths.local_root().join(&relative);
    fs::create_dir_all(staged_path.parent().unwrap()).unwrap();
    let plaintext = serde_json::to_vec(&super::StagedRestore {
        entries: combined.entries,
    })
    .unwrap();
    let payload = crate::platform::dpapi::protect(&plaintext).unwrap();
    fs::write(&staged_path, &payload).unwrap();
    let epoch = store.metadata().unwrap().unwrap().store_epoch;
    let request = crate::persistence::maintenance_request::MaintenanceRequest {
        request_id: request_id.clone(),
        kind: BACKUP_RESTORE_KIND.to_owned(),
        status: MaintenanceRequestStatus::Prepared,
        staged_fingerprint: Sha256::digest(&payload).into(),
        store_epoch: epoch,
        staged_path: relative,
    };
    store.register_maintenance_request(&request).unwrap();
    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert!(
        store
            .load_project_snapshot()
            .unwrap()
            .registry()
            .projects()
            .is_empty()
    );
    assert_eq!(
        store
            .maintenance_request(&request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
}

/// 撤回请求登记后恢复点密文被重写：指纹不符阻断且零改写。
#[test]
fn undo_rejects_rewritten_ciphertext_after_request_registered() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    let tampered = vec![OriginalFile {
        target: RestoreTarget {
            category: BackupCategory::Settings,
            name: "settings.json".into(),
        },
        bytes: Some(OLD_SETTINGS.to_vec().into()),
        after: None,
    }];
    write_point(
        &paths,
        &format!("{}.slterm-recovery", restore_request.request_id),
        &tampered,
    )
    .unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty()
    );
}

/// 撤回材料路径与恢复点登记路径不一致：拒绝从旁路读取。
#[test]
fn undo_rejects_staged_path_or_row_dpapi_path_mismatch() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let point_id = restore_request.request_id.clone();
    let packet = fs::read(paths.local_root().join(point_relative(&point_id))).unwrap();
    let other_relative = format!("other/{point_id}.slterm-recovery");
    let other_path = paths.local_root().join(&other_relative);
    fs::create_dir_all(other_path.parent().unwrap()).unwrap();
    fs::write(&other_path, &packet).unwrap();
    let epoch = store.metadata().unwrap().unwrap().store_epoch;
    let request = crate::persistence::maintenance_request::MaintenanceRequest {
        request_id: uuid::Uuid::now_v7().to_string(),
        kind: crate::encrypted_backup::undo::BACKUP_UNDO_KIND.to_owned(),
        status: MaintenanceRequestStatus::Prepared,
        staged_fingerprint: Sha256::digest(&packet).into(),
        store_epoch: epoch,
        staged_path: other_relative,
    };
    store.register_maintenance_request(&request).unwrap();
    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    assert!(other_path.exists());

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute(
            "UPDATE recovery_points SET dpapi_path = ?1 WHERE recovery_point_id = ?2",
            rusqlite::params![
                format!("other/{}.slterm-recovery", restore_request.request_id),
                restore_request.request_id
            ],
        )
        .unwrap();
    drop(connection);
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
}

/// NeedsAttention 撤回请求即使材料恢复可读也不自动写盘。
#[test]
fn undo_needs_attention_never_replays_writes() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let point_path = paths
        .local_root()
        .join(point_relative(&restore_request.request_id));
    let packet = fs::read(&point_path).unwrap();
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    fs::remove_file(&point_path).unwrap();
    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    fs::write(&point_path, &packet).unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord"),
        "NeedsAttention 不得自动执行撤回写入"
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::NeedsAttention
    );
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty()
    );
}

/// 工作区撤回中段失败整体回滚，不留下旧项目+新侧栏半撤回状态。
#[test]
fn workspace_undo_failure_keeps_whole_previous_state() {
    let source_temp = tempfile::tempdir().unwrap();
    let (_source_paths, mut source) = setup(&source_temp);
    source
        .save_project_snapshot(&named_snapshot("from-backup"))
        .unwrap();
    let mut sidebar = slterm_sidebar::SidebarState::default();
    sidebar.set_width(333);
    source.save_sidebar_state(&sidebar).unwrap();
    let archive = workspace_archive(&mut source);

    let target_temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&target_temp);
    store
        .save_project_snapshot(&named_snapshot("local-old"))
        .unwrap();
    let restore_request =
        stage_restore(&mut store, &paths, &archive, workspace_selection()).unwrap();
    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    let before_snapshot = store.load_project_snapshot().unwrap();
    let before_sidebar = store.sidebar_state().unwrap().unwrap().state;
    assert_eq!(
        before_snapshot.registry().projects()[0].display_name(),
        "from-backup"
    );
    assert_eq!(before_sidebar.width(), 333);
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);

    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_sidebar_undo BEFORE UPDATE ON app_state \
             BEGIN SELECT RAISE(ABORT, 'injected sidebar failure'); END;",
        )
        .unwrap();
    drop(connection);

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert_eq!(
        store.load_project_snapshot().unwrap(),
        before_snapshot,
        "项目快照写入必须随事务整体回滚"
    );
    assert_eq!(
        store.sidebar_state().unwrap().unwrap().state,
        before_sidebar,
        "侧栏保持撤回前状态"
    );
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty(),
        "失败项保留恢复点材料"
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

/// 提交阶段失败立即全回滚并标记 RolledBack，不把新内容留在 Applying。
#[test]
fn commit_failure_rolls_back_targets_and_marks_rolled_back() {
    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER fail_commit BEFORE UPDATE ON workspace_meta \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    drop(connection);

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
    assert_eq!(store.metadata().unwrap().unwrap().store_epoch, EPOCH);
    assert!(
        store
            .recovery_points(&request.request_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
    assert!(!paths.local_root().join(&request.staged_path).exists());
}

/// 应用成功但暂存清理失败：保持待清理非终态，重启后重试并收敛。
#[test]
fn apply_cleanup_failure_retries_after_restart() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let staged = paths.local_root().join(&request.staged_path);
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&staged)
        .unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(
        slterm_settings::RawSettings::from_json_bytes(&fs::read(paths.settings_path()).unwrap())
            .value("theme"),
        Some("Nord")
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::CleanupPendingApplied
    );
    assert!(staged.exists());
    drop(locked);

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert!(!staged.exists());
    assert!(
        paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists(),
        "Applied 清理保留可撤回恢复点"
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::Applied
    );
}

/// 回滚后清理失败：保持待清理非终态，重启后清掉残留材料并置 RolledBack。
#[test]
fn rollback_cleanup_failure_retries_after_restart() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store) = setup(&temp);
    let request = stage_restore(&mut store, &paths, &archive(), selection()).unwrap();
    let staged = paths.local_root().join(&request.staged_path);
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&staged)
        .unwrap();
    *super::MAINTENANCE_APPLY_FAILPOINT.lock().unwrap() = Some("settings.json".into());
    let outcome = maintenance(&mut store, &paths);
    *super::MAINTENANCE_APPLY_FAILPOINT.lock().unwrap() = None;
    assert!(outcome.is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::CleanupPendingRolledBack
    );
    assert!(staged.exists());
    drop(locked);

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert!(!staged.exists());
    assert!(
        store
            .recovery_points(&request.request_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        !paths
            .local_root()
            .join(point_relative(&request.request_id))
            .exists()
    );
    assert_eq!(
        store
            .maintenance_request(&request.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}

/// 撤回完成但恢复点密文删除失败：不再静默 warn，进入待清理并在重启后收敛。
#[test]
fn undo_cleanup_failure_retries_after_restart() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let temp = tempfile::tempdir().unwrap();
    let (paths, mut store, restore_request) = applied_restore(&temp);
    let undo = undo_request(&mut store, &paths, &restore_request.request_id);
    let point = paths
        .local_root()
        .join(point_relative(&restore_request.request_id));
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&point)
        .unwrap();

    assert!(maintenance(&mut store, &paths).is_err());
    assert_eq!(fs::read(paths.settings_path()).unwrap(), OLD_SETTINGS);
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::CleanupPendingRolledBack
    );
    assert!(point.exists());
    assert!(
        !store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty()
    );
    drop(locked);

    assert_eq!(
        maintenance(&mut store, &paths).unwrap(),
        MaintenanceOutcome::Ready
    );
    assert!(!point.exists());
    assert!(
        store
            .recovery_points(&restore_request.request_id)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .maintenance_request(&undo.request_id)
            .unwrap()
            .unwrap()
            .status,
        MaintenanceRequestStatus::RolledBack
    );
}
