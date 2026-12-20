//! `ViewState` 的唯一 SQLite 读写通道与生命周期作用域清理。

use std::fmt;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::Deserialize;
use slterm_sidebar::SideViewState;
use slterm_workspace::{
    ProjectId, SideViewId, ViewKey, ViewKeyError, ViewState, ViewStateError, ViewStateRecovery,
    ViewStateRegistry, ViewStateScope,
};

use super::database::DatabaseError;
use super::workspace::WorkspaceDatabase;

/// 已从规范 DTO 恢复的视图状态及其单调存储 revision。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoredViewState {
    pub(crate) state: ViewState,
    pub(crate) revision: u64,
}

/// 视图状态读写失败；不向展示层暴露 SQL、路径或状态内容。
#[derive(Debug)]
pub(crate) enum ViewStateStoreError {
    ViewKey(ViewKeyError),
    ViewState(ViewStateError),
    CorruptRecord,
    RevisionExhausted,
    Database(DatabaseError),
}

impl fmt::Display for ViewStateStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ViewKey(_) => "ViewState 的 ViewKey 编码失败",
            Self::ViewState(error) => return fmt::Display::fmt(error, formatter),
            Self::CorruptRecord => "ViewState 持久记录不一致",
            Self::RevisionExhausted => "ViewState revision 已耗尽",
            Self::Database(_) => "ViewState 数据库操作失败",
        })
    }
}

impl std::error::Error for ViewStateStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ViewKey(error) => Some(error),
            Self::ViewState(error) => Some(error),
            Self::Database(error) => Some(error),
            Self::CorruptRecord | Self::RevisionExhausted => None,
        }
    }
}

impl From<ViewKeyError> for ViewStateStoreError {
    fn from(error: ViewKeyError) -> Self {
        Self::ViewKey(error)
    }
}

impl From<ViewStateError> for ViewStateStoreError {
    fn from(error: ViewStateError) -> Self {
        Self::ViewState(error)
    }
}

impl From<DatabaseError> for ViewStateStoreError {
    fn from(error: DatabaseError) -> Self {
        Self::Database(error)
    }
}

impl From<rusqlite::Error> for ViewStateStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(DatabaseError::from(error))
    }
}

impl WorkspaceDatabase {
    /// 原子写入规范 ViewKey、ViewState 与推导作用域，并返回新的 revision。
    pub(crate) fn save_view_state(
        &mut self,
        key: &ViewKey,
        state: &ViewState,
    ) -> Result<u64, ViewStateStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let revision = save_view_state_in(&transaction, key, state)?;
        transaction.commit()?;
        Ok(revision)
    }

    /// 按精确 ViewKey 恢复单条状态；缺失与读取异常不得混为一谈。
    pub(crate) fn view_state(
        &self,
        key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> Result<Option<StoredViewState>, ViewStateStoreError> {
        view_state_in(&self.database.connection, key, registry)
    }

    /// 读取未修复前的原始状态字节；只供 schema 修复器与隔离删除使用。
    pub(crate) fn raw_view_state(
        &self,
        key: &ViewKey,
    ) -> Result<Option<(String, u64)>, ViewStateStoreError> {
        raw_view_state_in(&self.database.connection, key)
    }

    /// 读取全部视图的持久规范 JSON，供工作区备份逻辑投影使用。
    ///
    /// 调用方只在后台写线程或维护期调用；返回原文，不在此解码。
    pub(crate) fn all_view_states(&self) -> Result<Vec<(String, String)>, ViewStateStoreError> {
        let mut statement = self
            .database
            .connection
            .prepare("SELECT view_key, state_json FROM view_states ORDER BY view_key")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// 删除一个逻辑视图的持久状态，不影响同作用域的其他视图。
    pub(crate) fn delete_view_state(&mut self, key: &ViewKey) -> Result<bool, ViewStateStoreError> {
        let key_json = key.to_canonical_json()?;
        let changed = self
            .database
            .connection
            .execute("DELETE FROM view_states WHERE view_key = ?1", [&key_json])?;
        Ok(changed == 1)
    }

    /// 项目作用域记录与 Nav／Explorer 对应分区在同一事务内清理。
    pub(crate) fn delete_project_view_states(
        &mut self,
        project_id: ProjectId,
        registry: &ViewStateRegistry,
    ) -> Result<usize, ViewStateStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted =
            delete_project_view_states_in_transaction(&transaction, project_id, registry, None)?;
        transaction.commit()?;
        Ok(deleted)
    }

    /// AgentRoot 只清理 AgentFiles 对应根分区，缺失身份不推进 revision。
    pub(crate) fn delete_agent_root_view_states(
        &mut self,
        agent_root_id: slterm_settings::AgentRootId,
        registry: &ViewStateRegistry,
    ) -> Result<bool, ViewStateStoreError> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = ViewKey::SideView {
            side_view_id: SideViewId::AgentFiles,
        };
        let stored = match view_state_in(&transaction, &key, registry) {
            Ok(Some(stored)) => stored,
            Ok(None) => return Ok(false),
            // 旧版根身份没有可删除分区；显式保存时以新版本覆盖。
            Err(ViewStateStoreError::ViewState(ViewStateError::OutdatedVersion)) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let mut state = SideViewState::from_view_state(SideViewId::AgentFiles, stored.state)
            .map_err(|_| ViewStateStoreError::CorruptRecord)?;
        if !state.remove_agent_root(agent_root_id) {
            return Ok(false);
        }
        save_view_state_in(&transaction, &key, &state.to_view_state(registry)?)?;
        transaction.commit()?;
        Ok(true)
    }
}

