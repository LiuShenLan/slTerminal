//! 启动维护期的固定顺序对账与安全闸门。

use std::collections::BTreeMap;
use std::fmt;

use slterm_workspace::CloseScope;

use crate::persistence::close::{CloseCommitStatus, CloseStoreError};
use crate::persistence::database::DatabaseError;
use crate::persistence::journal::{JournalError, JournalStatus, ManagedJournal};
use crate::persistence::metadata::MetadataError;
use crate::persistence::workspace::WorkspaceDatabase;

/// 启动维护阶段；顺序即对账顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MaintenanceStage {
    Journal,
    CloseIntents,
}

/// 全部事实安全才放行；任一阶段需人工处理即停止。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MaintenanceOutcome {
    Ready,
    NeedsAttention { stage: MaintenanceStage },
}

/// 未完成关闭事实的启动分类计数；不进入硬阻断，writer 就绪后由 AppRoot 推进。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CloseIntentReport {
    pub(crate) discard_before_commit: usize,
    pub(crate) auto_advance: usize,
    pub(crate) pending: usize,
}

/// 启动维护错误保留来源分类，展示不携带持久事实细节。
#[derive(Debug)]
pub(crate) enum MaintenanceError {
    Journal(JournalError),
    Close(CloseStoreError),
    Database(DatabaseError),
    Metadata(MetadataError),
}

impl fmt::Display for MaintenanceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Journal(_) => "启动 Journal 对账失败",
            Self::Close(_) => "启动关闭意图检查失败",
            Self::Database(_) => "启动维护数据库检查失败",
            Self::Metadata(_) => "启动运行世代检查失败",
        })
    }
}

impl std::error::Error for MaintenanceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Journal(error) => Some(error),
            Self::Close(error) => Some(error),
            Self::Database(error) => Some(error),
            Self::Metadata(error) => Some(error),
        }
    }
}

impl From<JournalError> for MaintenanceError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<CloseStoreError> for MaintenanceError {
    fn from(error: CloseStoreError) -> Self {
        Self::Close(error)
    }
}

impl From<DatabaseError> for MaintenanceError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for MaintenanceError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl From<MetadataError> for MaintenanceError {
    fn from(error: MetadataError) -> Self {
        Self::Metadata(error)
    }
}

/// 所属 kind 的恢复器独占实际转换；协调器不解释 Document 或 Agent 材料。
pub(crate) trait JournalRecoverer {
    fn recover(
        &self,
        store: &mut WorkspaceDatabase,
        journal: &ManagedJournal,
    ) -> Result<(), JournalError>;
}

impl<F> JournalRecoverer for F
where
    F: Fn(&mut WorkspaceDatabase, &ManagedJournal) -> Result<(), JournalError>,
{
    fn recover(
        &self,
        store: &mut WorkspaceDatabase,
        journal: &ManagedJournal,
    ) -> Result<(), JournalError> {
        self(store, journal)
    }
}

pub(crate) type JournalRecovererRegistry<'a> = BTreeMap<&'a str, &'a dyn JournalRecoverer>;

/// 单一启动维护入口；数据库打开与高版本／损坏分流仍归外层。
pub(crate) struct MaintenanceRunner<'a> {
    store: &'a mut WorkspaceDatabase,
    store_epoch: String,
    recoverers: &'a JournalRecovererRegistry<'a>,
    close_intents: CloseIntentReport,
}

impl<'a> MaintenanceRunner<'a> {
    pub(crate) fn new(
        store: &'a mut WorkspaceDatabase,
        store_epoch: &str,
        recoverers: &'a JournalRecovererRegistry<'a>,
    ) -> Self {
        Self {
            store,
            store_epoch: store_epoch.to_owned(),
            recoverers,
            close_intents: CloseIntentReport::default(),
        }
    }

    /// 本次维护期对未完成关闭事实的分类结果。
    pub(crate) const fn close_intent_report(&self) -> CloseIntentReport {
        self.close_intents
    }

    pub(crate) fn run(&mut self) -> Result<MaintenanceOutcome, MaintenanceError> {
        let journal = self.reconcile_journals()?;
        if journal != MaintenanceOutcome::Ready {
            return Ok(journal);
        }
        // 关闭事实只分类不清理；writer 就绪后由 AppRoot 经唯一写线程推进。
        self.close_intents = self.classify_close_intents()?;
        Ok(MaintenanceOutcome::Ready)
    }

