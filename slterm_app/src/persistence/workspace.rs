//! `workspace.db` 的固定身份、物理 schema 与在线副本入口。

use std::path::Path;

use rusqlite::TransactionBehavior;
use slterm_path::AppPaths;
use slterm_sidebar::SidebarState;
use slterm_workspace::{ProjectSnapshot, ViewKey, ViewState};

use super::database::{Database, DatabaseAccess, DatabaseError, DatabaseSpec, SchemaObject};
use crate::windowing::geometry::WindowGeometry;

const WORKSPACE_APPLICATION_ID: i32 = 0x534C_544D;
pub(super) const WORKSPACE_SCHEMA_VERSION: u32 = 5;

static WORKSPACE_OBJECTS: [SchemaObject; 17] = [
    SchemaObject {
        kind: "table",
        name: "workspace_meta",
        sql: "CREATE TABLE workspace_meta (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), store_epoch TEXT NOT NULL CHECK (length(store_epoch) > 0), run_id TEXT NOT NULL CHECK (length(run_id) > 0), clean_shutdown INTEGER NOT NULL CHECK (clean_shutdown IN (0, 1)), schema_version INTEGER NOT NULL, process_id INTEGER NOT NULL CHECK (process_id >= 0), process_created_at_ms INTEGER NOT NULL CHECK (process_created_at_ms >= 0))",
    },
    SchemaObject {
        kind: "table",
        name: "projects",
        sql: "CREATE TABLE projects (project_id TEXT NOT NULL PRIMARY KEY, root TEXT NOT NULL UNIQUE, display_name TEXT NOT NULL, sort_order INTEGER NOT NULL, root_status TEXT NOT NULL)",
    },
    SchemaObject {
        kind: "table",
        name: "app_state",
        sql: "CREATE TABLE app_state (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), active_project_id TEXT REFERENCES projects(project_id) ON DELETE SET NULL, sidebar_json TEXT)",
    },
    SchemaObject {
        kind: "table",
        name: "panel_groups",
        sql: "CREATE TABLE panel_groups (panel_group_id TEXT NOT NULL PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE)",
    },
    SchemaObject {
        kind: "table",
        name: "project_layouts",
        sql: "CREATE TABLE project_layouts (project_id TEXT NOT NULL PRIMARY KEY REFERENCES projects(project_id) ON DELETE CASCADE, dto_version INTEGER NOT NULL, layout_json TEXT NOT NULL, revision INTEGER NOT NULL CHECK (revision >= 0))",
    },
    SchemaObject {
        kind: "table",
        name: "documents",
        sql: "CREATE TABLE documents (document_id TEXT NOT NULL PRIMARY KEY, location_json TEXT NOT NULL, file_identity_json TEXT)",
    },
    SchemaObject {
        kind: "table",
        name: "terminals",
        sql: "CREATE TABLE terminals (terminal_id TEXT NOT NULL PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE, cwd TEXT NOT NULL, shell TEXT NOT NULL, custom_title TEXT, agent_source TEXT, agent_session_id TEXT, agent_session_file TEXT, run_intent TEXT NOT NULL, CHECK (agent_source IS NOT NULL OR (agent_session_id IS NULL AND agent_session_file IS NULL)))",
    },
    SchemaObject {
        kind: "table",
        name: "view_states",
        sql: "CREATE TABLE view_states (view_key TEXT NOT NULL PRIMARY KEY, dto_version INTEGER NOT NULL, state_json TEXT NOT NULL, revision INTEGER NOT NULL CHECK (revision >= 0), scope TEXT NOT NULL CHECK (scope = 'application' OR (substr(scope, 1, 8) = 'project:' AND length(scope) > 8)))",
    },
    SchemaObject {
        kind: "table",
        name: "diff_bindings",
        sql: "CREATE TABLE diff_bindings (view_key TEXT NOT NULL PRIMARY KEY, repository_binding_json TEXT NOT NULL, head_path TEXT NOT NULL, revision INTEGER NOT NULL CHECK (revision >= 0))",
    },
    SchemaObject {
        kind: "table",
        name: "window_geometry",
        sql: "CREATE TABLE window_geometry (machine_key TEXT NOT NULL PRIMARY KEY, dto_version INTEGER NOT NULL, geometry_json TEXT NOT NULL)",
    },
    SchemaObject {
        kind: "table",
        name: "managed_journals",
        sql: "CREATE TABLE managed_journals (journal_id TEXT NOT NULL PRIMARY KEY, kind TEXT NOT NULL, status TEXT NOT NULL, store_epoch TEXT NOT NULL, before_fingerprint BLOB, after_fingerprint BLOB)",
    },
    SchemaObject {
        kind: "table",
        name: "journal_steps",
        sql: "CREATE TABLE journal_steps (journal_id TEXT NOT NULL REFERENCES managed_journals(journal_id), step_key TEXT NOT NULL, kind TEXT NOT NULL, target_json TEXT NOT NULL, authorization_generation INTEGER NOT NULL CHECK (authorization_generation >= 0), before_fingerprint BLOB, after_fingerprint BLOB, PRIMARY KEY (journal_id, step_key))",
    },
    SchemaObject {
        kind: "table",
        name: "close_intents",
        sql: "CREATE TABLE close_intents (close_id TEXT NOT NULL PRIMARY KEY, scope TEXT NOT NULL, project_id TEXT, store_epoch TEXT NOT NULL, commit_fingerprint BLOB NOT NULL CHECK (length(commit_fingerprint) = 32), commit_status TEXT NOT NULL)",
    },
    SchemaObject {
        kind: "table",
        name: "close_objects",
        sql: "CREATE TABLE close_objects (close_id TEXT NOT NULL REFERENCES close_intents(close_id), object_key TEXT NOT NULL, object_generation INTEGER NOT NULL CHECK (object_generation >= 0), decision TEXT NOT NULL, PRIMARY KEY (close_id, object_key))",
    },
    SchemaObject {
        kind: "table",
        name: "recovery_points",
        sql: "CREATE TABLE recovery_points (recovery_point_id TEXT NOT NULL, object_key TEXT NOT NULL, status TEXT NOT NULL, before_fingerprint BLOB, after_fingerprint BLOB, dpapi_path TEXT NOT NULL, PRIMARY KEY (recovery_point_id, object_key))",
    },
    SchemaObject {
        kind: "table",
        name: "maintenance_requests",
        sql: "CREATE TABLE maintenance_requests (request_id TEXT NOT NULL PRIMARY KEY, kind TEXT NOT NULL, status TEXT NOT NULL, staged_fingerprint BLOB NOT NULL, store_epoch TEXT NOT NULL, staged_path TEXT NOT NULL)",
    },
    SchemaObject {
        kind: "index",
        name: "view_states_scope",
        sql: "CREATE INDEX view_states_scope ON view_states(scope)",
    },
];