/// 在调用方事务内清理项目作用域与 Nav／Explorer 分区；事务所有者统一提交或回滚。
pub(super) fn delete_project_view_states_in_transaction(
    connection: &Connection,
    project_id: ProjectId,
    registry: &ViewStateRegistry,
    archive_dir: Option<&Path>,
) -> Result<usize, ViewStateStoreError> {
    let scope = scope_text(ViewStateScope::Project(project_id));
    let deleted = connection.execute("DELETE FROM view_states WHERE scope = ?1", [scope])?;
    for side_view_id in [
        SideViewId::Nav,
        SideViewId::Explorer,
        SideViewId::AgentHistory,
    ] {
        let key = ViewKey::SideView { side_view_id };
        let stored = match view_state_in(connection, &key, registry) {
            Ok(stored) => stored,
            // 旧版状态按无记录处理，项目清理不把版本升级当作损坏。
            Err(ViewStateStoreError::ViewState(ViewStateError::OutdatedVersion)) => continue,
            Err(error) => {
                let Some((raw, _)) = raw_view_state_in(connection, &key)? else {
                    return Err(error);
                };
                match ViewState::recover_canonical_json(&raw, &key, registry) {
                    ViewStateRecovery::Repaired(state) => {
                        crate::audit::record(crate::audit::AuditEvent::new(
                            "view_state_repair",
                            "project_cleanup",
                            crate::audit::AuditResult::Ok,
                        ));
                        let state = remove_project_from_side_view_state(
                            side_view_id,
                            &state,
                            project_id,
                            registry,
                        )?
                        .unwrap_or(state);
                        save_view_state_in(connection, &key, &state)?;
                        continue;
                    }
                    ViewStateRecovery::Unrepairable => {
                        archive_unrepairable_view_state(connection, archive_dir, &key, &raw)?;
                        continue;
                    }
                    _ => return Err(error),
                }
            }
        };
        let Some(stored) = stored else {
            continue;
        };
        if let Some(state) =
            remove_project_from_side_view_state(side_view_id, &stored.state, project_id, registry)?
        {
            save_view_state_in(connection, &key, &state)?;
        }
    }
    Ok(deleted)
}

/// 无法修复的记录在删除前尽力归档原始字节；归档失败不阻断清理。
fn archive_unrepairable_view_state(
    connection: &Connection,
    archive_dir: Option<&Path>,
    key: &ViewKey,
    raw: &str,
) -> Result<(), ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let archived = archive_dir.is_some_and(|directory| {
        let body = serde_json::json!({
            "view_key": key_json,
            "state_json": raw,
        });
        std::fs::create_dir_all(directory).is_ok()
            && crate::atomic_file::write(
                &directory.join(format!("view-state-{}.json", uuid::Uuid::now_v7())),
                body.to_string().as_bytes(),
            )
            .is_ok()
    });
    crate::audit::record(crate::audit::AuditEvent::new(
        "view_state_archive_delete",
        "project_cleanup",
        if archived {
            crate::audit::AuditResult::Ok
        } else {
            crate::audit::AuditResult::Error
        },
    ));
    connection.execute("DELETE FROM view_states WHERE view_key = ?1", [&key_json])?;
    Ok(())
}

/// 从应用级 SideView 待写副本移除同一项目分区，保持与事务内磁盘清理一致。
pub(super) fn remove_project_from_side_view_state(
    side_view_id: SideViewId,
    state: &ViewState,
    project_id: ProjectId,
    registry: &ViewStateRegistry,
) -> Result<Option<ViewState>, ViewStateStoreError> {
    let mut side_state = SideViewState::from_view_state(side_view_id, state.clone())
        .map_err(|_| ViewStateStoreError::CorruptRecord)?;
    if !side_state.remove_project(project_id) {
        return Ok(None);
    }
    Ok(Some(side_state.to_view_state(registry)?))
}

