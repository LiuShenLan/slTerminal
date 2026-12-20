//! 显式放弃未完成启动材料的唯一入口：先整库归档，再按阶段删除阻断事实。

use std::fmt;
use std::path::PathBuf;

use rusqlite::TransactionBehavior;
use slterm_path::AppPaths;
use slterm_workspace::{ProjectId, ViewStateRegistry};

use crate::persistence::database::DatabaseError;
use crate::persistence::startup::MaintenanceStage;
use crate::persistence::view_state::{
    ViewStateStoreError, delete_project_view_states_in_transaction,
};
use crate::persistence::workspace::WorkspaceDatabase;

/// 放弃结果；归档库保留全部原始阻断事实供诊断，界面不展示路径。
#[derive(Debug)]
pub(crate) struct AbandonOutcome {
    pub(crate) archive_path: PathBuf,
}

/// 强制退出准备结果：归档成功后才允许清理关闭事实。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ForceExitOutcome {
    /// 关闭事实是否已按阶段删除；失败保留剩余事实供下次启动处理。
    pub(crate) cleared: bool,
}

#[derive(Debug)]
pub(crate) enum AbandonError {
    Database(DatabaseError),
    Archive(std::io::Error),
    Store(rusqlite::Error),
    ViewState(ViewStateStoreError),
    /// 领域查询失败；细节不进入展示。
    Query,
}

impl fmt::Display for AbandonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("放弃未完成启动材料失败")
    }
}

impl std::error::Error for AbandonError {}

impl From<DatabaseError> for AbandonError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<std::io::Error> for AbandonError {
    fn from(error: std::io::Error) -> Self {
        Self::Archive(error)
    }
}

impl From<rusqlite::Error> for AbandonError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error)
    }
}

fn stage_slug(stage: MaintenanceStage) -> &'static str {
    match stage {
        MaintenanceStage::Journal => "journal",
        MaintenanceStage::MaintenanceRequests => "maintenance_requests",
        MaintenanceStage::CloseIntents => "close_intents",
    }
}

/// 用户显式确认后的恢复动作：未完成状态被放弃，原库完整副本留在本地诊断目录。
pub(crate) fn abandon_maintenance_blockers(
    paths: &AppPaths,
    stage: MaintenanceStage,
) -> Result<AbandonOutcome, AbandonError> {
    let (mut store, archive_path) = archive_workspace(paths, stage_slug(stage))?;
    let result = clear_stage(&mut store, stage);
    record_domain_abandon(stage_slug(stage), &archive_path, result.is_ok());
    result?;
    Ok(AbandonOutcome { archive_path })
}

