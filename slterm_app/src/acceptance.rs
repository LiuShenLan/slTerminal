//! 全量验收锚：单一权威、崩溃恢复、排除面、平台降级与敏感材料。
//!
//! 只含测试：判据来自真实磁盘、封闭类型或源码单点，不读取私有运行态。

use std::path::Path;

#[cfg(test)]
mod acceptance_tests {
    use std::str::FromStr as _;

    use super::*;
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::workspace::WorkspaceDatabase;
    use slterm_path::{AppPaths, CanonicalPath};
    use slterm_workspace::{ProjectId, ProjectRegistry, ProjectSnapshot};

    fn fixture() -> (tempfile::TempDir, AppPaths) {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        (temp, paths)
    }

    fn run_marker(run_id: &str) -> RunMarker {
        RunMarker {
            run_id: run_id.to_owned(),
            process_id: std::process::id(),
            process_created_at_ms: 1,
        }
    }

    fn project_snapshot(root: &Path) -> ProjectSnapshot {
        let project_id = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let mut registry = ProjectRegistry::new();
        registry
            .add_project(project_id, CanonicalPath::new(root).unwrap())
            .unwrap();
        ProjectSnapshot::restore(registry, Vec::new()).unwrap()
    }

    /// 锚：所有者判据可观察、可复现且不依赖内部状态。
    ///
    /// 正常退出与崩溃的判据完全来自磁盘上的工作区运行事实。
    #[test]
    fn acceptance_user_contract_observable() {
        let (_temp, paths) = fixture();
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run("uuid-crash", run_marker("run-crash"))
            .unwrap();
        // 崩溃：进程退出但未标记正常关闭。
        drop(store);

        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        let previous = store.metadata().unwrap().expect("运行事实必须存在");
        assert!(!previous.clean_shutdown, "崩溃后磁盘必须显示非正常退出");
        store
            .begin_run("uuid-normal", run_marker("run-normal"))
            .unwrap();
        store
            .mark_clean_shutdown("run-normal")
            .expect("正常退出必须落盘");
        drop(store);

        let store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(
            store.metadata().unwrap().unwrap().clean_shutdown,
            "正常退出后磁盘必须显示 clean_shutdown"
        );
    }

    /// 锚：崩溃恢复——未正常退出的运行再次打开后恢复同一快照事实。
    #[test]
    fn integration_crash_recovery() {
        let (temp, paths) = fixture();
        let snapshot = project_snapshot(temp.path());
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store
            .begin_run("uuid-crash", run_marker("run-crash"))
            .unwrap();
        store.save_project_snapshot(&snapshot).unwrap();
        // 无正常退出标记即模拟崩溃。
        drop(store);

        let mut recovered = WorkspaceDatabase::open(&paths).unwrap();
        assert_eq!(
            recovered.load_project_snapshot().unwrap(),
            snapshot,
            "崩溃后必须恢复同一项目快照"
        );
        assert!(!recovered.metadata().unwrap().unwrap().clean_shutdown);
        // 恢复后新运行可继续写入并正常退出。
        recovered
            .begin_run("uuid-next", run_marker("run-next"))
            .unwrap();
        recovered.save_project_snapshot(&snapshot).unwrap();
        recovered.mark_clean_shutdown("run-next").unwrap();
        drop(recovered);

        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        assert!(store.metadata().unwrap().unwrap().clean_shutdown);
        assert_eq!(store.load_project_snapshot().unwrap(), snapshot);
    }

    /// 锚：平台或第三方能力缺失按边界降级或失败。
    #[test]
    fn integration_platform_boundary_failure() {
        use crate::platform::windows_integration::{FakeWindowsIntegration, start_hidden_with};

        // 托盘不可用时静默启动回退为可见窗口。
        let windows = FakeWindowsIntegration::default();
        windows.set_tray_available(false);
        assert!(!start_hidden_with(true, true, &windows));
        // 更新资产缺哈希时不进入下载。
        let asset = crate::update_check::UpdateAsset {
            version: "0.3.0".to_owned(),
            name: "slTerminal-v0.3.0-windows-x64-setup.exe".to_owned(),
            url: "https://github.com/LiuShenLan/slTerminal/releases/download/v0.3.0/slTerminal-v0.3.0-windows-x64-setup.exe".to_owned(),
            size: Some(42),
            digest: None,
        };
        assert!(crate::update_download::begin(&asset).is_err());
    }
}