static WORKSPACE_SPEC: DatabaseSpec = DatabaseSpec {
    application_id: WORKSPACE_APPLICATION_ID,
    schema_version: WORKSPACE_SCHEMA_VERSION,
    objects: &WORKSPACE_OBJECTS,
    meta_table: "workspace_meta",
};

/// 工作区数据库连接；领域 API 分到 persistence 内各存储模块。
pub(crate) struct WorkspaceDatabase {
    pub(super) database: Database,
}

impl WorkspaceDatabase {
    /// 单一 Immediate 事务恢复工作区投影：项目快照、侧栏、ViewState 与几何
    /// 要么同时提交，要么整体回滚，失败不留下部分撤回状态。
    pub(crate) fn restore_workspace_state(
        &mut self,
        snapshot: &ProjectSnapshot,
        sidebar: Option<&SidebarState>,
        view_states: &[(ViewKey, ViewState)],
        geometry: Option<(&str, &WindowGeometry)>,
    ) -> Result<(), String> {
        let transaction = self
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| format!("开启工作区恢复事务失败: {}", DatabaseError::from(error)))?;
        Self::save_project_snapshot_in_connection(&transaction, snapshot)
            .map_err(|error| format!("保存项目快照失败: {error}"))?;
        if let Some(sidebar) = sidebar {
            let json = sidebar
                .to_canonical_json()
                .map_err(|error| format!("保存侧栏状态失败: {error}"))?;
            Self::save_sidebar_state_in(&transaction, &json)
                .map_err(|error| format!("保存侧栏状态失败: {error}"))?;
        }
        for (key, state) in view_states {
            super::view_state::save_view_state_in(&transaction, key, state)
                .map_err(|error| format!("保存 ViewState 失败: {error}"))?;
        }
        if let Some((machine_key, geometry)) = geometry {
            let json = serde_json::to_string(geometry)
                .map_err(|error| format!("保存窗口几何失败: {error}"))?;
            Self::save_window_geometry_in(&transaction, machine_key, &json)
                .map_err(|error| format!("保存窗口几何失败: {error}"))?;
        }
        transaction
            .commit()
            .map_err(|error| format!("提交工作区恢复失败: {}", DatabaseError::from(error)))?;
        Ok(())
    }
}