/// 在调用方事务内保存；事务所有者统一决定提交或整体回滚。
pub(super) fn save_view_state_in(
    connection: &Connection,
    key: &ViewKey,
    state: &ViewState,
) -> Result<u64, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let scope = scope_text(state.scope(key)?);
    let state_json = state.to_canonical_json()?;
    let dto_version = envelope_version(&state_json)
        .ok_or(ViewStateError::InvalidStructure)
        .map_err(ViewStateStoreError::from)?;
    let stored_dto_version = i64::try_from(dto_version)
        .map_err(|_| ViewStateStoreError::ViewState(ViewStateError::UnsupportedVersion))?;
    let existing = connection
        .query_row(
            "SELECT dto_version, state_json, revision, scope FROM view_states WHERE view_key = ?1",
            [&key_json],
            |row| Ok(decode_existing_record(row)),
        )
        .optional()?
        .transpose()?;
    if let Some((existing_version, existing_json, existing_revision, existing_scope)) = existing {
        let existing_version =
            u64::try_from(existing_version).map_err(|_| ViewStateStoreError::CorruptRecord)?;
        if existing_version > dto_version
            || envelope_version(&existing_json).is_some_and(|version| version > dto_version)
        {
            return Err(ViewStateError::UnsupportedVersion.into());
        }
        if envelope_version(&existing_json) != Some(existing_version) || existing_scope != scope {
            return Err(ViewStateStoreError::CorruptRecord);
        }
        let current =
            u64::try_from(existing_revision).map_err(|_| ViewStateStoreError::CorruptRecord)?;
        let revision = current
            .checked_add(1)
            .ok_or(ViewStateStoreError::RevisionExhausted)?;
        let stored_revision =
            i64::try_from(revision).map_err(|_| ViewStateStoreError::RevisionExhausted)?;
        let changed = connection.execute(
            "UPDATE view_states \
             SET dto_version = ?2, state_json = ?3, revision = ?4, scope = ?5 \
             WHERE view_key = ?1",
            params![
                key_json,
                stored_dto_version,
                state_json,
                stored_revision,
                scope
            ],
        )?;
        if changed != 1 {
            return Err(ViewStateStoreError::CorruptRecord);
        }
        Ok(revision)
    } else {
        connection.execute(
            "INSERT INTO view_states (view_key, dto_version, state_json, revision, scope) \
             VALUES (?1, ?2, ?3, 0, ?4)",
            params![key_json, stored_dto_version, state_json, scope],
        )?;
        Ok(0)
    }
}

fn raw_view_state_in(
    connection: &Connection,
    key: &ViewKey,
) -> Result<Option<(String, u64)>, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let raw = connection
        .query_row(
            "SELECT dto_version, state_json, revision, scope FROM view_states WHERE view_key = ?1",
            [&key_json],
            |row| Ok(decode_record(row)),
        )
        .optional()?
        .transpose()?;
    raw.map(
        |(stored_version, state_json, stored_revision, stored_scope)| {
            if envelope_version(&state_json).is_some() {
                validate_view_state_columns(
                    key,
                    stored_version,
                    &state_json,
                    stored_revision,
                    &stored_scope,
                )?;
            }
            let revision =
                u64::try_from(stored_revision).map_err(|_| ViewStateStoreError::CorruptRecord)?;
            Ok((state_json, revision))
        },
    )
    .transpose()
}

fn validate_view_state_columns(
    key: &ViewKey,
    stored_version: i64,
    state_json: &str,
    stored_revision: i64,
    stored_scope: &str,
) -> Result<(), ViewStateStoreError> {
    let stored_version =
        u64::try_from(stored_version).map_err(|_| ViewStateStoreError::CorruptRecord)?;
    let _ = u64::try_from(stored_revision).map_err(|_| ViewStateStoreError::CorruptRecord)?;
    let scope = match key.project_id() {
        Some(project_id) => scope_text(ViewStateScope::Project(project_id)),
        None => scope_text(ViewStateScope::Application),
    };
    if envelope_version(state_json) != Some(stored_version) || stored_scope != scope {
        return Err(ViewStateStoreError::CorruptRecord);
    }
    Ok(())
}

/// 在调用方连接或事务内读取，保持缺失、损坏与版本错误边界一致。
fn view_state_in(
    connection: &Connection,
    key: &ViewKey,
    registry: &ViewStateRegistry,
) -> Result<Option<StoredViewState>, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let raw = connection
        .query_row(
            "SELECT dto_version, state_json, revision, scope \
             FROM view_states WHERE view_key = ?1",
            [&key_json],
            |row| Ok(decode_record(row)),
        )
        .optional()?
        .transpose()?;
    let Some((stored_version, state_json, stored_revision, stored_scope)) = raw else {
        return Ok(None);
    };
    if envelope_version(&state_json).is_none() {
        return Err(ViewStateError::InvalidStructure.into());
    }
    validate_view_state_columns(
        key,
        stored_version,
        &state_json,
        stored_revision,
        &stored_scope,
    )?;
    let revision =
        u64::try_from(stored_revision).map_err(|_| ViewStateStoreError::CorruptRecord)?;
    let state = ViewState::from_canonical_json(&state_json, key, registry)?;
    if scope_text(state.scope(key)?) != stored_scope {
        return Err(ViewStateStoreError::CorruptRecord);
    }
    Ok(Some(StoredViewState { state, revision }))
}

