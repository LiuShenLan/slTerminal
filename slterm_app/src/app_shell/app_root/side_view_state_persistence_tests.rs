use serde_json::json;
use slterm_path::AppPaths;
use slterm_workspace::{ViewKey, ViewState};

use super::*;
use crate::persistence::workspace::WorkspaceDatabase;
use crate::persistence::workspace_writer::WorkspaceWriter;

fn paths(temp: &tempfile::TempDir) -> AppPaths {
    AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap()
}

fn raw_envelope(key: &ViewKey, state: &str) -> String {
    format!(
        r#"{{"key":{},"kind":"{}","state":{state},"version":1}}"#,
        key.to_canonical_json().unwrap(),
        key.kind_str()
    )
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

fn overwrite_view_state(paths: &AppPaths, key: &ViewKey, state_json: &str) {
    let raw = raw_envelope(key, state_json);
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
            [&raw],
        )
        .unwrap();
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

fn resettable_side_view(persistence: &AppRootPersistence, side_view_id: SideViewId) -> SideView {
    SideView::with_persistence_and_resets(
        side_view_id,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        persistence.writer.clone(),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
        Rc::clone(&persistence.reset_side_views),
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
fn side_view_explicit_edit_clears_write_barrier_and_persists() {
    use std::str::FromStr as _;

    use slterm_sidebar::SideViewState;
    use slterm_workspace::ProjectId;

    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    persistence
        .write_barriers
        .borrow_mut()
        .insert(SideViewId::Explorer);
    let mut view = side_view(&persistence, SideViewId::Explorer);
    let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();

    view.edit_state(|state| {
        let SideViewState::Explorer(explorer) = state else {
            unreachable!()
        };
        explorer.project_mut(project).set_scroll(42.0);
    })
    .unwrap();

    assert!(
        !persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::Explorer),
        "显式编辑必须解除损坏恢复的写屏障"
    );
    writer.flush().unwrap();
    let store = WorkspaceDatabase::open(&paths).unwrap();
    let key = view_key(SideViewId::Explorer);
    let stored = store
        .view_state(&key, &persistence.registry)
        .unwrap()
        .unwrap();
    let restored = SideViewState::from_view_state(SideViewId::Explorer, stored.state).unwrap();
    let SideViewState::Explorer(explorer) = &restored else {
        unreachable!()
    };
    assert_eq!(explorer.project(project).unwrap().scroll(), 42.0);
}

#[test]
fn side_view_load_restores_existing_private_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    seed_view_state(&paths, &nav_key(), &persisted);

    let persistence = AppRootPersistence::load(&paths, None);
    let restored = persistence.cache.borrow()[&SideViewId::Nav]
        .to_view_state(&registry)
        .unwrap();
    assert_eq!(restored, persisted);
    assert_eq!(persistence.recovery_warning_count(), 0, "正常恢复不得提示");
    assert!(
        !persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::Nav)
    );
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

/// 含未知字段的侧栏状态按最小 schema 修复，保留合法分区且不设写屏障。
#[test]
fn side_view_load_repairs_minimum_state_without_write_barrier() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    seed_view_state(&paths, &nav_key(), &persisted);
    overwrite_view_state(
        &paths,
        &nav_key(),
        r#"{"projects":[],"scroll":42.0,"future":true}"#,
    );

    let persistence = AppRootPersistence::load(&paths, None);

    assert_eq!(persistence.repaired_side_view_count(), 1);
    assert_eq!(persistence.damaged_side_view_count(), 0);
    assert_eq!(persistence.recovery_warning_count(), 0);
    assert!(
        !persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::Nav)
    );
    let SideViewState::Nav(nav) = &persistence.cache.borrow()[&SideViewId::Nav] else {
        panic!("修复结果必须仍是 Nav");
    };
    assert_eq!(nav.scroll(), 42.0);
}

