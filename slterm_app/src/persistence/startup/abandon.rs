//! 显式放弃未完成启动材料的唯一入口：先整库归档，再按阶段删除阻断事实。

use std::fmt;
use std::path::PathBuf;

use slterm_path::AppPaths;
use slterm_workspace::ViewStateRegistry;

use crate::persistence::database::DatabaseError;
use crate::persistence::project::decode_snapshot;
use crate::persistence::startup::MaintenanceStage;
use crate::persistence::view_state::delete_project_view_states_in_state;
use crate::persistence::workspace::WorkspaceDatabase;

/// 放弃结果；归档文件保留全部原始阻断事实供诊断，界面不展示路径。
#[derive(Debug)]
pub(crate) struct AbandonOutcome {
    pub(crate) archive_path: PathBuf,
}

#[derive(Debug)]
pub(crate) enum AbandonError {
    Database(DatabaseError),
    Archive(std::io::Error),
    ViewState(crate::persistence::view_state::ViewStateStoreError),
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

impl From<crate::persistence::view_state::ViewStateStoreError> for AbandonError {
    fn from(error: crate::persistence::view_state::ViewStateStoreError) -> Self {
        Self::ViewState(error)
    }
}

fn stage_slug(stage: MaintenanceStage) -> &'static str {
    match stage {
        MaintenanceStage::Journal => "journal",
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

/// 领域恢复失败（项目/布局）放弃：先整库归档，再清空项目快照与项目作用域状态。
pub(crate) fn abandon_project_recovery(
    paths: &AppPaths,
    registry: &ViewStateRegistry,
) -> Result<AbandonOutcome, AbandonError> {
    let (mut store, archive_path) = archive_workspace(paths, "project_recovery")?;
    let result = (|| -> Result<(), AbandonError> {
        store.transact::<(), AbandonError>(|state| {
            let project_ids = decode_snapshot(state.snapshot_json.as_deref())
                .map(|snapshot| {
                    snapshot
                        .registry()
                        .projects()
                        .iter()
                        .map(|project| project.id())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for project_id in project_ids {
                delete_project_view_states_in_state(state, project_id, registry, None)?;
            }
            state
                .view_states
                .retain(|_, row| row.scope == "application");
            state.snapshot_json = None;
            Ok(())
        })?;
        Ok(())
    })();
    record_domain_abandon("project_recovery", &archive_path, result.is_ok());
    result?;
    Ok(AbandonOutcome { archive_path })
}

/// 文档快照恢复失败放弃：先整库归档，再把整批快照目录移入归档区。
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
    let archive_path = archive_dir.join(format!("workspace-{slug}-{}.json", uuid::Uuid::now_v7()));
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

/// 强制退出：先整库归档，再显式保持未正常退出标记。
pub(crate) fn prepare_force_exit(
    store: &mut WorkspaceDatabase,
    archive_dir: &std::path::Path,
) -> Result<(), AbandonError> {
    crate::atomic_file::create_dir_current_user(archive_dir)?;
    let archive_path = archive_dir.join(format!(
        "workspace-force-exit-{}.json",
        uuid::Uuid::now_v7()
    ));
    if let Err(error) = store.backup_to_new(&archive_path) {
        crate::audit::record(crate::audit::AuditEvent::new(
            "force_exit",
            "archive",
            crate::audit::AuditResult::Error,
        ));
        return Err(error.into());
    }
    let result = store.transact::<(), AbandonError>(|state| {
        if let Some(meta) = state.meta.as_mut() {
            meta.clean_shutdown = false;
        }
        Ok(())
    });
    crate::audit::record(
        crate::audit::AuditEvent::new(
            "force_exit",
            "workspace_state",
            if result.is_ok() {
                crate::audit::AuditResult::Ok
            } else {
                crate::audit::AuditResult::Error
            },
        )
        .with_path(&archive_path),
    );
    result
}

fn clear_stage(store: &mut WorkspaceDatabase, stage: MaintenanceStage) -> Result<(), AbandonError> {
    store.transact::<(), AbandonError>(|state| match stage {
        MaintenanceStage::Journal => {
            let terminal = |row: &crate::persistence::workspace::JournalRow| {
                matches!(row.status.as_str(), "Committed" | "RolledBack" | "Failed")
            };
            let ids = state
                .journals
                .values()
                .filter(|row| !terminal(row))
                .map(|row| row.journal_id.clone())
                .collect::<Vec<_>>();
            if ids.is_empty() {
                return Err(AbandonError::Query);
            }
            for id in ids {
                state.journals.remove(&id);
            }
            Ok(())
        }
    })
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use slterm_path::CanonicalPath;
    use slterm_workspace::{ProjectId, ProjectRegistry, ProjectSnapshot, ViewKey, ViewState};

    use super::*;
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::workspace::WorkspaceDatabase;

    const EPOCH: &str = "epoch-abandon";

    fn fixture(temp: &tempfile::TempDir) -> AppPaths {
        crate::persistence::test_support::app_paths(temp)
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

    fn project_snapshot(project: &str) -> ProjectSnapshot {
        let mut projects = ProjectRegistry::new();
        projects
            .add_project(
                ProjectId::from_str(project).unwrap(),
                CanonicalPath::new("D:/work").unwrap(),
            )
            .unwrap();
        ProjectSnapshot::restore(projects, Vec::new()).unwrap()
    }

    #[test]
    fn force_exit_archives_state_and_keeps_unclean_run() {
        const PROJECT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        store
            .save_project_snapshot(&project_snapshot(PROJECT))
            .unwrap();
        let archive_dir = temp.path().join("recovery-abandon");

        prepare_force_exit(&mut store, &archive_dir).unwrap();

        let archives = std::fs::read_dir(&archive_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(archives.len(), 1, "强制退出必须先留下整库归档");
        assert!(archive_contains(&archives[0], PROJECT));
        assert!(!store.metadata().unwrap().unwrap().clean_shutdown);
    }

    #[test]
    fn project_recovery_abandon_clears_snapshot_and_project_view_states() {
        const PROJECT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
        const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = store(&paths);
        let registry = crate::app_shell::app_root::workspace_view_state_registry();
        store
            .save_project_snapshot(&project_snapshot(PROJECT))
            .unwrap();
        let nav_key = ViewKey::SideView {
            side_view_id: slterm_workspace::SideViewId::Nav,
        };
        let nav_state = ViewState::new(
            &nav_key,
            serde_json::json!({"projects": [{"project_id": PROJECT, "expanded": true}], "scroll": 12.0}),
            &registry,
        )
        .unwrap();
        store.save_view_state(&nav_key, &nav_state).unwrap();
        drop(store);

        let outcome = abandon_project_recovery(&paths, &registry).unwrap();

        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(
            store
                .recover_project_snapshot()
                .unwrap()
                .registry()
                .projects()
                .is_empty()
        );
        let archived = archive_contains(&outcome.archive_path, PROJECT);
        assert!(archived, "归档必须保留删除前的项目事实");
        assert!(
            store
                .state
                .view_states
                .values()
                .all(|row| row.scope == "application")
        );
        assert!(
            !store
                .state
                .view_states
                .get(&nav_key.to_canonical_json().unwrap())
                .is_some_and(|row| row.state_json.contains(PROJECT)),
            "侧栏项目分区必须随项目恢复放弃一起清理"
        );
        assert!(!DOCUMENT.is_empty());
    }

    fn archive_contains(archive_path: &std::path::Path, project: &str) -> bool {
        std::fs::read_to_string(archive_path)
            .map(|text| text.contains(project))
            .unwrap_or(false)
    }
}