    fn classify_close_intents(&mut self) -> Result<CloseIntentReport, MaintenanceError> {
        let intents = self.store.unfinished_close_intents()?;
        let mut report = CloseIntentReport::default();
        for intent in intents {
            match (intent.scope, intent.commit_status) {
                (CloseScope::Project { project_id }, CloseCommitStatus::Collected) => {
                    let exists = self.store.database.connection.query_row(
                        "SELECT COUNT(*) FROM projects p \
                         JOIN project_layouts l ON l.project_id = p.project_id \
                         WHERE p.project_id = ?1",
                        [project_id.to_string()],
                        |row| row.get::<_, i64>(0),
                    )?;
                    if exists == 1 {
                        report.discard_before_commit += 1;
                    } else {
                        report.pending += 1;
                    }
                }
                (
                    CloseScope::Project { .. },
                    CloseCommitStatus::StateCommitted | CloseCommitStatus::PtyStopped,
                )
                | (_, CloseCommitStatus::CleanupCommitted) => {
                    report.auto_advance += 1;
                }
                _ => report.pending += 1,
            }
        }
        Ok(report)
    }

    fn reconcile_journals(&mut self) -> Result<MaintenanceOutcome, MaintenanceError> {
        for journal in self.store.unfinished_journals()? {
            if journal.store_epoch != self.store_epoch {
                return Ok(MaintenanceOutcome::NeedsAttention {
                    stage: MaintenanceStage::Journal,
                });
            }
            let Some(recoverer) = self.recoverers.get(journal.kind.as_str()) else {
                if journal.status != JournalStatus::NeedsAttention {
                    let _ = self.store.transition_journal(
                        &journal.journal_id,
                        JournalStatus::NeedsAttention,
                        None,
                    )?;
                }
                return Ok(MaintenanceOutcome::NeedsAttention {
                    stage: MaintenanceStage::Journal,
                });
            };
            recoverer.recover(self.store, &journal)?;
            // Ok 只代表恢复器返回；必须重读持久事实，拒绝假成功。
            let recovered = self
                .store
                .journal(&journal.journal_id)?
                .ok_or(JournalError::CorruptRecord)?;
            if !recovered.status.is_terminal() {
                return Ok(MaintenanceOutcome::NeedsAttention {
                    stage: MaintenanceStage::Journal,
                });
            }
        }
        Ok(MaintenanceOutcome::Ready)
    }
}
#[cfg(test)]
mod tests {
    use slterm_workspace::{CloseIntent, CloseScope};
    use tempfile::TempDir;