#[derive(Deserialize)]
struct ViewStateEnvelope {
    version: u64,
}

fn decode_existing_record(
    row: &Row<'_>,
) -> Result<(i64, String, i64, String), ViewStateStoreError> {
    Ok((
        required(row, 0)?,
        required(row, 1)?,
        required(row, 2)?,
        required(row, 3)?,
    ))
}

fn decode_record(row: &Row<'_>) -> Result<(i64, String, i64, String), ViewStateStoreError> {
    Ok((
        required(row, 0)?,
        required(row, 1)?,
        required(row, 2)?,
        required(row, 3)?,
    ))
}

fn required<T: rusqlite::types::FromSql>(
    row: &Row<'_>,
    index: usize,
) -> Result<T, ViewStateStoreError> {
    row.get(index)
        .map_err(|_| ViewStateStoreError::CorruptRecord)
}

/// 存储版本列必须与规范 DTO 自带版本一致，不能形成第二份版本事实。
fn envelope_version(state_json: &str) -> Option<u64> {
    serde_json::from_str::<ViewStateEnvelope>(state_json)
        .ok()
        .map(|envelope| envelope.version)
}

fn scope_text(scope: ViewStateScope) -> String {
    match scope {
        ViewStateScope::Project(project_id) => format!("project:{project_id}"),
        ViewStateScope::Application => "application".to_owned(),
    }
}

#[cfg(test)]
mod view_state_store_tests {
    use std::str::FromStr;

    use rusqlite::params;
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use slterm_path::AppPaths;
    use slterm_sidebar::side_view_state_schema;
    use slterm_workspace::{SideViewId, ViewKeyKind, ViewStateSchema};
    use tempfile::TempDir;

    use super::*;

    const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
    const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
    const ROOT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
    const ROOT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d";

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TestState {
        persistent: bool,
        position: u64,
    }

    fn decode_test_state(
        _key: &ViewKey,
        text: &str,
    ) -> Result<Value, slterm_workspace::ViewStateDecodeError> {
        use slterm_workspace::ViewStateDecodeError::Invalid;

        let state: TestState = serde_json::from_str(text).map_err(|_| Invalid)?;
        serde_json::to_value(state).map_err(|_| Invalid)
    }

    fn registry() -> ViewStateRegistry {
        ViewStateRegistry::new(
            &[
                ViewKeyKind::SideView,
                ViewKeyKind::Settings,
                ViewKeyKind::AppSettingsOverlay,
            ]
            .map(|kind| ViewStateSchema::new(kind, decode_test_state)),
        )
        .unwrap()
    }

    fn cleanup_registry() -> ViewStateRegistry {
        ViewStateRegistry::new(&[
            side_view_state_schema(),
            ViewStateSchema::new(ViewKeyKind::Settings, decode_test_state),
            ViewStateSchema::new(ViewKeyKind::AppSettingsOverlay, decode_test_state),
        ])
        .unwrap()
    }

    fn cleanup_side_state(view: SideViewId, value: Value) -> ViewState {
        ViewState::new(
            &ViewKey::SideView { side_view_id: view },
            value,
            &cleanup_registry(),
        )
        .unwrap()
    }

    fn nav_partitions() -> Value {
        json!({
            "projects": [
                {"project_id": PROJECT_A, "expanded": true},
                {"project_id": PROJECT_B, "expanded": false}
            ],
            "scroll": 12.0
        })
    }

    fn explorer_partitions() -> Value {
        json!({
            "projects": [
                {
                    "project_id": PROJECT_A,
                    "expanded": ["src"],
                    "current_row": "src/main.rs",
                    "scroll": 24.0
                },
                {
                    "project_id": PROJECT_B,
                    "expanded": ["docs"],
                    "current_row": null,
                    "scroll": 48.0
                }
            ]
        })
    }

    fn agent_partitions() -> Value {
        json!({
            "version": 2,
            "roots": [
                {"agent_root_id": ROOT_A, "root_path": "C:/agents/a", "expanded": true, "directories": ["skills"]},
                {"agent_root_id": ROOT_B, "root_path": "C:/agents/b", "expanded": false, "directories": []}
            ],
            "current_row": {"agent_root_id": ROOT_A, "root_path": "C:/agents/a", "path": "skills/run.md"},
            "scroll": 36.0
        })
    }

    fn fixture(temp: &TempDir) -> AppPaths {
        AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
    }

    fn project_id(text: &str) -> ProjectId {
        ProjectId::from_str(text).unwrap()
    }

