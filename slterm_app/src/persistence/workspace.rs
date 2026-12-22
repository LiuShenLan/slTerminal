//! `workspace.db` 的固定身份、物理 schema 与在线副本入口。

use std::path::Path;

use slterm_path::AppPaths;

use super::database::{Database, DatabaseAccess, DatabaseError, DatabaseSpec, SchemaObject};

const WORKSPACE_APPLICATION_ID: i32 = 0x534C_544D;
pub(super) const WORKSPACE_SCHEMA_VERSION: u32 = 5;

static WORKSPACE_OBJECTS: [SchemaObject; 15] = [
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

impl WorkspaceDatabase {}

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

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::*;

    const EXPECTED_TABLES: [&str; 14] = [
        "app_state",
        "close_intents",
        "close_objects",
        "diff_bindings",
        "documents",
        "journal_steps",
        "managed_journals",
        "panel_groups",
        "project_layouts",
        "projects",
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
}