impl WorkspaceDatabase {
    /// 只从应用数据路径打开工作区库，不读取环境或旧 JSON。
    pub(crate) fn open(paths: &AppPaths) -> Result<Self, DatabaseError> {
        Self::open_path(&paths.workspace_db_path())
    }

    /// 启动恢复可用同一 schema 合同校验灾难副本，不另建连接规则。
    pub(super) fn open_path(path: &Path) -> Result<Self, DatabaseError> {
        Ok(Self {
            database: Database::open(path, &WORKSPACE_SPEC)?,
        })
    }

    pub(crate) const fn access(&self) -> DatabaseAccess {
        self.database.access()
    }

    pub(crate) const fn schema_version(&self) -> u32 {
        self.database.schema_version()
    }

    /// 将一致快照写入新临时库；不覆盖目标，最终替换由统一原子写所有者执行。
    pub(crate) fn backup_to_new(&self, destination: &Path) -> Result<(), DatabaseError> {
        self.database.backup_to_new(destination)
    }

    /// 刷新灾难副本：先备份到新临时库，成功后原子替换正式副本。
    ///
    /// 目标旧副本不得被 SQLite 直接覆盖；失败只清理临时材料，保留旧副本。
    pub(crate) fn refresh_disaster_copy(&self, paths: &AppPaths) -> Result<(), DatabaseError> {
        let temporary = paths.local_root().join(format!(
            ".workspace-backup-refresh-{}.db",
            uuid::Uuid::now_v7()
        ));
        let result = (|| {
            self.backup_to_new(&temporary)?;
            crate::atomic_file::replace(&temporary, &paths.workspace_disaster_copy_path())
                .map_err(DatabaseError::Io)
        })();
        if result.is_err() {
            for suffix in ["", "-wal", "-shm"] {
                let mut path = temporary.as_os_str().to_owned();
                path.push(suffix);
                let _ = std::fs::remove_file(std::path::PathBuf::from(path));
            }
        }
        result
    }
}

#[cfg(test)]
mod workspace_tests {
    use std::fs;
    use std::path::Path;

    use rusqlite::{Connection, TransactionBehavior};
    use tempfile::TempDir;

    use super::*;

    const EXPECTED_TABLES: [&str; 16] = [
        "app_state",
        "close_intents",
        "close_objects",
        "diff_bindings",
        "documents",
        "journal_steps",
        "maintenance_requests",
        "managed_journals",
        "panel_groups",
        "project_layouts",
        "projects",
        "recovery_points",
        "terminals",
        "view_states",
        "window_geometry",
        "workspace_meta",
    ];

    /// 元数据行的 schema 版本必须与当前合同一致，否则在线备份复核会拒绝副本。
    const INSERT_META: &str = "INSERT INTO workspace_meta (singleton, store_epoch, run_id, clean_shutdown, schema_version, process_id, process_created_at_ms) VALUES (1, 'epoch-test', 'run-test', 0, 5, 123, 456)";
    const INSERT_PROJECT: &str = "INSERT INTO projects (project_id, root, display_name, sort_order, root_status) VALUES ('project-test', 'D:/repo', 'Repo', 0, 'ready')";

    fn fixture(temp: &TempDir) -> AppPaths {
        crate::persistence::test_support::app_paths(temp)
    }

