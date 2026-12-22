//! ManagedJournal 的持久状态、步骤事实与恢复边界。

use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;

use super::database::DatabaseError;
use super::metadata::store_epoch_is_current;
use super::workspace::{JournalRow, JournalStepRow, WorkspaceDatabase};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum JournalStatus {
    Prepared,
    Applying,
    Committing,
    Committed,
    RollingBack,
    RolledBack,
    Failed,
    NeedsAttention,
}

impl JournalStatus {
    pub(crate) const ALL: [Self; 8] = [
        Self::Prepared,
        Self::Applying,
        Self::Committing,
        Self::Committed,
        Self::RollingBack,
        Self::RolledBack,
        Self::Failed,
        Self::NeedsAttention,
    ];

    pub(crate) const fn is_terminal(self) -> bool {
        matches!(self, Self::Committed | Self::RolledBack | Self::Failed)
    }

    pub(crate) fn transition(self, next: Self) -> Result<Self, InvalidJournalTransition> {
        let allowed = matches!(
            (self, next),
            (Self::Prepared, Self::Applying)
                | (Self::Prepared, Self::RollingBack)
                | (Self::Prepared, Self::Failed)
                | (Self::Prepared, Self::NeedsAttention)
                | (Self::Applying, Self::Committing)
                | (Self::Applying, Self::RollingBack)
                | (Self::Applying, Self::NeedsAttention)
                | (Self::Committing, Self::Committed)
                | (Self::Committing, Self::RollingBack)
                | (Self::Committing, Self::NeedsAttention)
                | (Self::RollingBack, Self::RolledBack)
                | (Self::RollingBack, Self::NeedsAttention)
                | (Self::NeedsAttention, Self::Applying)
                | (Self::NeedsAttention, Self::Committing)
                | (Self::NeedsAttention, Self::RollingBack)
                | (Self::NeedsAttention, Self::Committed)
                | (Self::NeedsAttention, Self::RolledBack)
                | (Self::NeedsAttention, Self::Failed)
        );
        if allowed {
            Ok(next)
        } else {
            Err(InvalidJournalTransition {
                from: self,
                to: next,
            })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InvalidJournalTransition {
    from: JournalStatus,
    to: JournalStatus,
}

impl InvalidJournalTransition {
    pub(crate) const fn from(self) -> JournalStatus {
        self.from
    }

    pub(crate) const fn to(self) -> JournalStatus {
        self.to
    }
}

impl fmt::Display for InvalidJournalTransition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Journal 状态转换不符合恢复状态机")
    }
}

impl std::error::Error for InvalidJournalTransition {}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JournalStepRegistration {
    pub(crate) step_key: String,
    pub(crate) kind: String,
    pub(crate) target: Value,
    pub(crate) authorization_generation: u64,
    pub(crate) before_fingerprint: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JournalStep {
    pub(crate) step_key: String,
    pub(crate) kind: String,
    pub(crate) target: Value,
    pub(crate) authorization_generation: u64,
    pub(crate) before_fingerprint: Option<[u8; 32]>,
    pub(crate) after_fingerprint: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JournalRegistration {
    pub(crate) journal_id: String,
    pub(crate) kind: String,
    pub(crate) store_epoch: String,
    pub(crate) before_fingerprint: Option<[u8; 32]>,
    pub(crate) steps: Vec<JournalStepRegistration>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ManagedJournal {
    pub(crate) journal_id: String,
    pub(crate) kind: String,
    pub(crate) store_epoch: String,
    pub(crate) status: JournalStatus,
    pub(crate) before_fingerprint: Option<[u8; 32]>,
    pub(crate) after_fingerprint: Option<[u8; 32]>,
    pub(crate) steps: Vec<JournalStep>,
}

#[derive(Debug)]
pub(crate) enum JournalError {
    InvalidRegistration,
    JournalIdConflict,
    UnknownJournal,
    UnknownStep,
    StepOutcomeConflict,
    JournalFinalized,
    StoreEpochConflict,
    InvalidTransition(InvalidJournalTransition),
    InvalidTransitionFacts,
    CorruptRecord,
    Database(DatabaseError),
}

impl fmt::Display for JournalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidRegistration => "Journal 登记字段无效",
            Self::JournalIdConflict => "Journal ID 已存在",
            Self::UnknownJournal => "Journal 不存在",
            Self::UnknownStep => "Journal 步骤不存在",
            Self::StepOutcomeConflict => "Journal 步骤已记录不同结果指纹",
            Self::JournalFinalized => "Journal 已终态，步骤事实不可改写",
            Self::StoreEpochConflict => "Journal 世代不是当前工作区世代",
            Self::InvalidTransition(_) => "Journal 状态转换无效",
            Self::InvalidTransitionFacts => "Journal 状态与结果指纹不一致",
            Self::CorruptRecord => "Journal 持久记录损坏",
            Self::Database(_) => "Journal 存储访问失败",
        })
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidTransition(error) => Some(error),
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<InvalidJournalTransition> for JournalError {
    fn from(error: InvalidJournalTransition) -> Self {
        Self::InvalidTransition(error)
    }
}

impl From<DatabaseError> for JournalError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl WorkspaceDatabase {
    pub(crate) fn register_journal(
        &mut self,
        registration: JournalRegistration,
    ) -> Result<ManagedJournal, JournalError> {
        validate_registration(&registration)?;
        let mut steps = std::collections::BTreeMap::new();
        for step in &registration.steps {
            serde_json::to_string(&step.target).map_err(|_| JournalError::InvalidRegistration)?;
            steps.insert(
                step.step_key.clone(),
                JournalStepRow {
                    step_key: step.step_key.clone(),
                    kind: step.kind.clone(),
                    target_json: serde_json::to_string(&step.target)
                        .map_err(|_| JournalError::InvalidRegistration)?,
                    authorization_generation: step.authorization_generation,
                    before_fingerprint: step.before_fingerprint.map(|fp| fp.to_vec()),
                    after_fingerprint: None,
                },
            );
        }
        let epoch = registration.store_epoch.clone();
        let row = JournalRow {
            journal_id: registration.journal_id.clone(),
            kind: registration.kind.clone(),
            store_epoch: registration.store_epoch,
            status: status_name(JournalStatus::Prepared).to_owned(),
            before_fingerprint: registration.before_fingerprint.map(|fp| fp.to_vec()),
            after_fingerprint: None,
            steps,
        };
        let journal_id = registration.journal_id;
        self.transact::<ManagedJournal, JournalError>(|data| {
            if !store_epoch_is_current(data, &epoch).map_err(JournalError::Database)? {
                return Err(JournalError::StoreEpochConflict);
            }
            if data.journals.contains_key(&journal_id) {
                return Err(JournalError::JournalIdConflict);
            }
            data.journals.insert(journal_id.clone(), row);
            decode_managed(
                data.journals
                    .get(&journal_id)
                    .ok_or(JournalError::CorruptRecord)?,
            )
        })
    }