#[test]
fn sidebar_persistence_restores_organization_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let mut persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    let mut state = persistence.take_sidebar_state();
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            slterm_sidebar::SideSlot::Lower,
            slterm_sidebar::ButtonPlacement::Start,
        )
        .unwrap();
    state.click_button(SideViewId::Explorer).unwrap();
    state.set_button_hidden(SideViewId::Commit, true);
    state.set_width(333);
    state.set_ratio(0.25).unwrap();
    state.toggle_sidebar();
    persistence.save_sidebar_state(&state);
    writer.flush().unwrap();
    drop(persistence);
    writer.shutdown().unwrap();

    let mut restored = AppRootPersistence::load(&paths, None);
    let state = restored.take_sidebar_state();
    assert!(!state.visible_intent());
    assert_eq!(state.width(), 333);
    assert_eq!(state.ratio(), 0.25);
    assert!(!state.button_is_visible(SideViewId::Commit));
    assert_eq!(
        state.open_view(slterm_sidebar::SideSlot::Upper),
        Some(SideViewId::Nav)
    );
    assert_eq!(
        state.open_view(slterm_sidebar::SideSlot::Lower),
        Some(SideViewId::Explorer)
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

/// 损坏记录重置成功删除数据库后，旧内存副本与待终态不得在关闭时复活。
#[test]
fn reset_damaged_view_state_suppresses_stale_resurrection_until_explicit_edit() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = nav_key();
    let persisted = persisted_nav(&registry);
    seed_view_state(&paths, &key, &persisted);
    overwrite_view_state(
        &paths,
        &key,
        r#"{"projects":[],"scroll":42.0,"future":true}"#,
    );
    let (writer, client) = start_writer(&paths);
    let persistence = AppRootPersistence::load(&paths, Some(client.clone()));
    assert_eq!(persistence.repaired_side_view_count(), 1);
    assert!(persistence.cache.borrow().contains_key(&SideViewId::Nav));
    let mut stale = resettable_side_view(&persistence, SideViewId::Nav);
    persistence
        .pending_final_states
        .borrow_mut()
        .insert(SideViewId::Nav, persisted.clone());

    // 模拟写屏障存在后重置成功删除唯一 DB 记录。
    persistence
        .write_barriers
        .borrow_mut()
        .insert(SideViewId::Nav);
    let deleted = client.delete_side_view_state(SideViewId::Nav).unwrap();
    deleted.recv().unwrap().unwrap();
    writer.flush().unwrap();
    persistence.clear_side_view_write_barrier(SideViewId::Nav);
    assert!(
        !persistence.cache.borrow().contains_key(&SideViewId::Nav),
        "重置成功必须清除内存缓存副本"
    );
    assert!(
        !persistence
            .pending_final_states
            .borrow()
            .contains_key(&SideViewId::Nav),
        "重置成功必须清除待终态副本"
    );
    assert!(stale.checkpoint().is_none(), "旧实例关闭不得复活已删记录");
    assert!(!persistence.cache.borrow().contains_key(&SideViewId::Nav));
    writer.flush().unwrap();
    assert!(
        WorkspaceDatabase::open(&paths)
            .unwrap()
            .view_state(&key, &persistence.registry)
            .unwrap()
            .is_none(),
        "重置后关闭不得在数据库重建记录"
    );

    // 新的显式编辑才允许重新创建记录。
    let mut fresh = resettable_side_view(&persistence, SideViewId::Nav);
    fresh
        .edit_state(|state| {
            if let SideViewState::Nav(nav) = state {
                nav.set_scroll(9.0);
            }
        })
        .unwrap();
    writer.flush().unwrap();
    let stored = WorkspaceDatabase::open(&paths)
        .unwrap()
        .view_state(&key, &persistence.registry)
        .unwrap()
        .expect("显式编辑必须重新创建记录");
    assert_eq!(stored.state.state()["scroll"], json!(9.0));
    drop(persistence);
    writer.shutdown().unwrap();
}