    fn raw_connection(paths: &AppPaths) -> Connection {
        Connection::open(paths.workspace_db_path()).unwrap()
    }

    fn table_names(connection: &Connection) -> Vec<String> {
        let mut statement = connection
            .prepare(
                "SELECT name FROM sqlite_master \
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn scalar_i64(connection: &Connection, sql: &str) -> i64 {
        connection.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn database_bytes(paths: &AppPaths) -> Vec<u8> {
        fs::read(paths.workspace_db_path()).unwrap()
    }

    fn backup_paths(root: &Path) -> AppPaths {
        AppPaths::new(root.join("config"), root).unwrap()
    }

    #[test]
    fn workspace_open_initializes_exact_schema_and_wal_contract() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let connection = &store.database.connection;

        assert_eq!(table_names(connection), EXPECTED_TABLES);
        assert_eq!(store.schema_version(), WORKSPACE_SCHEMA_VERSION);
        assert_eq!(store.access(), DatabaseAccess::ReadWrite);
        assert_eq!(
            scalar_i64(connection, "PRAGMA application_id"),
            i64::from(WORKSPACE_APPLICATION_ID)
        );
        assert_eq!(scalar_i64(connection, "PRAGMA user_version"), 5);
        assert_eq!(scalar_i64(connection, "PRAGMA foreign_keys"), 1);
        assert_eq!(scalar_i64(connection, "PRAGMA query_only"), 0);
        assert!(scalar_i64(connection, "PRAGMA busy_timeout") > 0);
        assert_eq!(
            connection
                .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
                .unwrap()
                .to_ascii_lowercase(),
            "wal"
        );
        assert_eq!(
            scalar_i64(connection, "SELECT COUNT(*) FROM workspace_meta"),
            0
        );

        drop(store);
        let reopened = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(reopened.access(), DatabaseAccess::ReadWrite);
        assert_eq!(table_names(&reopened.database.connection), EXPECTED_TABLES);
    }

    #[test]
    fn workspace_rejects_incompatible_database_without_overwrite() {
        enum Incompatible {
            WrongApplication,
            LowerVersion,
            NonWal,
        }
        for kind in [
            Incompatible::WrongApplication,
            Incompatible::LowerVersion,
            Incompatible::NonWal,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let paths = fixture(&temp);
            drop(WorkspaceDatabase::open(&paths).unwrap());
            let connection = raw_connection(&paths);
            match kind {
                Incompatible::WrongApplication => {
                    connection
                        .pragma_update(None, "application_id", 7_i32)
                        .unwrap();
                }
                Incompatible::LowerVersion => {
                    connection
                        .pragma_update(None, "user_version", 0_u32)
                        .unwrap();
                }
                Incompatible::NonWal => {
                    assert_eq!(
                        connection
                            .query_row("PRAGMA journal_mode = DELETE", [], |row| row
                                .get::<_, String>(0))
                            .unwrap()
                            .to_ascii_lowercase(),
                        "delete"
                    );
                }
            }
            drop(connection);
            let before = database_bytes(&paths);

            let result = WorkspaceDatabase::open(&paths);

            match kind {
                Incompatible::WrongApplication => {
                    assert!(matches!(result, Err(DatabaseError::WrongApplication)))
                }
                Incompatible::LowerVersion => {
                    assert!(matches!(result, Err(DatabaseError::IncompatibleSchema)));
                }
                Incompatible::NonWal => {
                    assert!(matches!(result, Err(DatabaseError::StorageContract)));
                }
            }
            assert_eq!(database_bytes(&paths), before);
        }
    }

    #[test]
    fn workspace_higher_version_is_query_only_and_not_downgraded() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        drop(WorkspaceDatabase::open(&paths).unwrap());
        let connection = raw_connection(&paths);
        connection
            .pragma_update(None, "user_version", 6_u32)
            .unwrap();
        connection
            .execute_batch(
                "CREATE TABLE future_field (value TEXT); INSERT INTO future_field VALUES ('kept')",
            )
            .unwrap();
        drop(connection);
        let before = database_bytes(&paths);

        let store = WorkspaceDatabase::open(&paths).unwrap();

        assert_eq!(store.access(), DatabaseAccess::ReadOnlyHigherVersion);
        assert_eq!(store.schema_version(), WORKSPACE_SCHEMA_VERSION + 1);
        assert_eq!(
            scalar_i64(&store.database.connection, "PRAGMA query_only"),
            1
        );
        assert!(
            store
                .database
                .connection
                .execute_batch("CREATE TABLE forbidden_write (value TEXT)")
                .is_err()
        );
        assert_eq!(
            store
                .database
                .connection
                .query_row("SELECT value FROM future_field", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "kept"
        );
        drop(store);
        assert_eq!(database_bytes(&paths), before);
        let connection = raw_connection(&paths);
        assert_eq!(scalar_i64(&connection, "PRAGMA user_version"), 6);
    }

    /// 高版本库必须以只读连接打开：主库与 WAL 字节在打开前后完全不变。
    #[test]
    fn higher_version_wal_database_is_opened_read_only_without_touching_data_files() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        drop(WorkspaceDatabase::open(&paths).unwrap());
        let raw = raw_connection(&paths);
        raw.pragma_update(None, "journal_mode", "wal").unwrap();
        raw.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        raw.execute_batch(
            "CREATE TABLE future_field (value TEXT);              INSERT INTO future_field VALUES ('kept')",
        )
        .unwrap();
        raw.pragma_update(None, "user_version", 6_u32).unwrap();
        // 连接保持打开时热复制主库与 WAL，确保快照带真实 WAL 内容。
        let snapshot_root = temp.path().join("snap-local");
        fs::create_dir_all(&snapshot_root).unwrap();
        let snapshot = AppPaths::new(temp.path().join("snap-config"), &snapshot_root).unwrap();
        let source_db = paths.workspace_db_path();
        let target_db = snapshot.workspace_db_path();
        fs::create_dir_all(target_db.parent().unwrap()).unwrap();
        fs::copy(&source_db, &target_db).unwrap();
        let wal = |path: &Path| std::path::PathBuf::from(format!("{}-wal", path.display()));
        let source_wal = wal(&source_db);
        if source_wal.exists() {
            fs::copy(&source_wal, wal(&target_db)).unwrap();
        }
        drop(raw);

        let db_before = fs::read(&target_db).unwrap();
        let wal_before = fs::read(wal(&target_db)).ok();
        let store = WorkspaceDatabase::open(&snapshot).unwrap();
        assert_eq!(store.access(), DatabaseAccess::ReadOnlyHigherVersion);
        assert_eq!(store.schema_version(), WORKSPACE_SCHEMA_VERSION + 1);
        drop(store);
        assert_eq!(fs::read(&target_db).unwrap(), db_before, "主库字节不得改变");
        assert_eq!(
            fs::read(wal(&target_db)).ok(),
            wal_before,
            "WAL 字节不得改变"
        );
    }