    pub(crate) fn journal(&self, journal_id: &str) -> Result<Option<ManagedJournal>, JournalError> {
        self.state
            .journals
            .get(journal_id)
            .map(decode_managed)
            .transpose()
    }

    pub(crate) fn unfinished_journals(&self) -> Result<Vec<ManagedJournal>, JournalError> {
        self.state
            .journals
            .values()
            .filter(|row| parse_status(&row.status).is_ok_and(|status| !status.is_terminal()))
            .map(decode_managed)
            .collect()
    }

    pub(crate) fn transition_journal(
        &mut self,
        journal_id: &str,
        next: JournalStatus,
        after_fingerprint: Option<[u8; 32]>,
    ) -> Result<ManagedJournal, JournalError> {
        if after_fingerprint.is_some() && !next.is_terminal() {
            return Err(JournalError::InvalidTransitionFacts);
        }
        let journal_id = journal_id.to_owned();
        self.transact::<ManagedJournal, JournalError>(|data| {
            let row = data
                .journals
                .get(&journal_id)
                .cloned()
                .ok_or(JournalError::UnknownJournal)?;
            let current = decode_managed(&row)?;
            if !store_epoch_is_current(data, &current.store_epoch)
                .map_err(JournalError::Database)?
            {
                return Err(JournalError::StoreEpochConflict);
            }
            let next_status = current.status.transition(next)?;
            let row = data
                .journals
                .get_mut(&journal_id)
                .ok_or(JournalError::CorruptRecord)?;
            row.status = status_name(next_status).to_owned();
            if let Some(fingerprint) = after_fingerprint {
                row.after_fingerprint = Some(fingerprint.to_vec());
            }
            decode_managed(
                data.journals
                    .get(&journal_id)
                    .ok_or(JournalError::CorruptRecord)?,
            )
        })
    }

