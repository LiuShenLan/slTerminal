//! `ViewState` 的单点读写通道与生命周期作用域清理。

use std::fmt;
use std::path::Path;

use serde::Deserialize;
use slterm_sidebar::SideViewState;
use slterm_workspace::{
    ProjectId, SideViewId, ViewKey, ViewKeyError, ViewState, ViewStateError, ViewStateRecovery,
    ViewStateRegistry, ViewStateScope,
};

use super::database::DatabaseError;
use super::workspace::{ViewStateRow, WorkspaceDatabase, WorkspaceState};

/// 已从规范 DTO 恢复的视图状态及其单调存储 revision。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoredViewState {
    pub(crate) state: ViewState,
    pub(crate) revision: u64,
}

/// 视图状态读写失败；不向展示层暴露存储路径或状态内容。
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
            Self::Database(_) => "ViewState 存储访问失败",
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

impl WorkspaceDatabase {
    /// 原子写入规范 ViewKey、ViewState 与推导作用域，并返回新的 revision。
    pub(crate) fn save_view_state(
        &mut self,
        key: &ViewKey,
        state: &ViewState,
    ) -> Result<u64, ViewStateStoreError> {
        self.transact(|data| save_view_state_in_state(data, key, state))
    }

    /// 按精确 ViewKey 恢复单条状态；缺失与读取异常不得混为一谈。
    pub(crate) fn view_state(
        &self,
        key: &ViewKey,
        registry: &ViewStateRegistry,
    ) -> Result<Option<StoredViewState>, ViewStateStoreError> {
        view_state_in(&self.state, key, registry)
    }

    /// 读取未修复前的原始状态字节；只供 schema 修复器与隔离删除使用。
    pub(crate) fn raw_view_state(
        &self,
        key: &ViewKey,
    ) -> Result<Option<(String, u64)>, ViewStateStoreError> {
        raw_view_state_in(&self.state, key)
    }

    /// 读取全部视图的持久规范 JSON，供工作区备份逻辑投影使用。
    pub(crate) fn all_view_states(&self) -> Result<Vec<(String, String)>, ViewStateStoreError> {
        Ok(self
            .state
            .view_states
            .iter()
            .map(|(key, row)| (key.clone(), row.state_json.clone()))
            .collect())
    }

    /// 删除一个逻辑视图的持久状态，不影响同作用域的其他视图。
    pub(crate) fn delete_view_state(&mut self, key: &ViewKey) -> Result<bool, ViewStateStoreError> {
        let key_json = key.to_canonical_json()?;
        self.transact(|data| Ok(data.view_states.remove(&key_json).is_some()))
    }

    /// 项目作用域记录与 Nav／Explorer 对应分区在同一次提交内清理。
    pub(crate) fn delete_project_view_states(
        &mut self,
        project_id: ProjectId,
        registry: &ViewStateRegistry,
    ) -> Result<usize, ViewStateStoreError> {
        self.transact(|data| delete_project_view_states_in_state(data, project_id, registry, None))
    }

