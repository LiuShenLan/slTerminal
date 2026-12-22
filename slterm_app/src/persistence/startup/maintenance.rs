//! 启动维护期的固定顺序对账与安全闸门。

use std::collections::BTreeMap;
use std::fmt;

use slterm_workspace::CloseScope;

use crate::persistence::close::{CloseCommitStatus, CloseStoreError};
use crate::persistence::database::DatabaseError;
use crate::persistence::journal::{JournalError, JournalStatus, ManagedJournal};
use crate::persistence::metadata::MetadataError;
use crate::persistence::project::decode_snapshot;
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
            Self::Database(_) => "启动维护存储检查失败",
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

/// 单一启动维护入口；状态文件打开与高版本／损坏分流仍归外层。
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
                    let exists = decode_snapshot(self.store.state.snapshot_json.as_deref())
                        .map(|snapshot| snapshot.registry().project(project_id).is_some())
                        .unwrap_or(false);
                    if exists {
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
    use super::*;
    use crate::persistence::journal::{
        JournalError, JournalRegistration, JournalStatus, JournalStepRegistration, ManagedJournal,
    };
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::test_support::app_paths;

    const EPOCH: &str = "epoch-startup";

    fn started_store() -> (tempfile::TempDir, WorkspaceDatabase) {
        let temp = tempfile::tempdir().unwrap();
        let mut store = WorkspaceDatabase::open(&app_paths(&temp)).unwrap();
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

        let outcome = MaintenanceRunner::new(&mut store, "epoch-next", &recoverers)
            .run()
            .unwrap();
        assert_eq!(
            outcome,
            MaintenanceOutcome::NeedsAttention {
                stage: MaintenanceStage::Journal
            }
        );
        assert_eq!(store.journal("journal-old").unwrap(), Some(original));
    }

    #[test]
    fn recoverer_error_is_propagated_without_continuing() {
        let (_temp, mut store) = started_store();
        store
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
            store.journal("journal-error").unwrap().unwrap().status,
            JournalStatus::Prepared
        );
    }

    #[test]
    fn ready_maintenance_reports_no_close_intents() {
        let (_temp, mut store) = started_store();
        let recoverers = JournalRecovererRegistry::default();
        let mut runner = MaintenanceRunner::new(&mut store, EPOCH, &recoverers);
        assert_eq!(runner.run().unwrap(), MaintenanceOutcome::Ready);
        assert_eq!(runner.close_intent_report(), CloseIntentReport::default());
    }
}