    fn side_view_key() -> ViewKey {
        ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        }
    }

    fn settings_key(project: &str) -> ViewKey {
        ViewKey::Settings {
            project_id: project_id(project),
        }
    }

    fn state(key: &ViewKey, position: u64) -> ViewState {
        ViewState::new(
            key,
            json!({"persistent":true,"position":position}),
            &registry(),
        )
        .unwrap()
    }

    fn stored(state: ViewState, revision: u64) -> Option<StoredViewState> {
        Some(StoredViewState { state, revision })
    }

    fn insert_raw(
        store: &WorkspaceDatabase,
        key: &ViewKey,
        dto_version: i64,
        state_json: &str,
        revision: i64,
        scope: &str,
    ) {
        store
            .database
            .connection
            .execute(
                "INSERT INTO view_states (view_key, dto_version, state_json, revision, scope) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    key.to_canonical_json().unwrap(),
                    dto_version,
                    state_json,
                    revision,
                    scope
                ],
            )
            .unwrap();
    }

    /// 规范字节、作用域与 revision 一同持久化，重开后恢复同一 ViewKey 状态。
    #[test]
    fn view_state_store_round_trips_canonical_record_and_revisions() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let initial = state(&side_view_key(), 7);

        assert_eq!(store.save_view_state(&key, &initial).unwrap(), 0);
        assert_eq!(
            store.view_state(&key, &registry()).unwrap(),
            stored(initial.clone(), 0)
        );
        let raw = store
            .database
            .connection
            .query_row(
                "SELECT view_key, dto_version, state_json, revision, scope \
             FROM view_states WHERE view_key = ?1",
                [key.to_canonical_json().unwrap()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(raw.0, key.to_canonical_json().unwrap());
        assert_eq!(raw.1, 1);
        assert_eq!(raw.2, initial.to_canonical_json().unwrap());
        assert_eq!(raw.3, 0);
        assert_eq!(raw.4, "application");

        let updated = state(&side_view_key(), 8);
        assert_eq!(store.save_view_state(&key, &updated).unwrap(), 1);
        drop(store);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(
            store.view_state(&key, &registry()).unwrap(),
            stored(updated, 1)
        );
    }

    /// ViewState 与 ViewKey 类型不匹配时拒写，不能形成错绑记录。
    #[test]
    fn view_state_store_rejects_key_mismatch_without_writing() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let mismatched = state(&ViewKey::AppSettingsOverlay, 7);

        assert!(matches!(
            store.save_view_state(&key, &mismatched),
            Err(ViewStateStoreError::ViewState(ViewStateError::KeyMismatch))
        ));
        assert_eq!(store.view_state(&key, &registry()).unwrap(), None);
    }

    /// 版本列、规范 DTO、ViewKey 与作用域必须一致；异常记录不被静默删除。
    #[test]
    fn view_state_store_load_distinguishes_corruption_and_unsupported_version() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let valid = state(&side_view_key(), 7).to_canonical_json().unwrap();
        let mismatched = state(&ViewKey::AppSettingsOverlay, 7)
            .to_canonical_json()
            .unwrap();
        let future = r#"{"kind":"side_view","state":{"persistent":true,"position":7},"version":2}"#;

        insert_raw(&store, &key, 1, &valid, 0, "project:orphan");
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::CorruptRecord)
        ));
        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET scope = 'application', dto_version = 2 WHERE view_key = ?1",
                [key.to_canonical_json().unwrap()],
            )
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::CorruptRecord)
        ));
        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET dto_version = 1, state_json = ?2 WHERE view_key = ?1",
                params![key.to_canonical_json().unwrap(), mismatched],
            )
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::ViewState(ViewStateError::KeyMismatch))
        ));
        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET dto_version = 2, state_json = ?2 WHERE view_key = ?1",
                params![key.to_canonical_json().unwrap(), future],
            )
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::ViewState(
                ViewStateError::UnsupportedVersion
            ))
        ));
        let persisted = store
            .database
            .connection
            .query_row(
                "SELECT dto_version, state_json FROM view_states WHERE view_key = ?1",
                [key.to_canonical_json().unwrap()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(persisted, (2, future.to_owned()));
        for (version, state_json) in [(2, future), (1, future), (2, valid.as_str())] {
            store
                .database
                .connection
                .execute(
                    "UPDATE view_states SET dto_version = ?2, state_json = ?3 WHERE view_key = ?1",
                    params![key.to_canonical_json().unwrap(), version, state_json],
                )
                .unwrap();
            assert!(matches!(
                store.save_view_state(&key, &state(&side_view_key(), 9)),
                Err(ViewStateStoreError::ViewState(
                    ViewStateError::UnsupportedVersion
                ))
            ));
            let after_rejected_save = store
                .database
                .connection
                .query_row(
                    "SELECT dto_version, state_json FROM view_states WHERE view_key = ?1",
                    [key.to_canonical_json().unwrap()],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )
                .unwrap();
            assert_eq!(after_rejected_save, (version, state_json.to_owned()));
        }
    }

    /// 项目清理只删除该项目作用域，应用级与其他项目状态保持可恢复。
    #[test]
    fn view_state_store_scope_deletion_preserves_unrelated_records() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let project_a = settings_key(PROJECT_A);
        let project_b = settings_key(PROJECT_B);
        let application = side_view_key();
        for (key, position) in [(&project_a, 1), (&project_b, 2)] {
            store.save_view_state(key, &state(key, position)).unwrap();
        }
        store
            .save_view_state(
                &application,
                &cleanup_side_state(SideViewId::Nav, nav_partitions()),
            )
            .unwrap();

        assert_eq!(
            store
                .delete_project_view_states(project_id(PROJECT_A), &cleanup_registry())
                .unwrap(),
            1
        );
        assert_eq!(store.view_state(&project_a, &registry()).unwrap(), None);
        assert!(store.view_state(&project_b, &registry()).unwrap().is_some());
        assert!(
            store
                .view_state(&application, &cleanup_registry())
                .unwrap()
                .is_some()
        );

        assert!(store.delete_view_state(&application).unwrap());
        assert!(!store.delete_view_state(&application).unwrap());
        assert!(store.view_state(&project_b, &registry()).unwrap().is_some());
    }

    /// 项目清理在同一入口删除项目作用域并精确更新 Nav／Explorer 分区。
    #[test]
    fn view_state_project_cleanup_preserves_other_side_view_partitions() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let registry = cleanup_registry();
        let project_a = settings_key(PROJECT_A);
        let project_b = settings_key(PROJECT_B);
        store
            .save_view_state(&project_a, &state(&project_a, 1))
            .unwrap();
        store
            .save_view_state(&project_b, &state(&project_b, 2))
            .unwrap();
        let commit_key = ViewKey::SideView {
            side_view_id: SideViewId::Commit,
        };
        let commit = cleanup_side_state(
            SideViewId::Commit,
            json!({
                "changes_collapsed": false,
                "unversioned_collapsed": true,
                "ignored_collapsed": false,
                "show_ignored": true,
                "scroll": 8.0
            }),
        );
        for (key, state) in [
            (
                side_view_key(),
                cleanup_side_state(SideViewId::Nav, nav_partitions()),
            ),
            (
                ViewKey::SideView {
                    side_view_id: SideViewId::Explorer,
                },
                cleanup_side_state(SideViewId::Explorer, explorer_partitions()),
            ),
            (
                ViewKey::SideView {
                    side_view_id: SideViewId::AgentHistory,
                },
                cleanup_side_state(
                    SideViewId::AgentHistory,
                    json!({
                        "version": 1,
                        "projects": [
                            {"project_id": PROJECT_A, "expanded": true},
                            {"project_id": PROJECT_B, "expanded": false}
                        ],
                        "paths": [],
                        "path_unknown_expanded": false,
                        "scroll": 4.0
                    }),
                ),
            ),
            (commit_key.clone(), commit.clone()),
        ] {
            store.save_view_state(&key, &state).unwrap();
        }

        assert_eq!(
            store
                .delete_project_view_states(project_id(PROJECT_A), &registry)
                .unwrap(),
            1
        );
        assert_eq!(store.view_state(&project_a, &registry).unwrap(), None);
        assert_eq!(
            store.view_state(&project_b, &registry).unwrap(),
            stored(state(&project_b, 2), 0)
        );
        for (view, partition_field) in [
            (SideViewId::Nav, "projects"),
            (SideViewId::Explorer, "projects"),
            (SideViewId::AgentHistory, "projects"),
        ] {
            let key = ViewKey::SideView { side_view_id: view };
            let stored = store.view_state(&key, &registry).unwrap().unwrap();
            assert_eq!(stored.revision, 1);
            assert_eq!(
                stored.state.state()[partition_field]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                stored.state.state()[partition_field][0]["project_id"],
                json!(PROJECT_B)
            );
        }
        assert_eq!(
            store.view_state(&commit_key, &registry).unwrap(),
            stored(commit, 0)
        );

        let before_repeat = [SideViewId::Nav, SideViewId::Explorer].map(|side_view_id| {
            let key = ViewKey::SideView { side_view_id };
            let state = store.view_state(&key, &registry).unwrap();
            (key, state)
        });
        assert_eq!(
            store
                .delete_project_view_states(project_id(PROJECT_A), &registry)
                .unwrap(),
            0
        );
        for (key, state) in before_repeat {
            assert_eq!(store.view_state(&key, &registry).unwrap(), state);
        }
    }

    /// AgentRoot 清理保留其他根，清除被删根当前行且空操作不推进 revision。
    #[test]
    fn view_state_agent_root_cleanup_is_precise_and_idempotent() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let registry = cleanup_registry();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::AgentFiles,
        };
        store
            .save_view_state(
                &key,
                &cleanup_side_state(SideViewId::AgentFiles, agent_partitions()),
            )
            .unwrap();
        let root_a = slterm_settings::AgentRootId::from_str(ROOT_A).unwrap();

        assert!(
            store
                .delete_agent_root_view_states(root_a, &registry)
                .unwrap()
        );
        let cleaned = store.view_state(&key, &registry).unwrap().unwrap();
        assert_eq!(cleaned.revision, 1);
        assert_eq!(cleaned.state.state()["roots"].as_array().unwrap().len(), 1);
        assert_eq!(
            cleaned.state.state()["roots"][0]["agent_root_id"],
            json!(ROOT_B)
        );
        assert_eq!(cleaned.state.state()["current_row"], Value::Null);
        assert_eq!(cleaned.state.state()["scroll"], json!(36.0));

        assert!(
            !store
                .delete_agent_root_view_states(root_a, &registry)
                .unwrap()
        );
        assert_eq!(store.view_state(&key, &registry).unwrap(), Some(cleaned));
    }

    /// 旧版 AgentFiles 根身份没有可删除分区；读取按无记录处理且不改写。
    #[test]
    fn view_state_agent_root_cleanup_ignores_outdated_root_identity() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let registry = cleanup_registry();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::AgentFiles,
        };
        let envelope = format!(
            r#"{{"key":{},"kind":"side_view","state":{{"roots":[],"current_row":null,"scroll":0.0}},"version":1}}"#,
            key.to_canonical_json().unwrap()
        );
        insert_raw(&store, &key, 1, &envelope, 0, "application");
        let root_a = slterm_settings::AgentRootId::from_str(ROOT_A).unwrap();

        assert!(
            !store
                .delete_agent_root_view_states(root_a, &registry)
                .unwrap()
        );
        let persisted = store
            .database
            .connection
            .query_row(
                "SELECT dto_version, state_json FROM view_states WHERE view_key = ?1",
                [key.to_canonical_json().unwrap()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(persisted, (1, envelope.to_owned()));
    }

    /// 项目作用域删除后的任一分区更新失败，整个清理事务必须回滚且可重试。
    #[test]
    fn view_state_project_cleanup_rolls_back_every_change_on_failure() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let registry = cleanup_registry();
        let project_a = settings_key(PROJECT_A);
        let nav_key = side_view_key();
        let nav = cleanup_side_state(SideViewId::Nav, nav_partitions());
        let explorer_key = ViewKey::SideView {
            side_view_id: SideViewId::Explorer,
        };
        let explorer = cleanup_side_state(SideViewId::Explorer, explorer_partitions());
        store
            .save_view_state(&project_a, &state(&project_a, 1))
            .unwrap();
        store.save_view_state(&nav_key, &nav).unwrap();
        store.save_view_state(&explorer_key, &explorer).unwrap();
        store
            .database
            .connection
            .execute_batch(
                "CREATE TRIGGER reject_cleanup_update BEFORE UPDATE ON view_states \
                 WHEN NEW.view_key LIKE '%explorer%' \
                 BEGIN SELECT RAISE(ABORT, 'injected cleanup failure'); END;",
            )
            .unwrap();

        assert!(
            store
                .delete_project_view_states(project_id(PROJECT_A), &registry)
                .is_err()
        );
        assert!(store.view_state(&project_a, &registry).unwrap().is_some());
        assert_eq!(
            store.view_state(&nav_key, &registry).unwrap(),
            stored(nav, 0)
        );
        assert_eq!(
            store.view_state(&explorer_key, &registry).unwrap(),
            stored(explorer, 0)
        );

        store
            .database
            .connection
            .execute_batch("DROP TRIGGER reject_cleanup_update")
            .unwrap();
        assert_eq!(
            store
                .delete_project_view_states(project_id(PROJECT_A), &registry)
                .unwrap(),
            1
        );
        assert_eq!(store.view_state(&project_a, &registry).unwrap(), None);
        let cleaned = store.view_state(&nav_key, &registry).unwrap().unwrap();
        assert_eq!(
            cleaned.state.state()["projects"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            cleaned.state.state()["projects"][0]["project_id"],
            json!(PROJECT_B)
        );
        let cleaned = store.view_state(&explorer_key, &registry).unwrap().unwrap();
        assert_eq!(
            cleaned.state.state()["projects"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            cleaned.state.state()["projects"][0]["project_id"],
            json!(PROJECT_B)
        );
    }

    /// revision 耗尽拒绝覆盖，最后一条已提交状态仍可读取。
    #[test]
    fn view_state_store_revision_exhaustion_preserves_last_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let initial = state(&side_view_key(), 7);
        store.save_view_state(&key, &initial).unwrap();
        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET revision = ?2 WHERE view_key = ?1",
                params![key.to_canonical_json().unwrap(), i64::MAX],
            )
            .unwrap();

        assert!(matches!(
            store.save_view_state(&key, &state(&side_view_key(), 8)),
            Err(ViewStateStoreError::RevisionExhausted)
        ));
        assert_eq!(
            store.view_state(&key, &registry()).unwrap(),
            stored(initial, i64::MAX as u64)
        );
    }

    /// SQLite 非严格列中的错误存储类属于记录损坏，不能伪装成普通 I/O 失败。
    #[test]
    fn view_state_store_rejects_invalid_sqlite_storage_classes() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let initial = state(&side_view_key(), 7);
        let key_json = key.to_canonical_json().unwrap();
        store.save_view_state(&key, &initial).unwrap();

        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET dto_version = 'invalid' WHERE view_key = ?1",
                [&key_json],
            )
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::CorruptRecord)
        ));

        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET dto_version = 1, revision = 'invalid' WHERE view_key = ?1",
                [&key_json],
            )
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::CorruptRecord)
        ));
        assert!(matches!(
            store.save_view_state(&key, &initial),
            Err(ViewStateStoreError::CorruptRecord)
        ));

        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET revision = 0, state_json = 7 WHERE view_key = ?1",
                [&key_json],
            )
            .unwrap();
        // TEXT 亲和列已将整数写成文本 "7"，由核心 DTO 判定结构非法。
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::ViewState(
                ViewStateError::InvalidStructure
            ))
        ));

        store
            .database
            .connection
            .pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        store
            .database
            .connection
            .execute(
                "UPDATE view_states SET state_json = ?2, scope = x'00' WHERE view_key = ?1",
                params![key_json, initial.to_canonical_json().unwrap()],
            )
            .unwrap();
        store
            .database
            .connection
            .pragma_update(None, "ignore_check_constraints", false)
            .unwrap();
        assert!(matches!(
            store.view_state(&key, &registry()),
            Err(ViewStateStoreError::CorruptRecord)
        ));
    }

    /// 注入写失败不破坏已提交记录；故障解除后可重试同一内存状态。
    #[test]
    fn view_state_store_failed_save_preserves_record_and_allows_retry() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let key = side_view_key();
        let initial = state(&side_view_key(), 7);
        let pending = state(&side_view_key(), 8);
        store.save_view_state(&key, &initial).unwrap();
        store
            .database
            .connection
            .execute_batch(
                "CREATE TRIGGER reject_view_state_write BEFORE UPDATE ON view_states \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;",
            )
            .unwrap();

        let result = store.save_view_state(&key, &pending);
        assert!(matches!(result, Err(ViewStateStoreError::Database(_))));
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "ViewState 数据库操作失败");
        assert_eq!(
            store.view_state(&key, &registry()).unwrap(),
            stored(initial, 0)
        );

        store
            .database
            .connection
            .execute_batch("DROP TRIGGER reject_view_state_write")
            .unwrap();
        assert_eq!(store.save_view_state(&key, &pending).unwrap(), 1);
        assert_eq!(
            store.view_state(&key, &registry()).unwrap(),
            stored(pending, 1)
        );
    }
}