    pub(crate) fn record_step_after(
        &mut self,
        journal_id: &str,
        step_key: &str,
        after_fingerprint: [u8; 32],
    ) -> Result<JournalStep, JournalError> {
        let journal_id = journal_id.to_owned();
        let step_key = step_key.to_owned();
        self.transact::<JournalStep, JournalError>(|data| {
            let row = data
                .journals
                .get(&journal_id)
                .cloned()
                .ok_or(JournalError::UnknownJournal)?;
            let journal = decode_managed(&row)?;
            if !store_epoch_is_current(data, &journal.store_epoch)
                .map_err(JournalError::Database)?
            {
                return Err(JournalError::StoreEpochConflict);
            }
            if journal.status.is_terminal() {
                return Err(JournalError::JournalFinalized);
            }
            let existing = journal
                .steps
                .iter()
                .find(|step| step.step_key == step_key)
                .cloned()
                .ok_or(JournalError::UnknownStep)?;
            if let Some(existing_fingerprint) = existing.after_fingerprint {
                if existing_fingerprint != after_fingerprint {
                    return Err(JournalError::StepOutcomeConflict);
                }
                return Ok(existing);
            }
            let row = data
                .journals
                .get_mut(&journal_id)
                .and_then(|row| row.steps.get_mut(&step_key))
                .ok_or(JournalError::CorruptRecord)?;
            row.after_fingerprint = Some(after_fingerprint.to_vec());
            Ok(JournalStep {
                after_fingerprint: Some(after_fingerprint),
                ..existing
            })
        })
    }
}

fn valid_target(target: &Value) -> bool {
    target.is_object()
        && target
            .get("version")
            .and_then(Value::as_u64)
            .is_some_and(|version| version > 0)
}

fn validate_registration(registration: &JournalRegistration) -> Result<(), JournalError> {
    if registration.journal_id.is_empty()
        || registration.kind.is_empty()
        || registration.store_epoch.is_empty()
        || registration.steps.is_empty()
    {
        return Err(JournalError::InvalidRegistration);
    }
    let mut step_keys = BTreeSet::new();
    for step in &registration.steps {
        if step.step_key.is_empty()
            || step.kind.is_empty()
            || !valid_target(&step.target)
            || i64::try_from(step.authorization_generation).is_err()
            || !step_keys.insert(&step.step_key)
        {
            return Err(JournalError::InvalidRegistration);
        }
    }
    Ok(())
}

fn decode_managed(row: &JournalRow) -> Result<ManagedJournal, JournalError> {
    let status = parse_status(&row.status)?;
    let mut steps = row
        .steps
        .values()
        .map(decode_step)
        .collect::<Result<Vec<_>, _>>()?;
    steps.sort_by(|left, right| left.step_key.cmp(&right.step_key));
    Ok(ManagedJournal {
        journal_id: row.journal_id.clone(),
        kind: row.kind.clone(),
        store_epoch: row.store_epoch.clone(),
        status,
        before_fingerprint: decode_fingerprint(&row.before_fingerprint)?,
        after_fingerprint: decode_fingerprint(&row.after_fingerprint)?,
        steps,
    })
}

fn decode_step(row: &JournalStepRow) -> Result<JournalStep, JournalError> {
    let target: Value =
        serde_json::from_str(&row.target_json).map_err(|_| JournalError::CorruptRecord)?;
    if !valid_target(&target) {
        return Err(JournalError::CorruptRecord);
    }
    Ok(JournalStep {
        step_key: row.step_key.clone(),
        kind: row.kind.clone(),
        target,
        authorization_generation: row.authorization_generation,
        before_fingerprint: decode_fingerprint(&row.before_fingerprint)?,
        after_fingerprint: decode_fingerprint(&row.after_fingerprint)?,
    })
}

fn decode_fingerprint(bytes: &Option<Vec<u8>>) -> Result<Option<[u8; 32]>, JournalError> {
    bytes
        .as_ref()
        .map(|bytes| {
            <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| JournalError::CorruptRecord)
        })
        .transpose()
}

const fn status_name(status: JournalStatus) -> &'static str {
    match status {
        JournalStatus::Prepared => "Prepared",
        JournalStatus::Applying => "Applying",
        JournalStatus::Committing => "Committing",
        JournalStatus::Committed => "Committed",
        JournalStatus::RollingBack => "RollingBack",
        JournalStatus::RolledBack => "RolledBack",
        JournalStatus::Failed => "Failed",
        JournalStatus::NeedsAttention => "NeedsAttention",
    }
}

