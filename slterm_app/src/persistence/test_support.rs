//! 持久化测试共用夹具：独立数据根与快照读取。

use slterm_path::AppPaths;
use tempfile::TempDir;

/// 为单个用例创建隔离数据根；调用方各自持有独立 TempDir。
pub(crate) fn app_paths(temp: &TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

/// 读取已提交项目快照，供测试断言与转发器复用。
pub(crate) fn project_snapshot_of(
    store: &mut crate::persistence::workspace::WorkspaceDatabase,
) -> slterm_workspace::ProjectSnapshot {
    store.load_project_snapshot().unwrap()
}