#[cfg(test)]
mod view_state_repair_guard_tests {
    use std::str::FromStr;

    use rusqlite::params;
    use slterm_path::AppPaths;
    use slterm_sidebar::side_view_state_schema;
    use slterm_workspace::{
        ProjectId, SideViewId, ViewKey, ViewKeyKind, ViewStateRegistry, ViewStateSchema,
    };

    use super::*;

    fn registry() -> ViewStateRegistry {
        fn decode(
            _: &ViewKey,
            text: &str,
        ) -> Result<serde_json::Value, slterm_workspace::ViewStateDecodeError> {
            serde_json::from_str(text).map_err(|_| slterm_workspace::ViewStateDecodeError::Invalid)
        }
        ViewStateRegistry::new(&[
            side_view_state_schema(),
            ViewStateSchema::new(ViewKeyKind::Settings, decode),
        ])
        .unwrap()
    }

    #[test]
    fn repair_rejects_inconsistent_envelope_columns_without_writing() {
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let raw_state = format!(
            r#"{{"key":{},"kind":"side_view","state":{{"projects":[],"scroll":1.0,"future":true}},"version":1}}"#,
            key.to_canonical_json().unwrap()
        );
        for (dto_version, scope) in [
            (
                1_i64,
                "project:018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".to_owned(),
            ),
            (0_i64, "application".to_owned()),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let paths =
                AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
            let mut store = WorkspaceDatabase::open(&paths).unwrap();
            store
                .database
                .connection
                .execute(
                    "INSERT INTO view_states (view_key, dto_version, state_json, revision, scope) \
                     VALUES (?1, ?2, ?3, 0, ?4)",
                    params![
                        key.to_canonical_json().unwrap(),
                        dto_version,
                        raw_state,
                        scope
                    ],
                )
                .unwrap();
            assert!(matches!(
                store.delete_project_view_states(project, &registry()),
                Err(ViewStateStoreError::CorruptRecord)
            ));
            let stored: (i64, String, String) = store
                .database
                .connection
                .query_row(
                    "SELECT dto_version, state_json, scope FROM view_states WHERE view_key = ?1",
                    [key.to_canonical_json().unwrap()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(stored, (dto_version, raw_state.clone(), scope));
        }
    }
}
