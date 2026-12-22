//! 原子工作区提交边界的真实子进程崩溃恢复测试。

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::str::FromStr;
    use std::time::Duration;

    use slterm_path::AppPaths;
    use slterm_workspace::{ProjectId, ProjectRegistry, ProjectSnapshot};

    use crate::app_shell::WorkspaceWriterRuntime;
    use crate::persistence::metadata::RunMarker;
    use crate::persistence::startup::{
        JournalRecovererRegistry, MaintenanceOutcome, MaintenanceRunner,
    };
    use crate::persistence::workspace::WorkspaceDatabase;

    const ROOT_ENV: &str = "SLTERM_TEST_CRASH_ROOT";
    const TARGET_ENV: &str = "SLTERM_TEST_CRASH_TARGET";
    const CHILD_TEST: &str =
        "app_shell::crash_recovery::tests::crash_child_snapshot_commit_boundary";

    fn snapshot(name: &str) -> ProjectSnapshot {
        let project_id = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let mut registry = ProjectRegistry::new();
        registry
            .add_project(
                project_id,
                slterm_path::CanonicalPath::new("D:/work/a").unwrap(),
            )
            .unwrap();
        registry.rename_project(project_id, name).unwrap();
        ProjectSnapshot::restore(registry, Vec::new()).unwrap()
    }

    /// 环境变量缺失时只是父测试的普通同进程占位，不产生任何写盘。
    #[test]
    fn crash_child_snapshot_commit_boundary() {
        let Some(root) = std::env::var_os(ROOT_ENV) else {
            return;
        };
        let target = std::env::var(TARGET_ENV).unwrap();
        let paths = AppPaths::new(
            std::path::PathBuf::from(&root).join("config"),
            std::path::PathBuf::from(&root).join("local"),
        )
        .unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        if target == "before_commit" {
            std::process::exit(0);
        }
        runtime
            .client()
            .commit_project_snapshot(&snapshot("new"))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        // 已收到真实原子提交回执；跳过全部析构与正常退出链。
        std::process::exit(0);
    }

    #[test]
    fn snapshot_commit_crash_leaves_exact_old_or_new_state() {
        for (target, expected) in [("before_commit", "old"), ("after_commit", "new")] {
            let temp = tempfile::tempdir().unwrap();
            let paths =
                AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
            {
                let mut store = WorkspaceDatabase::open(&paths).unwrap();
                store
                    .begin_run(
                        "epoch-crash-seed",
                        RunMarker {
                            run_id: "run-crash-seed".into(),
                            process_id: 1,
                            process_created_at_ms: 1,
                        },
                    )
                    .unwrap();
                store.save_project_snapshot(&snapshot("old")).unwrap();
                store.mark_clean_shutdown("run-crash-seed").unwrap();
            }
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--test",
                    CHILD_TEST,
                    "--exact",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(ROOT_ENV, temp.path())
                .env(TARGET_ENV, target)
                .status()
                .unwrap();
            assert!(status.success(), "崩溃子进程在 {target} 非正常退出");

            let mut store = WorkspaceDatabase::open(&paths).unwrap();
            let current = store.load_project_snapshot().unwrap();
            let name = current.registry().projects()[0].display_name();
            assert_eq!(name, expected, "{target} 只能留下旧或新提交状态");
            let run = store
                .begin_run(
                    &uuid::Uuid::now_v7().to_string(),
                    RunMarker {
                        run_id: uuid::Uuid::now_v7().to_string(),
                        process_id: std::process::id(),
                        process_created_at_ms:
                            crate::platform::update_installation::current_process_created_at_ms()
                                .unwrap(),
                    },
                )
                .unwrap();
            assert!(!run.previous.unwrap().clean_shutdown);
            let journals = JournalRecovererRegistry::default();
            let mut runner =
                MaintenanceRunner::new(&mut store, &run.current.store_epoch, &journals);
            assert_eq!(runner.run().unwrap(), MaintenanceOutcome::Ready);
        }
    }
}