    /// AgentRoot 只清理 AgentFiles 对应根分区，缺失身份不推进 revision。
    pub(crate) fn delete_agent_root_view_states(
        &mut self,
        agent_root_id: slterm_settings::AgentRootId,
        registry: &ViewStateRegistry,
    ) -> Result<bool, ViewStateStoreError> {
        self.transact(|data| {
            let key = ViewKey::SideView {
                side_view_id: SideViewId::AgentFiles,
            };
            let stored = match view_state_in(data, &key, registry) {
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
            save_view_state_in_state(data, &key, &state.to_view_state(registry)?)?;
            Ok(true)
        })
    }
}

/// 在所属事务内清理项目作用域与 Nav／Explorer 分区；错误时调用方整体回滚。
pub(super) fn delete_project_view_states_in_state(
    data: &mut WorkspaceState,
    project_id: ProjectId,
    registry: &ViewStateRegistry,
    archive_dir: Option<&Path>,
) -> Result<usize, ViewStateStoreError> {
    let scope = scope_text(ViewStateScope::Project(project_id));
    let before = data.view_states.len();
    data.view_states.retain(|_, row| row.scope != scope);
    let deleted = before - data.view_states.len();
    for side_view_id in [
        SideViewId::Nav,
        SideViewId::Explorer,
        SideViewId::AgentHistory,
    ] {
        let key = ViewKey::SideView { side_view_id };
        let stored = match view_state_in(data, &key, registry) {
            Ok(stored) => stored,
            // 旧版状态按无记录处理，项目清理不把版本升级当作损坏。
            Err(ViewStateStoreError::ViewState(ViewStateError::OutdatedVersion)) => continue,
            Err(error) => {
                let Some((raw, _)) = raw_view_state_in(data, &key)? else {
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
                        save_view_state_in_state(data, &key, &state)?;
                        continue;
                    }
                    ViewStateRecovery::Unrepairable => {
                        archive_unrepairable_view_state(data, archive_dir, &key, &raw)?;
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
            save_view_state_in_state(data, &key, &state)?;
        }
    }
    Ok(deleted)
}

/// 无法修复的记录在删除前尽力归档原始字节；归档失败不阻断清理。
fn archive_unrepairable_view_state(
    data: &mut WorkspaceState,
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
    data.view_states.remove(&key_json);
    Ok(())
}

/// 从应用级 SideView 待写副本移除同一项目分区，保持与存储清理一致。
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

/// 在所属事务内保存 ViewState；调用方决定提交或整体回滚。
pub(super) fn save_view_state_in_state(
    data: &mut WorkspaceState,
    key: &ViewKey,
    state: &ViewState,
) -> Result<u64, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let scope = scope_text(state.scope(key)?);
    let state_json = state.to_canonical_json()?;
    let dto_version = envelope_version(&state_json)
        .ok_or(ViewStateError::InvalidStructure)
        .map_err(ViewStateStoreError::from)?;
    if i64::try_from(dto_version).is_err() {
        return Err(ViewStateError::UnsupportedVersion.into());
    }
    if let Some(existing) = data.view_states.get(&key_json) {
        if existing.dto_version > dto_version
            || envelope_version(&existing.state_json).is_some_and(|version| version > dto_version)
        {
            return Err(ViewStateError::UnsupportedVersion.into());
        }
        if envelope_version(&existing.state_json) != Some(existing.dto_version)
            || existing.scope != scope
        {
            return Err(ViewStateStoreError::CorruptRecord);
        }
        if i64::try_from(existing.revision).is_err() {
            return Err(ViewStateStoreError::CorruptRecord);
        }
        let revision = existing
            .revision
            .checked_add(1)
            .filter(|revision| i64::try_from(*revision).is_ok())
            .ok_or(ViewStateStoreError::RevisionExhausted)?;
        data.view_states.insert(
            key_json,
            ViewStateRow {
                dto_version,
                state_json,
                revision,
                scope,
            },
        );
        Ok(revision)
    } else {
        data.view_states.insert(
            key_json,
            ViewStateRow {
                dto_version,
                state_json,
                revision: 0,
                scope,
            },
        );
        Ok(0)
    }
}

fn raw_view_state_in(
    data: &WorkspaceState,
    key: &ViewKey,
) -> Result<Option<(String, u64)>, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let Some(row) = data.view_states.get(&key_json) else {
        return Ok(None);
    };
    if envelope_version(&row.state_json).is_some() {
        validate_view_state_columns(key, row)?;
    }
    Ok(Some((row.state_json.clone(), row.revision)))
}

fn validate_view_state_columns(
    key: &ViewKey,
    row: &ViewStateRow,
) -> Result<(), ViewStateStoreError> {
    if i64::try_from(row.revision).is_err() {
        return Err(ViewStateStoreError::CorruptRecord);
    }
    let scope = match key.project_id() {
        Some(project_id) => scope_text(ViewStateScope::Project(project_id)),
        None => scope_text(ViewStateScope::Application),
    };
    if envelope_version(&row.state_json) != Some(row.dto_version) || row.scope != scope {
        return Err(ViewStateStoreError::CorruptRecord);
    }
    Ok(())
}

/// 读取单条状态，保持缺失、损坏与版本错误边界一致。
pub(super) fn view_state_in(
    data: &WorkspaceState,
    key: &ViewKey,
    registry: &ViewStateRegistry,
) -> Result<Option<StoredViewState>, ViewStateStoreError> {
    let key_json = key.to_canonical_json()?;
    let Some(row) = data.view_states.get(&key_json) else {
        return Ok(None);
    };
    if envelope_version(&row.state_json).is_none() {
        return Err(ViewStateError::InvalidStructure.into());
    }
    validate_view_state_columns(key, row)?;
    let state = ViewState::from_canonical_json(&row.state_json, key, registry)?;
    if scope_text(state.scope(key)?) != row.scope {
        return Err(ViewStateStoreError::CorruptRecord);
    }
    Ok(Some(StoredViewState {
        state,
        revision: row.revision,
    }))
}

#[derive(Deserialize)]
struct ViewStateEnvelope {
    version: u64,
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

    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use slterm_sidebar::side_view_state_schema;
    use slterm_workspace::{SideViewId, ViewKeyKind, ViewStateSchema};
    use tempfile::TempDir;