    #[test]
    fn workspace_separates_corruption_and_current_schema_damage() {
        let corrupt_temp = tempfile::tempdir().unwrap();
        let corrupt_paths = fixture(&corrupt_temp);
        fs::create_dir_all(corrupt_paths.local_root()).unwrap();
        fs::write(corrupt_paths.workspace_db_path(), b"not-a-sqlite-database").unwrap();
        let before = database_bytes(&corrupt_paths);
        let result = WorkspaceDatabase::open(&corrupt_paths);
        assert!(matches!(result, Err(DatabaseError::Corrupt)));
        assert_eq!(database_bytes(&corrupt_paths), before);

        let damaged_temp = tempfile::tempdir().unwrap();
        let damaged_paths = fixture(&damaged_temp);
        drop(WorkspaceDatabase::open(&damaged_paths).unwrap());
        let connection = raw_connection(&damaged_paths);
        let has_meta = scalar_i64(
            &connection,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'workspace_meta'",
        ) == 1;
        if has_meta {
            connection
                .execute_batch("DROP TABLE workspace_meta")
                .unwrap();
        } else {
            connection
                .execute_batch("CREATE TABLE unexpected (value TEXT)")
                .unwrap();
        }
        drop(connection);
        let before = database_bytes(&damaged_paths);
        let result = WorkspaceDatabase::open(&damaged_paths);
        assert!(matches!(result, Err(DatabaseError::IncompatibleSchema)));
        assert_eq!(database_bytes(&damaged_paths), before);
    }

