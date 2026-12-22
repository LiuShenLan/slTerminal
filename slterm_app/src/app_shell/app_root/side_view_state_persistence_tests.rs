use serde_json::json;
use slterm_path::AppPaths;
use slterm_workspace::{ViewKey, ViewState};

use super::*;
use crate::persistence::workspace::WorkspaceDatabase;
use crate::persistence::workspace_writer::WorkspaceWriter;

fn paths(temp: &tempfile::TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

fn view_key(side_view_id: SideViewId) -> ViewKey {
    ViewKey::SideView { side_view_id }
}

fn nav_key() -> ViewKey {
    view_key(SideViewId::Nav)
}

fn seed_view_state(paths: &AppPaths, key: &ViewKey, state: &ViewState) {
    let mut store = WorkspaceDatabase::open(paths).unwrap();
    store.save_view_state(key, state).unwrap();
}

fn side_view(persistence: &AppRootPersistence, side_view_id: SideViewId) -> SideView {
    SideView::with_persistence(
        side_view_id,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        persistence.writer.clone(),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    )
}

fn start_writer(paths: &AppPaths) -> (WorkspaceWriter, WorkspaceWriterClient) {
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    (writer, client)
}

fn block_sidebar_queue(
    paths: &AppPaths,
    client: &WorkspaceWriterClient,
    queued: &SidebarState,
) -> rusqlite::Connection {
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    client.save_sidebar_state(queued).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for _ in 0..64 {
        client.save_sidebar_state(queued).unwrap();
    }
    fault
}

fn block_view_state_queue(
    paths: &AppPaths,
    client: &WorkspaceWriterClient,
    key: &ViewKey,
    state: impl Fn(f64) -> ViewState,
) -> rusqlite::Connection {
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    client.save_view_state(key, &state(1.0)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for scroll in 2..66 {
        client
            .save_view_state(key, &state(f64::from(scroll)))
            .unwrap();
    }
    fault
}

fn persisted_nav(registry: &ViewStateRegistry) -> ViewState {
    ViewState::new(
        &nav_key(),
        json!({"projects": [], "scroll": 42.0}),
        registry,
    )
    .unwrap()
}

#[test]
fn side_view_load_marks_corrupt_state_write_barrier() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    seed_view_state(&paths, &nav_key(), &persisted);
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute("UPDATE view_states SET state_json = 'corrupt'", [])
        .unwrap();
    drop(connection);

    let persistence = AppRootPersistence::load(&paths, None);
    assert_eq!(
        persistence.damaged_side_view_count(),
        1,
        "无法修复的侧栏状态必须独立计数"
    );
    assert_eq!(persistence.recovery_warning_count(), 0);
    assert!(!persistence.cache.borrow().contains_key(&SideViewId::Nav));
    assert!(
        persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::Nav)
    );
}

/// 普通队列满时，最新组织状态经独立终态通道在退出时提交。
#[test]
fn sidebar_queue_full_edit_is_submitted_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let (writer, client) = start_writer(&paths);
    let fault = block_sidebar_queue(&paths, &client, &SidebarState::default());

    let mut persistence = AppRootPersistence::empty(Some(client));
    let mut latest = persistence.take_sidebar_state();
    latest.set_width(333);
    latest.toggle_sidebar();
    persistence.save_sidebar_state(&latest);
    assert_eq!(persistence.pending_final_sidebar, Some(latest.clone()));

    fault.execute_batch("ROLLBACK").unwrap();
    drop(persistence);
    writer.shutdown().unwrap();
    let store = WorkspaceDatabase::open(&paths).unwrap();
    assert_eq!(store.sidebar_state().unwrap().unwrap().state, latest);
}

/// 同步关闭被普通队列拒收后，持久化 owner 仍须在退出时提交该代次的最终状态。
#[test]
fn side_view_queue_full_close_is_submitted_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = nav_key();
    let state = |scroll| {
        ViewState::new(&key, json!({"projects": [], "scroll": scroll}), &registry).unwrap()
    };
    let (writer, client) = start_writer(&paths);
    let fault = block_view_state_queue(&paths, &client, &key, state);

    let persistence = AppRootPersistence::empty(Some(client));
    let mut view = side_view(&persistence, SideViewId::Nav);
    view.state = SideViewState::from_view_state(SideViewId::Nav, state(99.0)).unwrap();
    view.checkpoint();
    drop(view);

    fault.execute_batch("ROLLBACK").unwrap();
    drop(persistence);
    writer.shutdown().unwrap();
    let store = WorkspaceDatabase::open(&paths).unwrap();
    let stored = store.view_state(&key, &registry).unwrap().unwrap();
    assert_eq!(stored.state.state()["scroll"], json!(99.0));
}