    use super::*;
    use crate::persistence::test_support::app_paths;

    const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";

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

    fn new_store(temp: &TempDir) -> WorkspaceDatabase {
        WorkspaceDatabase::open(&app_paths(temp)).unwrap()
    }

    fn state(key: &ViewKey, position: u64) -> ViewState {
        ViewState::new(
            key,
            json!({"persistent": true, "position": position}),
            &registry(),
        )
        .unwrap()
    }

    #[test]
    fn canonical_view_state_round_trips_and_revisions_advance() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = new_store(&temp);
        let key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        assert_eq!(store.save_view_state(&key, &state(&key, 1)).unwrap(), 0);
        assert_eq!(store.save_view_state(&key, &state(&key, 2)).unwrap(), 1);
        let stored = store.view_state(&key, &registry()).unwrap().unwrap();
        assert_eq!(stored.revision, 1);
        assert_eq!(
            stored.state.to_canonical_json().unwrap(),
            state(&key, 2).to_canonical_json().unwrap()
        );
        assert!(store.delete_view_state(&key).unwrap());
        assert!(store.view_state(&key, &registry()).unwrap().is_none());
    }

    #[test]
    fn project_scope_records_and_community_partitions_clean_together() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = new_store(&temp);
        let registry = ViewStateRegistry::new(&[
            side_view_state_schema(),
            ViewStateSchema::new(ViewKeyKind::Settings, decode_test_state),
        ])
        .unwrap();
        let project_id = ProjectId::from_str(PROJECT_A).unwrap();
        let settings_key = ViewKey::Settings { project_id };
        let settings_state = ViewState::new(
            &settings_key,
            json!({"persistent": true, "position": 1}),
            &registry,
        )
        .unwrap();
        store
            .save_view_state(&settings_key, &settings_state)
            .unwrap();
        let nav_key = ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        };
        let nav = ViewState::new(
            &nav_key,
            json!({"projects": [{"project_id": PROJECT_A, "expanded": true}], "scroll": 12.0}),
            &registry,
        )
        .unwrap();
        store.save_view_state(&nav_key, &nav).unwrap();
        assert_eq!(
            store
                .delete_project_view_states(project_id, &registry)
                .unwrap(),
            1
        );
        assert!(
            store
                .view_state(&settings_key, &registry)
                .unwrap()
                .is_none()
        );
        let stored = store.view_state(&nav_key, &registry).unwrap().unwrap();
        let nav = SideViewState::from_view_state(SideViewId::Nav, stored.state).unwrap();
        match nav {
            SideViewState::Nav(nav) => {
                assert_eq!(nav.project_count(), 0);
                assert_eq!(nav.scroll(), 12.0);
            }
            _ => panic!("Nav 状态变体不符"),
        }
    }
}
