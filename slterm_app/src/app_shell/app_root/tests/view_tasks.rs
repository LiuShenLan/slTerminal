//! 视图可见性任务与显式操作结果的所有权测试。

use super::super::task_service::{TaskService, ViewRefreshOutcome, ViewTaskOwner};

#[test]
fn visibility_coalesces_refresh_and_drops_stale() {
    let owner = ViewTaskOwner::Panel(
        slterm_workspace::PanelIdAllocator::new(1)
            .allocate()
            .unwrap(),
    );
    let mut tasks = TaskService::new();
    let first = tasks.request_view_refresh(owner).unwrap();
    assert!(
        tasks.request_view_refresh(owner).is_none(),
        "在途刷新只记合并位"
    );

    assert!(tasks.set_view_visible(owner, false).is_none());
    assert!(tasks.request_view_refresh(owner).is_none());
    assert!(tasks.request_view_refresh(owner).is_none());
    let second = tasks.set_view_visible(owner, true).unwrap();
    assert_ne!(first.generation(), second.generation());

    let stale = tasks.finish_view_refresh(first);
    assert_eq!(stale.outcome, ViewRefreshOutcome::Stale);
    assert!(stale.next.is_none());
    let applied = tasks.finish_view_refresh(second);
    assert_eq!(applied.outcome, ViewRefreshOutcome::Applied);
    assert!(applied.next.is_none());

    let current = tasks.request_view_refresh(owner).unwrap();
    assert!(tasks.request_view_refresh(owner).is_none());
    let next = tasks.finish_view_refresh(current).next.unwrap();
    assert_ne!(current.generation(), next.generation());
    assert_eq!(
        tasks.finish_view_refresh(next).outcome,
        ViewRefreshOutcome::Applied
    );

    let orphaned = tasks.request_view_refresh(owner).unwrap();
    tasks.shutdown();
    assert_eq!(
        tasks.finish_view_refresh(orphaned).outcome,
        ViewRefreshOutcome::Stale,
        "所有者关闭后迟到结果不得复活任务"
    );
}