fn parse_status(status: &str) -> Result<JournalStatus, JournalError> {
    match status {
        "Prepared" => Ok(JournalStatus::Prepared),
        "Applying" => Ok(JournalStatus::Applying),
        "Committing" => Ok(JournalStatus::Committing),
        "Committed" => Ok(JournalStatus::Committed),
        "RollingBack" => Ok(JournalStatus::RollingBack),
        "RolledBack" => Ok(JournalStatus::RolledBack),
        "Failed" => Ok(JournalStatus::Failed),
        "NeedsAttention" => Ok(JournalStatus::NeedsAttention),
        _ => Err(JournalError::CorruptRecord),
    }
}

#[cfg(test)]
mod journal_tests {
    use serde_json::json;

    use super::*;
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::test_support::app_paths;

    fn registration() -> JournalRegistration {
        JournalRegistration {
            journal_id: "journal-a".into(),
            kind: "replace".into(),
            store_epoch: "epoch-a".into(),
            before_fingerprint: Some([1; 32]),
            steps: vec![JournalStepRegistration {
                step_key: "step-a".into(),
                kind: "replace".into(),
                target: json!({"version": 1}),
                authorization_generation: 1,
                before_fingerprint: Some([2; 32]),
            }],
        }
    }

    #[test]
    fn journal_round_trips_transitions_and_step_idempotence() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = WorkspaceDatabase::open(&app_paths(&temp)).unwrap();
        store
            .begin_run(
                "epoch-a",
                RunMarker {
                    run_id: "run-a".into(),
                    process_id: 1,
                    process_created_at_ms: 1,
                },
            )
            .unwrap();
        let journal = store.register_journal(registration()).unwrap();
        assert_eq!(journal.status, JournalStatus::Prepared);
        assert_eq!(store.unfinished_journals().unwrap().len(), 1);
        assert!(matches!(
            store.register_journal(registration()),
            Err(JournalError::JournalIdConflict)
        ));
        let applying = store
            .transition_journal("journal-a", JournalStatus::Applying, None)
            .unwrap();
        assert_eq!(applying.status, JournalStatus::Applying);
        assert_eq!(
            store
                .record_step_after("journal-a", "step-a", [9; 32])
                .unwrap()
                .after_fingerprint,
            Some([9; 32])
        );
        assert_eq!(
            store
                .record_step_after("journal-a", "step-a", [9; 32])
                .unwrap()
                .after_fingerprint,
            Some([9; 32])
        );
        assert!(matches!(
            store.record_step_after("journal-a", "step-a", [8; 32]),
            Err(JournalError::StepOutcomeConflict)
        ));
        store
            .transition_journal("journal-a", JournalStatus::Committing, None)
            .unwrap();
        let committed = store
            .transition_journal("journal-a", JournalStatus::Committed, Some([3; 32]))
            .unwrap();
        assert_eq!(committed.status, JournalStatus::Committed);
        assert!(store.unfinished_journals().unwrap().is_empty());
        assert!(matches!(
            store.record_step_after("journal-a", "step-a", [9; 32]),
            Err(JournalError::JournalFinalized)
        ));
    }

    #[test]
    fn stale_epoch_journal_writes_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = WorkspaceDatabase::open(&app_paths(&temp)).unwrap();
        store
            .begin_run(
                "epoch-a",
                RunMarker {
                    run_id: "run-a".into(),
                    process_id: 1,
                    process_created_at_ms: 1,
                },
            )
            .unwrap();
        let mut registration = registration();
        registration.store_epoch = "epoch-old".into();
        assert!(matches!(
            store.register_journal(registration),
            Err(JournalError::StoreEpochConflict)
        ));
    }
}
