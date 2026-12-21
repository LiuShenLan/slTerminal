//! 持久化测试共用夹具：独立数据根与 SQLite 触发器故障注入。

use rusqlite::Connection;
use slterm_path::AppPaths;
use tempfile::TempDir;

/// 为单个用例创建隔离数据根；调用方各自持有独立 TempDir。
pub(crate) fn app_paths(temp: &TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

/// 在指定表上安装拒绝 UPDATE 的触发器，注入后台写失败。
pub(crate) fn inject_update_failure(connection: &Connection, name: &str, table: &str) {
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER {name} BEFORE UPDATE ON {table} \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;"
        ))
        .unwrap();
}

/// 条件命中的 UPDATE 失败触发器，用于隔离单个键的写失败。
pub(crate) fn inject_update_failure_when(
    connection: &Connection,
    name: &str,
    table: &str,
    condition: &str,
) {
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER {name} BEFORE UPDATE ON {table} \
             WHEN {condition} \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;"
        ))
        .unwrap();
}

/// 移除故障注入触发器，让后续冲刷与重试恢复写入。
pub(crate) fn drop_trigger(connection: &Connection, name: &str) {
    connection
        .execute_batch(&format!("DROP TRIGGER {name}"))
        .unwrap();
}

/// 通用失败触发器：按事件、表、可选条件与消息注入 SQLite ABORT。
pub(crate) fn abort_trigger_sql(
    name: &str,
    event: &str,
    table: &str,
    when: Option<&str>,
    message: &str,
) -> String {
    let when = when.map(|w| format!(" WHEN {w}")).unwrap_or_default();
    format!(
        "CREATE TRIGGER {name} BEFORE {event} ON {table}{when} \
         BEGIN SELECT RAISE(ABORT, '{message}'); END;"
    )
}

pub(crate) fn inject_abort_trigger(
    connection: &Connection,
    name: &str,
    event: &str,
    table: &str,
    when: Option<&str>,
    message: &str,
) {
    connection
        .execute_batch(&abort_trigger_sql(name, event, table, when, message))
        .unwrap();
}

/// 读取已提交项目快照，供测试断言与转发器复用。
pub(crate) fn project_snapshot_of(
    store: &mut crate::persistence::workspace::WorkspaceDatabase,
) -> slterm_workspace::ProjectSnapshot {
    store.load_project_snapshot().unwrap()
}