    #[test]
    fn workspace_transaction_rolls_back_uncommitted_changes() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();

        let transaction = store
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert!(transaction.execute(INSERT_META, []).is_ok());
        assert!(transaction.execute(INSERT_PROJECT, []).is_ok());
        drop(transaction);
        assert_eq!(
            scalar_i64(
                &store.database.connection,
                "SELECT COUNT(*) FROM workspace_meta"
            ),
            0
        );
        assert_eq!(
            scalar_i64(&store.database.connection, "SELECT COUNT(*) FROM projects"),
            0
        );

        let transaction = store
            .database
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        transaction.execute(INSERT_META, []).unwrap();
        transaction.execute(INSERT_PROJECT, []).unwrap();
        transaction.commit().unwrap();
        assert_eq!(
            scalar_i64(
                &store.database.connection,
                "SELECT COUNT(*) FROM workspace_meta"
            ),
            1
        );
        assert_eq!(
            scalar_i64(&store.database.connection, "SELECT COUNT(*) FROM projects"),
            1
        );
    }

    #[test]
    fn workspace_constraints_cover_singleton_foreign_key_and_mutation_identity() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let connection = &store.database.connection;

        assert!(connection.execute(INSERT_PROJECT, []).is_ok());
        assert!(connection.execute(INSERT_META, []).is_ok());
        assert!(connection.execute(INSERT_META, []).is_err());
        assert!(
            connection
                .execute(
                    "INSERT INTO panel_groups (panel_group_id, project_id) VALUES ('group-test', 'missing-project')",
                    [],
                )
                .is_err()
        );
    }

    #[test]
    fn workspace_online_backup_validates_new_copy_and_never_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let metadata_ready = store.database.connection.execute(INSERT_META, []).is_ok();
        let backup_root = temp.path().join("backup");
        fs::create_dir_all(&backup_root).unwrap();
        let destination = backup_root.join("workspace.db");

        let result = store.backup_to_new(&destination);

        assert!(result.is_ok());
        assert!(destination.exists());
        assert!(metadata_ready);
        let restored_paths = backup_paths(&backup_root);
        let restored = WorkspaceDatabase::open(&restored_paths).unwrap();
        assert_eq!(restored.access(), DatabaseAccess::ReadWrite);
        assert_eq!(
            scalar_i64(
                &restored.database.connection,
                "SELECT COUNT(*) FROM workspace_meta"
            ),
            1
        );
        drop(restored);
        let before = fs::read(&destination).unwrap();
        let result = store.backup_to_new(&destination);
        assert!(matches!(result, Err(DatabaseError::BackupTargetExists)));
        assert_eq!(fs::read(&destination).unwrap(), before);
    }

    #[test]
    fn workspace_recovery_metadata_is_not_implicitly_cascaded() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let connection = &store.database.connection;
        connection
            .execute_batch(
                "INSERT INTO documents (document_id, location_json) VALUES ('document-test', '{}');\
                 INSERT INTO managed_journals (journal_id, kind, status, store_epoch) VALUES ('journal-test', 'document.save', 'Prepared', 'epoch-test');\
                 INSERT INTO journal_steps (journal_id, step_key, kind, target_json, authorization_generation) VALUES ('journal-test', 'step-test', 'replace', '{}', 0);",
            )
            .unwrap();

        let journal_delete = connection.execute("DELETE FROM managed_journals", []);
        let document_delete = connection.execute("DELETE FROM documents", []);
        let journal_count = scalar_i64(connection, "SELECT COUNT(*) FROM managed_journals");

        assert!(journal_delete.is_err());
        assert!(document_delete.is_ok());
        assert_eq!(journal_count, 1);
    }

    #[test]
    fn workspace_text_primary_keys_reject_null() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        let store = WorkspaceDatabase::open(&paths).unwrap();
        let connection = &store.database.connection;
        connection
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        let cases = [
            (
                "projects",
                "INSERT INTO projects (project_id, root, display_name, sort_order, root_status) VALUES (NULL, 'D:/null', 'Null', 0, 'ready')",
            ),
            (
                "panel_groups",
                "INSERT INTO panel_groups (panel_group_id, project_id) VALUES (NULL, 'project-test')",
            ),
            (
                "project_layouts",
                "INSERT INTO project_layouts (project_id, dto_version, layout_json, revision) VALUES (NULL, 1, '{}', 0)",
            ),
            (
                "documents",
                "INSERT INTO documents (document_id, location_json) VALUES (NULL, '{}')",
            ),
            (
                "terminals",
                "INSERT INTO terminals (terminal_id, project_id, cwd, shell, run_intent) VALUES (NULL, 'project-test', 'D:/', 'pwsh', 'reuse')",
            ),
            (
                "view_states",
                "INSERT INTO view_states (view_key, dto_version, state_json, revision, scope) VALUES (NULL, 1, '{}', 0, 'application')",
            ),
            (
                "diff_bindings",
                "INSERT INTO diff_bindings (view_key, repository_binding_json, head_path, revision) VALUES (NULL, '{}', '', 0)",
            ),
            (
                "window_geometry",
                "INSERT INTO window_geometry (machine_key, dto_version, geometry_json) VALUES (NULL, 1, '{}')",
            ),
            (
                "managed_journals",
                "INSERT INTO managed_journals (journal_id, kind, status, store_epoch) VALUES (NULL, 'document.save', 'Prepared', 'epoch')",
            ),
            (
                "close_intents",
                "INSERT INTO close_intents (close_id, scope, store_epoch, commit_fingerprint, commit_status) VALUES (NULL, 'application_exit', 'epoch', zeroblob(32), 'collected')",
            ),
            (
                "close_objects.close_id",
                "INSERT INTO close_objects (close_id, object_key, object_generation, decision) VALUES (NULL, 'object', 0, 'save')",
            ),
            (
                "close_objects.object_key",
                "INSERT INTO close_objects (close_id, object_key, object_generation, decision) VALUES ('close', NULL, 0, 'save')",
            ),
            (
                "maintenance_requests",
                "INSERT INTO maintenance_requests (request_id, kind, status, staged_fingerprint, store_epoch, staged_path) VALUES (NULL, 'restore', 'Prepared', x'00', 'epoch', 'staged')",
            ),
        ];

        let accepted = cases
            .iter()
            .filter_map(|(table, sql)| connection.execute(sql, []).is_ok().then_some(*table))
            .collect::<Vec<_>>();

        assert!(accepted.is_empty(), "接受 NULL 主键：{accepted:?}");
    }

    /// 旧物理 schema 不建立隐式迁移：缺少新表时必须拒绝且不改写原库。
    #[test]
    fn workspace_previous_schema_version_is_rejected_without_migration() {
        let temp = tempfile::tempdir().unwrap();
        let paths = fixture(&temp);
        drop(WorkspaceDatabase::open(&paths).unwrap());
        let connection = raw_connection(&paths);
        connection
            .execute_batch("DROP TABLE maintenance_requests; PRAGMA user_version = 4;")
            .unwrap();
        drop(connection);
        let before = database_bytes(&paths);

        let result = WorkspaceDatabase::open(&paths);

        assert!(matches!(result, Err(DatabaseError::IncompatibleSchema)));
        assert_eq!(database_bytes(&paths), before);
    }

    #[test]
    fn workspace_errors_do_not_echo_storage_details() {
        let connection = Connection::open_in_memory().unwrap();
        let sqlite = connection
            .execute_batch("SELECT * FROM sensitive_marker")
            .unwrap_err();
        let error = DatabaseError::from(sqlite);
        assert_eq!(error.to_string(), "SQLite 操作失败");
        assert!(!error.to_string().contains("sensitive_marker"));
        let io = DatabaseError::from(std::io::Error::other("sensitive-path"));
        assert_eq!(io.to_string(), "持久化 I/O 失败");
        assert!(!io.to_string().contains("sensitive-path"));
    }
}