    use super::{
        CloseIntentReport, JournalRecovererRegistry, MaintenanceError, MaintenanceOutcome,
        MaintenanceRunner, MaintenanceStage,
    };
    use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};
    use crate::persistence::journal::{
        JournalError, JournalRegistration, JournalStatus, JournalStepRegistration, ManagedJournal,
    };
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::test_support::app_paths;
    use crate::persistence::workspace::WorkspaceDatabase;
    use CloseCommitStatus::*;
    use MaintenanceStage::*;

    const EPOCH: &str = "epoch-startup";

    fn begin_run(store: &mut WorkspaceDatabase) {
        store
            .begin_run(
                EPOCH,
                RunMarker {
                    run_id: "run-startup".into(),
                    process_id: 1,
                    process_created_at_ms: 1,
                },
            )
            .unwrap();
    }

    fn started_store() -> (TempDir, WorkspaceDatabase) {
        let temp = tempfile::tempdir().unwrap();
        let mut store = WorkspaceDatabase::open(&app_paths(&temp)).unwrap();
        begin_run(&mut store);
        (temp, store)
    }

    fn registration(journal_id: &str, kind: &str, store_epoch: &str) -> JournalRegistration {
        JournalRegistration {
            journal_id: journal_id.into(),
            kind: kind.into(),
            store_epoch: store_epoch.into(),
            before_fingerprint: Some([1; 32]),
            steps: vec![JournalStepRegistration {
                step_key: "step-a".into(),
                kind: "replace".into(),
                target: serde_json::json!({"version": 1}),
                authorization_generation: 1,
                before_fingerprint: Some([2; 32]),
            }],
        }
    }

    fn run(
        store: &mut WorkspaceDatabase,
        recoverers: &JournalRecovererRegistry<'_>,
    ) -> MaintenanceOutcome {
        MaintenanceRunner::new(store, EPOCH, recoverers)
            .run()
            .unwrap()
    }

    fn run_with_report(
        store: &mut WorkspaceDatabase,
        recoverers: &JournalRecovererRegistry<'_>,
    ) -> (MaintenanceOutcome, CloseIntentReport) {
        let mut runner = MaintenanceRunner::new(store, EPOCH, recoverers);
        let outcome = runner.run().unwrap();
        (outcome, runner.close_intent_report())
    }

    fn journal_status(store: &WorkspaceDatabase, journal_id: &str) -> JournalStatus {
        store.journal(journal_id).unwrap().unwrap().status
    }

    fn close_registration(
        close_id: &str,
        scope: CloseScope,
        status: CloseCommitStatus,
    ) -> PersistedCloseIntent {
        PersistedCloseIntent {
            save_completed: false,
            close_id: close_id.into(),
            scope,
            store_epoch: EPOCH.into(),
            intent: CloseIntent::new(Vec::new(), [4; 32]).unwrap(),
            commit_status: status,
        }
    }

    fn complete_close(store: &mut WorkspaceDatabase, close: &PersistedCloseIntent) {
        let mut current = close.clone();
        for next in [StateCommitted, PtyStopped, CleanupCommitted, Completed] {
            current = store
                .advance_close_intent(
                    &current.close_id,
                    current.commit_status,
                    next,
                    current.intent.fingerprint(),
                    EPOCH,
                )
                .unwrap();
        }
    }

    fn insert_project_rows(store: &WorkspaceDatabase, project: &str) {
        store
            .database
            .connection
            .execute_batch(&format!(
                "INSERT INTO projects (project_id, root, display_name, sort_order, root_status) \
                 VALUES ('{project}', 'D:/work', 'work', 0, 'ready'); \
                 INSERT INTO project_layouts (project_id, dto_version, layout_json, revision) \
                 VALUES ('{project}', 1, '{{}}', 0);"
            ))
            .unwrap();
    }

    fn intent_report(
        discard_before_commit: usize,
        auto_advance: usize,
        pending: usize,
    ) -> CloseIntentReport {
        CloseIntentReport {
            discard_before_commit,
            auto_advance,
            pending,
        }
    }

    #[test]
    fn empty_database_is_ready() {
        let (_temp, mut store) = started_store();
        let recoverers = JournalRecovererRegistry::default();
        assert_eq!(run(&mut store, &recoverers), MaintenanceOutcome::Ready);
    }

    #[test]
    fn unknown_current_journal_becomes_needs_attention_idempotently() {
        let temp = tempfile::tempdir().unwrap();
        let paths = app_paths(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        begin_run(&mut store);
        let _ = store
            .register_journal(registration("journal-current", "unknown.current", EPOCH))
            .unwrap();
        let recoverers = JournalRecovererRegistry::default();

        assert_eq!(
            run(&mut store, &recoverers),
            MaintenanceOutcome::NeedsAttention { stage: Journal }
        );
        assert_eq!(
            journal_status(&store, "journal-current"),
            JournalStatus::NeedsAttention
        );
        let changes = store.database.connection.total_changes();
        assert_eq!(
            run(&mut store, &recoverers),
            MaintenanceOutcome::NeedsAttention { stage: Journal }
        );
        assert_eq!(store.database.connection.total_changes(), changes);

        drop(store);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(
            journal_status(&store, "journal-current"),
            JournalStatus::NeedsAttention
        );
    }

    #[test]
    fn old_epoch_journal_is_preserved_without_recovery_or_rewrite() {
        let (_temp, mut store) = started_store();
        let original = store
            .register_journal(registration("journal-old", "unknown.old", EPOCH))
            .unwrap();
        store
            .rotate_store_epoch("run-startup", EPOCH, "epoch-next")
            .unwrap();
        let recoverers = JournalRecovererRegistry::default();
        let changes = store.database.connection.total_changes();

        let outcome = MaintenanceRunner::new(&mut store, "epoch-next", &recoverers)
            .run()
            .unwrap();
        assert_eq!(
            outcome,
            MaintenanceOutcome::NeedsAttention { stage: Journal }
        );
        assert_eq!(store.journal("journal-old").unwrap(), Some(original));
        assert_eq!(store.database.connection.total_changes(), changes);
    }

    #[test]
    fn registered_recoverer_commits_after_reopen_then_reopened_store_is_ready() {
        let temp = tempfile::tempdir().unwrap();
        let paths = app_paths(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        begin_run(&mut store);
        let _ = store
            .register_journal(registration("journal-recovery", "test.commit", EPOCH))
            .unwrap();
        let _ = store
            .transition_journal("journal-recovery", JournalStatus::Applying, None)
            .unwrap();
        let _ = store
            .transition_journal("journal-recovery", JournalStatus::Committing, None)
            .unwrap();
        drop(store);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let recoverer = |store: &mut WorkspaceDatabase, journal: &ManagedJournal| {
            let _ = store.transition_journal(
                &journal.journal_id,
                JournalStatus::Committed,
                Some([3; 32]),
            )?;
            Ok(())
        };
        let mut recoverers = JournalRecovererRegistry::default();
        recoverers.insert("test.commit", &recoverer);
        assert_eq!(run(&mut store, &recoverers), MaintenanceOutcome::Ready);
        assert_eq!(
            journal_status(&store, "journal-recovery"),
            JournalStatus::Committed
        );

        drop(store);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let empty = JournalRecovererRegistry::default();
        assert_eq!(run(&mut store, &empty), MaintenanceOutcome::Ready);
    }

    #[test]
    fn recoverer_ok_without_terminal_transition_is_not_ready() {
        let (_temp, mut store) = started_store();
        let _ = store
            .register_journal(registration("journal-fake", "test.fake", EPOCH))
            .unwrap();
        let recoverer = |_: &mut WorkspaceDatabase, _: &ManagedJournal| Ok(());
        let mut recoverers = JournalRecovererRegistry::default();
        recoverers.insert("test.fake", &recoverer);

        assert_eq!(
            run(&mut store, &recoverers),
            MaintenanceOutcome::NeedsAttention { stage: Journal }
        );
        assert_eq!(
            journal_status(&store, "journal-fake"),
            JournalStatus::Prepared
        );
    }

    #[test]
    fn recoverer_error_is_propagated_without_continuing() {
        let (_temp, mut store) = started_store();
        let _ = store
            .register_journal(registration("journal-error", "test.error", EPOCH))
            .unwrap();
        let recoverer =
            |_: &mut WorkspaceDatabase, _: &ManagedJournal| Err(JournalError::CorruptRecord);
        let mut recoverers = JournalRecovererRegistry::default();
        recoverers.insert("test.error", &recoverer);

        let result = MaintenanceRunner::new(&mut store, EPOCH, &recoverers).run();
        assert!(matches!(
            result,
            Err(MaintenanceError::Journal(JournalError::CorruptRecord))
        ));
        assert_eq!(
            journal_status(&store, "journal-error"),
            JournalStatus::Prepared
        );
    }

    #[test]
    fn unfinished_close_intent_is_classified_without_mutation() {
        let (_temp, mut store) = started_store();
        let close = close_registration("close-startup", CloseScope::ApplicationExit, Collected);
        store.register_close_intent(&close).unwrap();
        let recoverers = JournalRecovererRegistry::default();
        let changes = store.database.connection.total_changes();

        let (outcome, report) = run_with_report(&mut store, &recoverers);
        assert_eq!(outcome, MaintenanceOutcome::Ready);
        assert_eq!(report, intent_report(0, 0, 1));
        assert_eq!(store.database.connection.total_changes(), changes);
        assert_eq!(
            store.load_close_intent("close-startup").unwrap(),
            Some(close.clone())
        );

        complete_close(&mut store, &close);
        let (outcome, report) = run_with_report(&mut store, &recoverers);
        assert_eq!(outcome, MaintenanceOutcome::Ready);
        assert_eq!(report, CloseIntentReport::default());
        assert_eq!(
            store
                .load_close_intent("close-startup")
                .unwrap()
                .unwrap()
                .commit_status,
            Completed
        );
    }

    #[test]
    fn project_close_intents_are_classified_by_stage_and_target_presence() {
        use slterm_workspace::ProjectId;
        use std::str::FromStr;

        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        for (status, with_project, expected) in [
            (Collected, false, intent_report(0, 0, 1)),
            (Collected, true, intent_report(1, 0, 0)),
            (StateCommitted, true, intent_report(0, 1, 0)),
            (PtyStopped, true, intent_report(0, 1, 0)),
            (CleanupCommitted, false, intent_report(0, 1, 0)),
        ] {
            let (_temp, mut store) = started_store();
            if with_project {
                insert_project_rows(&store, &project.to_string());
            }
            let close = close_registration(
                "project-close",
                CloseScope::Project {
                    project_id: project,
                },
                Collected,
            );
            store.register_close_intent(&close).unwrap();
            if status == Completed {
                complete_close(&mut store, &close);
            } else if status != Collected {
                let status_name = match status {
                    StateCommitted => "state_committed",
                    PtyStopped => "pty_stopped",
                    CleanupCommitted => "cleanup_committed",
                    _ => unreachable!(),
                };
                store
                    .database
                    .connection
                    .execute(
                        "UPDATE close_intents SET commit_status = ?1 WHERE close_id = 'project-close'",
                        [status_name],
                    )
                    .unwrap();
            }
            let recoverers = JournalRecovererRegistry::default();
            let (outcome, report) = run_with_report(&mut store, &recoverers);
            assert_eq!(outcome, MaintenanceOutcome::Ready);
            assert_eq!(report, expected, "{status:?}");
        }
    }

    #[test]
    fn raw_query_errors_are_redacted() {
        let (_temp, mut store) = started_store();
        store
            .database
            .connection
            .execute("DROP TABLE close_objects", [])
            .unwrap();
        store
            .register_close_intent(&close_registration(
                "close-error",
                CloseScope::ApplicationExit,
                Collected,
            ))
            .unwrap();
        let recoverers = JournalRecovererRegistry::default();
        let mut runner = MaintenanceRunner::new(&mut store, EPOCH, &recoverers);
        let error = runner.run().unwrap_err();
        assert!(!error.to_string().contains("close_"));
    }
}
