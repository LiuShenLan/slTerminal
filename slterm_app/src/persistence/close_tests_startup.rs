//! 启动维护后由写线程推进关闭事实的持久化测试。

use super::*;

/// 启动推进丢弃提交前项目意图但保留项目、布局与终端事实。
#[test]
fn startup_close_advance_discards_precommit_project_and_keeps_facts() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let original = multi_project_snapshot(project_id(PROJECT_A));
    store.save_project_snapshot(&original).unwrap();
    let registration = registration(
        "startup-discard",
        CloseScope::Project {
            project_id: project_id(PROJECT_A),
        },
        Vec::new(),
    );
    store.register_close_intent(&registration).unwrap();
    let archive = temp.path().join("recovery-abandon");

    let outcome = store
        .advance_startup_close_facts(&archive, &cleanup_view_registry())
        .unwrap();

    assert_eq!(
        outcome,
        StartupCloseAdvanceOutcome {
            discarded: 1,
            advanced: 0,
            pending: 0,
            failed: 0,
        }
    );
    assert_eq!(store.load_close_intent("startup-discard").unwrap(), None);
    assert_eq!(project_rows(&store, "projects", PROJECT_A), 1);
    assert_eq!(project_rows(&store, "terminals", PROJECT_A), 2);
}

/// 已提交的项目关闭自动推进到 Completed 并删除目标项目事实。
#[test]
fn startup_close_advance_completes_committed_project_close() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    let archive = temp.path().join("recovery-abandon");

    let outcome = fixture
        .store
        .advance_startup_close_facts(&archive, &fixture.registry)
        .unwrap();

    assert_eq!(
        outcome,
        StartupCloseAdvanceOutcome {
            discarded: 0,
            advanced: 1,
            pending: 0,
            failed: 0,
        }
    );
    assert_eq!(project_rows(&fixture.store, "projects", PROJECT_A), 0);
    assert_eq!(
        fixture
            .store
            .load_close_intent(CLOSE_ID)
            .unwrap()
            .unwrap()
            .commit_status,
        CloseCommitStatus::Completed
    );
}

/// 目标记录已不存在时启动推进按已删除事实收敛。
#[test]
fn startup_close_advance_converges_when_target_is_already_deleted() {
    let temp = tempfile::tempdir().unwrap();
    let mut fixture = project_cleanup_fixture(&temp, CLOSE_ID);
    fixture
        .store
        .database
        .connection
        .execute("DELETE FROM projects WHERE project_id = ?1", [PROJECT_A])
        .unwrap();
    let archive = temp.path().join("recovery-abandon");

    let outcome = fixture
        .store
        .advance_startup_close_facts(&archive, &fixture.registry)
        .unwrap();

    assert_eq!(outcome.advanced, 1);
    assert_eq!(outcome.failed, 0);
    assert_eq!(
        fixture
            .store
            .load_close_intent(CLOSE_ID)
            .unwrap()
            .unwrap()
            .commit_status,
        CloseCommitStatus::Completed
    );
}

/// 非项目或在途阶段保留原事实，计入待处理而不硬阻断。
#[test]
fn startup_close_advance_leaves_incomplete_application_exit_pending() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp);
    let registration = empty_registration("startup-pending");
    store.register_close_intent(&registration).unwrap();
    let archive = temp.path().join("recovery-abandon");

    let outcome = store
        .advance_startup_close_facts(&archive, &cleanup_view_registry())
        .unwrap();

    assert_eq!(
        outcome,
        StartupCloseAdvanceOutcome {
            discarded: 0,
            advanced: 0,
            pending: 1,
            failed: 0,
        }
    );
    assert_eq!(
        store.load_close_intent("startup-pending").unwrap(),
        Some(registration)
    );
}