/// 领域恢复失败（项目/布局）放弃：先整库归档，再在同一事务清除全部项目聚合
/// 及其派生事实。
///
/// 删除 projects 由外键级联清理面板组、布局与终端；同时清除项目作用域
/// ViewState、SideView 项目分区、失去布局引用的 Document 与 Diff 绑定，
/// 重走同一启动链即得到空工作区，不留无法寻址的孤儿行。
pub(crate) fn abandon_project_recovery(
    paths: &AppPaths,
    registry: &ViewStateRegistry,
) -> Result<AbandonOutcome, AbandonError> {
    let (mut store, archive_path) = archive_workspace(paths, "project_recovery")?;
    let result = (|| -> Result<(), AbandonError> {
        let transaction = store
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let project_ids = {
            let mut statement = transaction.prepare("SELECT project_id FROM projects")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for raw_id in project_ids {
            if let Ok(project_id) = raw_id.parse::<ProjectId>() {
                delete_project_view_states_in_transaction(&transaction, project_id, registry, None)
                    .map_err(AbandonError::ViewState)?;
            }
        }
        // 损坏项目身份无法解析时也不得留下任何项目作用域孤儿记录。
        transaction.execute("DELETE FROM view_states WHERE scope <> 'application'", [])?;
        transaction.execute("DELETE FROM projects", [])?;
        transaction.execute("DELETE FROM documents", [])?;
        transaction.execute("DELETE FROM diff_bindings", [])?;
        transaction.commit()?;
        Ok(())
    })();
    record_domain_abandon("project_recovery", &archive_path, result.is_ok());
    result?;
    Ok(AbandonOutcome { archive_path })
}

/// 文档快照恢复失败放弃：先整库归档，再把整批快照目录移入归档区。
///
/// 目录缺失按已清理处理；移动失败保留现场并返回错误，诊断窗继续可重试。
pub(crate) fn abandon_snapshot_recovery(paths: &AppPaths) -> Result<AbandonOutcome, AbandonError> {
    let (_store, archive_path) = archive_workspace(paths, "snapshot_recovery")?;
    let snapshots = paths.local_root().join("snapshots");
    let target = archive_path
        .parent()
        .unwrap_or(paths.local_root())
        .join(format!("snapshots-{}", uuid::Uuid::now_v7()));
    let moved = if snapshots.exists() {
        std::fs::rename(&snapshots, &target)
    } else {
        Ok(())
    };
    record_domain_abandon("snapshot_recovery", &archive_path, moved.is_ok());
    moved?;
    Ok(AbandonOutcome { archive_path })
}

fn archive_workspace(
    paths: &AppPaths,
    slug: &'static str,
) -> Result<(WorkspaceDatabase, PathBuf), AbandonError> {
    let archive_dir = paths.local_root().join("recovery-abandon");
    crate::atomic_file::create_dir_current_user(&archive_dir)?;
    let archive_path = archive_dir.join(format!("workspace-{slug}-{}.db", uuid::Uuid::now_v7()));
    let store = WorkspaceDatabase::open(paths).map_err(AbandonError::Database)?;
    // 先归档整库：任何删除之前的完整事实都可回溯，归档失败则零删除。
    if let Err(error) = store.backup_to_new(&archive_path) {
        crate::audit::record(crate::audit::AuditEvent::new(
            "maintenance_abandon",
            slug,
            crate::audit::AuditResult::Error,
        ));
        return Err(error.into());
    }
    Ok((store, archive_path))
}

fn record_domain_abandon(slug: &'static str, archive_path: &std::path::Path, ok: bool) {
    crate::audit::record(
        crate::audit::AuditEvent::new(
            "domain_recovery_abandon",
            slug,
            if ok {
                crate::audit::AuditResult::Ok
            } else {
                crate::audit::AuditResult::Error
            },
        )
        .with_path(archive_path),
    );
}

/// 强制退出：先整库归档，再按关闭意图阶段删除未完成事实并保持未正常退出。
///
/// 归档失败返回错误；归档成功后的清理失败只返回 `cleared=false`，调用方
/// 仍然退出并保留剩余事实供下次启动进入「未完成操作」。
pub(crate) fn prepare_force_exit(
    store: &mut WorkspaceDatabase,
    archive_dir: &std::path::Path,
) -> Result<ForceExitOutcome, AbandonError> {
    crate::atomic_file::create_dir_current_user(archive_dir)?;
    let archive_path =
        archive_dir.join(format!("workspace-force-exit-{}.db", uuid::Uuid::now_v7()));
    if let Err(error) = store.backup_to_new(&archive_path) {
        crate::audit::record(crate::audit::AuditEvent::new(
            "force_exit",
            "archive",
            crate::audit::AuditResult::Error,
        ));
        return Err(error.into());
    }
    let cleared = match clear_stage(store, MaintenanceStage::CloseIntents) {
        Ok(()) => true,
        Err(_) => false,
    };
    // 本次运行已经以未正常退出登记；这里再显式落一次，写入失败只记审计。
    let clean_flag = store
        .database
        .connection
        .execute("UPDATE workspace_meta SET clean_shutdown = 0", [])
        .is_ok();
    crate::audit::record(
        crate::audit::AuditEvent::new(
            "force_exit",
            "close_intents",
            if cleared && clean_flag {
                crate::audit::AuditResult::Ok
            } else {
                crate::audit::AuditResult::Error
            },
        )
        .with_path(&archive_path),
    );
    Ok(ForceExitOutcome { cleared })
}

fn clear_stage(store: &mut WorkspaceDatabase, stage: MaintenanceStage) -> Result<(), AbandonError> {
    // 先收集未完成身份，再开事务；事务期间不再读领域视图。
    let journal_ids = if stage == MaintenanceStage::Journal {
        store
            .unfinished_journals()
            .map_err(|_| AbandonError::Query)?
            .into_iter()
            .map(|journal| journal.journal_id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let request_ids = if stage == MaintenanceStage::MaintenanceRequests {
        store
            .unfinished_maintenance_requests()
            .map_err(|_| AbandonError::Query)?
            .into_iter()
            .map(|request| request.request_id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let close_ids = if stage == MaintenanceStage::CloseIntents {
        store
            .unfinished_close_intents()
            .map_err(|_| AbandonError::Query)?
            .into_iter()
            .map(|intent| intent.close_id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let transaction = store
        .database
        .connection
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    match stage {
        MaintenanceStage::Journal => {
            for journal_id in journal_ids {
                transaction.execute(
                    "DELETE FROM journal_steps WHERE journal_id = ?1",
                    [&journal_id],
                )?;
                transaction.execute(
                    "DELETE FROM managed_journals WHERE journal_id = ?1",
                    [&journal_id],
                )?;
            }
        }
        MaintenanceStage::MaintenanceRequests => {
            for request_id in request_ids {
                transaction.execute(
                    "DELETE FROM maintenance_requests WHERE request_id = ?1",
                    [&request_id],
                )?;
            }
            // 只删除不再属于 Applied/RolledBack 请求的恢复点遗留；
            // 已完成请求的恢复点是显式可撤回材料，必须保留登记与密文对应。
            transaction.execute(
                "DELETE FROM recovery_points \
                 WHERE NOT EXISTS ( \
                     SELECT 1 FROM maintenance_requests r \
                     WHERE r.request_id = recovery_points.recovery_point_id \
                       AND r.status IN ('Applied', 'RolledBack') \
                 )",
                [],
            )?;
        }
        MaintenanceStage::CloseIntents => {
            for close_id in close_ids {
                transaction
                    .execute("DELETE FROM close_objects WHERE close_id = ?1", [&close_id])?;
                transaction
                    .execute("DELETE FROM close_intents WHERE close_id = ?1", [&close_id])?;
            }
        }
    }
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use slterm_sidebar::SideViewState;
    use slterm_workspace::{CloseIntent, CloseScope, SideViewId, ViewKey, ViewState};
    use tempfile::TempDir;

    use super::*;
    use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};
    use crate::persistence::journal::{JournalRegistration, JournalStepRegistration};
    use crate::persistence::maintenance_request::{
        MaintenanceRequest, MaintenanceRequestStatus, RecoveryPointRecord, RecoveryPointStatus,
    };
    use crate::persistence::metadata::RunMarker;

    const EPOCH: &str = "epoch-abandon";

    fn fixture(temp: &TempDir) -> AppPaths {
        AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
    }

    fn store(paths: &AppPaths) -> WorkspaceDatabase {
        let mut store = WorkspaceDatabase::open(paths).unwrap();
        store
            .begin_run(
                EPOCH,
                RunMarker {
                    run_id: "run-abandon".into(),
                    process_id: 1,
                    process_created_at_ms: 1,
                },
            )
            .unwrap();
        store
    }

    fn close_intent(id: &str) -> PersistedCloseIntent {
        PersistedCloseIntent {
            save_completed: false,
            close_id: id.into(),
            scope: CloseScope::ApplicationExit,
            store_epoch: EPOCH.into(),
            intent: CloseIntent::new(Vec::new(), [4; 32]).unwrap(),
            commit_status: CloseCommitStatus::Collected,
        }
    }

    #[test]
    fn project_recovery_abandon_archives_and_clears_project_aggregates() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = store(&paths);
        store
            .database
            .connection
            .execute(
                "INSERT INTO projects (project_id, root, display_name, sort_order, root_status) VALUES ('project-a', 'D:/work', 'work', 0, 'ready')",
                [],
            )
            .unwrap();
        drop(store);

        let registry = crate::app_shell::app_root::workspace_view_state_registry();
        let outcome = abandon_project_recovery(&paths, &registry).unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        let remaining: i64 = store
            .database
            .connection
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "放弃后必须得到空工作区");
        let archived = rusqlite::Connection::open(&outcome.archive_path).unwrap();
        let archived_count: i64 = archived
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(archived_count, 1, "归档必须保留删除前的项目事实");
    }

    #[test]
    fn snapshot_recovery_abandon_archives_and_moves_snapshot_materials() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let _store = store(&paths);
        let snapshots = paths.local_root().join("snapshots");
        std::fs::create_dir_all(&snapshots).unwrap();
        std::fs::write(snapshots.join("broken.snap"), b"broken").unwrap();

        let outcome = abandon_snapshot_recovery(&paths).unwrap();

        assert!(!snapshots.exists(), "快照材料必须移出活动目录");
        let archived = outcome.archive_path.parent().unwrap();
        let moved = std::fs::read_dir(archived)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("snapshots-")
                    && entry.path().join("broken.snap").exists()
            });
        assert!(moved, "归档区必须保留原始快照材料");
    }

    #[test]
    fn close_intent_abandon_archives_whole_database_and_keeps_completed_history() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .register_close_intent(&close_intent("close-unfinished"))
            .unwrap();
        let mut done = close_intent("close-done");
        store.register_close_intent(&done).unwrap();
        for next in [
            CloseCommitStatus::StateCommitted,
            CloseCommitStatus::PtyStopped,
            CloseCommitStatus::CleanupCommitted,
            CloseCommitStatus::Completed,
        ] {
            done = store
                .advance_close_intent(
                    &done.close_id,
                    done.commit_status,
                    next,
                    done.intent.fingerprint(),
                    EPOCH,
                )
                .unwrap();
        }
        drop(store);

        let outcome = abandon_maintenance_blockers(&paths, MaintenanceStage::CloseIntents).unwrap();

        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(store.unfinished_close_intents().unwrap().is_empty());
        let remaining: i64 = store
            .database
            .connection
            .query_row("SELECT COUNT(*) FROM close_intents", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 1, "Completed 关闭历史不得删除");
        let archived = rusqlite::Connection::open(&outcome.archive_path).unwrap();
        let archived_count: i64 = archived
            .query_row("SELECT COUNT(*) FROM close_intents", [], |row| row.get(0))
            .unwrap();
        assert_eq!(archived_count, 2, "归档必须保留删除前的完整事实");
    }

    #[test]
    fn maintenance_request_abandon_clears_requests_and_recovery_points() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .register_maintenance_request(&MaintenanceRequest {
                request_id: "request-a".into(),
                kind: "backup.restore".into(),
                status: MaintenanceRequestStatus::Prepared,
                staged_fingerprint: [1; 32],
                store_epoch: EPOCH.into(),
                staged_path: "maintenance/request-a/staged.bin".into(),
            })
            .unwrap();
        store
            .record_recovery_point(&RecoveryPointRecord {
                recovery_point_id: "request-a".into(),
                object_key: "settings/settings.json".into(),
                status: RecoveryPointStatus::Prepared,
                before_fingerprint: None,
                after_fingerprint: None,
                dpapi_path: "maintenance/request-a.point".into(),
            })
            .unwrap();
        drop(store);

        abandon_maintenance_blockers(&paths, MaintenanceStage::MaintenanceRequests).unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(store.unfinished_maintenance_requests().unwrap().is_empty());
        assert!(store.recovery_points("request-a").unwrap().is_empty());
    }

    #[test]
    fn journal_abandon_removes_unfinished_journal_and_steps() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .register_journal(JournalRegistration {
                journal_id: "journal-a".into(),
                kind: "test".into(),
                store_epoch: EPOCH.into(),
                before_fingerprint: Some([1; 32]),
                steps: vec![JournalStepRegistration {
                    step_key: "step-a".into(),
                    kind: "replace".into(),
                    target: json!({"version": 1}),
                    authorization_generation: 1,
                    before_fingerprint: Some([2; 32]),
                }],
            })
            .unwrap();
        drop(store);

        abandon_maintenance_blockers(&paths, MaintenanceStage::Journal).unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(store.unfinished_journals().unwrap().is_empty());
        let steps: i64 = store
            .database
            .connection
            .query_row("SELECT COUNT(*) FROM journal_steps", [], |row| row.get(0))
            .unwrap();
        assert_eq!(steps, 0);
    }

    #[test]
    fn force_exit_archives_then_clears_close_intents_and_keeps_unclean_run() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .register_close_intent(&close_intent("close-unfinished"))
            .unwrap();
        let archive_dir = temp.path().join("recovery-abandon");

        let outcome = prepare_force_exit(&mut store, &archive_dir).unwrap();

        assert!(outcome.cleared);
        assert!(
            std::fs::read_dir(&archive_dir).unwrap().next().is_some(),
            "强制退出必须先留下整库归档"
        );
        assert!(store.unfinished_close_intents().unwrap().is_empty());
        let clean: i64 = store
            .database
            .connection
            .query_row("SELECT clean_shutdown FROM workspace_meta", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(clean, 0);
    }

    #[test]
    fn maintenance_request_abandon_preserves_applied_recovery_points_and_staged_files() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .register_maintenance_request(&MaintenanceRequest {
                request_id: "request-done".into(),
                kind: "backup.restore".into(),
                status: MaintenanceRequestStatus::Prepared,
                staged_fingerprint: [1; 32],
                store_epoch: EPOCH.into(),
                staged_path: "maintenance/request-done/staged.bin".into(),
            })
            .unwrap();
        store
            .transition_maintenance_request(
                "request-done",
                MaintenanceRequestStatus::Prepared,
                MaintenanceRequestStatus::Applying,
            )
            .unwrap();
        store
            .transition_maintenance_request(
                "request-done",
                MaintenanceRequestStatus::Applying,
                MaintenanceRequestStatus::Applied,
            )
            .unwrap();
        store
            .record_recovery_point(&RecoveryPointRecord {
                recovery_point_id: "request-done".into(),
                object_key: "settings/settings.json".into(),
                status: RecoveryPointStatus::Prepared,
                before_fingerprint: Some([2; 32]),
                after_fingerprint: None,
                dpapi_path: "maintenance/request-done.point".into(),
            })
            .unwrap();
        store
            .mark_recovery_point_applied("request-done", "settings/settings.json", Some([3; 32]))
            .unwrap();
        store
            .register_maintenance_request(&MaintenanceRequest {
                request_id: "request-pending".into(),
                kind: "backup.restore".into(),
                status: MaintenanceRequestStatus::Prepared,
                staged_fingerprint: [4; 32],
                store_epoch: EPOCH.into(),
                staged_path: "maintenance/request-pending/staged.bin".into(),
            })
            .unwrap();
        store
            .record_recovery_point(&RecoveryPointRecord {
                recovery_point_id: "request-pending".into(),
                object_key: "settings/settings.json".into(),
                status: RecoveryPointStatus::Prepared,
                before_fingerprint: None,
                after_fingerprint: None,
                dpapi_path: "maintenance/request-pending.point".into(),
            })
            .unwrap();
        store
            .record_recovery_point(&RecoveryPointRecord {
                recovery_point_id: "orphan-point".into(),
                object_key: "settings/settings.json".into(),
                status: RecoveryPointStatus::Prepared,
                before_fingerprint: None,
                after_fingerprint: None,
                dpapi_path: "maintenance/orphan.point".into(),
            })
            .unwrap();
        let staged = paths
            .local_root()
            .join("maintenance/request-pending/staged.bin");
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
        std::fs::write(&staged, b"staged").unwrap();
        drop(store);

        abandon_maintenance_blockers(&paths, MaintenanceStage::MaintenanceRequests).unwrap();

        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(
            store
                .maintenance_request("request-pending")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .maintenance_request("request-done")
                .unwrap()
                .unwrap()
                .status,
            MaintenanceRequestStatus::Applied
        );
        assert_eq!(
            store.applied_recovery_points().unwrap(),
            vec!["request-done".to_owned()]
        );
        assert_eq!(store.recovery_points("request-done").unwrap().len(), 1);
        assert!(store.recovery_points("request-pending").unwrap().is_empty());
        assert!(store.recovery_points("orphan-point").unwrap().is_empty());
        assert!(staged.exists(), "放弃阶段不得直接删除 staged 材料本体");
    }

    #[test]
    fn project_recovery_abandon_clears_orphan_documents_and_project_view_states() {
        const PROJECT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
        const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        let registry = crate::app_shell::app_root::workspace_view_state_registry();
        store
            .database
            .connection
            .execute(
                "INSERT INTO projects (project_id, root, display_name, sort_order, root_status) \
                 VALUES (?1, 'D:/work', 'work', 0, 'ready')",
                [PROJECT],
            )
            .unwrap();
        store
            .database
            .connection
            .execute(
                "INSERT INTO documents (document_id, location_json, file_identity_json) \
                 VALUES (?1, '{\"path\":\"D:/work/a.rs\",\"version\":1}', NULL)",
                [DOCUMENT],
            )
            .unwrap();
        store
            .database
            .connection
            .execute(
                "INSERT INTO diff_bindings (view_key, repository_binding_json, head_path, revision) \
                 VALUES ('{\"kind\":\"diff\"}', '{}', '', 0)",
                [],
            )
            .unwrap();
        store
            .database
            .connection
            .execute(
                "INSERT INTO view_states (view_key, dto_version, state_json, revision, scope) \
                 VALUES ('{\"kind\":\"terminal\",\"project_id\":\"018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a\"}', 1, '{}', 0, ?1)",
                [format!("project:{PROJECT}")],
            )
            .unwrap();
        let nav_key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let nav_state = ViewState::new(
            &nav_key,
            json!({"projects": [{"project_id": PROJECT, "expanded": true}], "scroll": 12.0}),
            &registry,
        )
        .unwrap();
        store.save_view_state(&nav_key, &nav_state).unwrap();
        drop(store);

        abandon_project_recovery(&paths, &registry).unwrap();

        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        for table in ["projects", "documents", "diff_bindings"] {
            let count: i64 = store
                .database
                .connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table} 不得遗留孤儿行");
        }
        let project_states: i64 = store
            .database
            .connection
            .query_row(
                "SELECT COUNT(*) FROM view_states WHERE scope <> 'application'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(project_states, 0);
        let stored = store.view_state(&nav_key, &registry).unwrap().unwrap();
        let nav = SideViewState::from_view_state(SideViewId::Nav, stored.state).unwrap();
        match nav {
            SideViewState::Nav(nav) => {
                assert_eq!(nav.project_count(), 0, "SideView 项目分区必须清除");
                assert_eq!(nav.scroll(), 12.0, "非项目状态必须保留");
            }
            _ => panic!("Nav 状态变体不符"),
        }
        assert!(
            store
                .recover_project_snapshot()
                .unwrap()
                .registry()
                .projects()
                .is_empty()
        );
    }
}
