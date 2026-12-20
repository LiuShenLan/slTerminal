use std::str::FromStr;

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

fn persisted_nav(registry: &ViewStateRegistry) -> ViewState {
    ViewState::new(
        &ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        },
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
    let mut view = SideView::with_persistence(
        SideViewId::Explorer,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        Some(writer.client()),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    );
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
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Explorer,
    };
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

/// 修复结果经唯一写线程以新 revision 落盘，下次启动不再重复修复。
#[test]
fn side_view_repair_is_queued_and_next_load_does_not_repair() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &persisted,
        )
        .unwrap();
    drop(store);
    let raw = raw_envelope(
        &ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        },
        r#"{"projects":[],"scroll":42.0,"future":true}"#,
    );
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
            [&raw],
        )
        .unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();

    let persistence = AppRootPersistence::load(&paths, Some(writer.client()));
    assert_eq!(persistence.repaired_side_view_count(), 1);
    writer.flush().unwrap();
    drop(persistence);

    let reloaded = AppRootPersistence::load(&paths, None);
    assert_eq!(reloaded.repaired_side_view_count(), 0);
    assert_eq!(reloaded.damaged_side_view_count(), 0);
    let SideViewState::Nav(nav) = &reloaded.cache.borrow()[&SideViewId::Nav] else {
        panic!("修复后的 Nav 必须可恢复");
    };
    assert_eq!(nav.scroll(), 42.0);
    let stored = WorkspaceDatabase::open(&paths)
        .unwrap()
        .view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &reloaded.registry,
        )
        .unwrap()
        .unwrap();
    assert_eq!(stored.revision, 1, "修复提交必须推进 revision");
    assert_eq!(stored.state.state()["projects"], json!([]));
}

#[test]
fn project_cleanup_with_write_barrier_drops_stale_final_partition() {
    let persistence = AppRootPersistence::empty(None);
    let project_a = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let project_b = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
    let state = ViewState::new(
        &ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        },
        json!({
            "projects": [
                {"project_id": project_a.to_string(), "expanded": true},
                {"project_id": project_b.to_string(), "expanded": false}
            ],
            "scroll": 12.0
        }),
        &persistence.registry,
    )
    .unwrap();
    persistence
        .pending_final_states
        .borrow_mut()
        .insert(SideViewId::Nav, state.clone());
    persistence
        .write_barriers
        .borrow_mut()
        .insert(SideViewId::Nav);
    let mut view = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        None,
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    );
    view.state = SideViewState::from_view_state(SideViewId::Nav, state).unwrap();

    view.remove_project(project_a);

    assert!(persistence.pending_final_states.borrow().is_empty());
    let cleaned = view.view_state().unwrap();
    let projects = cleaned.state()["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["project_id"], json!(project_b.to_string()));
}

#[test]
fn project_recovery_failure_is_not_an_empty_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let project_id =
        slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = slterm_workspace::ProjectRegistry::new();
    registry
        .add_project(
            project_id,
            slterm_path::CanonicalPath::new("D:/work/a").unwrap(),
        )
        .unwrap();
    let snapshot = ProjectSnapshot::restore(registry, Vec::new()).unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store.save_project_snapshot(&snapshot).unwrap();
    drop(store);
    let raw = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    raw.execute("UPDATE project_layouts SET layout_json = 'not-json'", [])
        .unwrap();

    let persistence = AppRootPersistence::load(&paths, None);

    assert!(persistence.project_snapshot_recovery_failed());
    assert_eq!(
        persistence.domain_recovery_failure(),
        Some(DomainRecoveryFailure::Project),
        "布局恢复失败必须分类为 Project，供生产组合进入诊断"
    );
    assert!(
        persistence.recovery_warning_count() >= 1,
        "快照恢复失败必须计入聚合提示"
    );
}

#[test]
fn side_view_load_restores_existing_private_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &persisted,
        )
        .unwrap();
    drop(store);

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
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &persisted,
        )
        .unwrap();
    drop(store);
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
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &persisted,
        )
        .unwrap();
    drop(store);
    let repaired = raw_envelope(
        &ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        },
        r#"{"projects":[],"scroll":42.0,"future":true}"#,
    );
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
            [&repaired],
        )
        .unwrap();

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

/// 旧版 Agent 文件根身份按无记录处理：不设写屏障、不计入修复计数。
#[test]
fn agent_files_outdated_state_resets_without_damage_barrier() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::AgentFiles,
    };
    let current = SideViewState::new(SideViewId::AgentFiles)
        .to_view_state(&registry)
        .unwrap();
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store.save_view_state(&key, &current).unwrap();
    drop(store);
    let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    connection
        .execute(
            "UPDATE view_states SET state_json = ?2 WHERE view_key = ?1",
            rusqlite::params![
                key.to_canonical_json().unwrap(),
                raw_envelope(&key, r#"{"roots":[],"current_row":null,"scroll":0.0}"#)
            ],
        )
        .unwrap();
    drop(connection);

    let persistence = AppRootPersistence::load(&paths, None);
    assert!(persistence.agent_files_version_reset());
    assert!(!persistence.sidebar_version_reset());
    assert_eq!(persistence.recovery_warning_count(), 0);
    assert!(
        !persistence
            .cache
            .borrow()
            .contains_key(&SideViewId::AgentFiles)
    );
    assert!(
        !persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::AgentFiles),
        "旧版本按无记录处理，显式编辑可覆盖"
    );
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

/// 整体损坏回退默认态、字段损坏采用修复态；无显式编辑时均保留原始字节。
#[test]
fn sidebar_recovery_never_rewrites_without_edit() {
    let default_json = SidebarState::default().to_canonical_json().unwrap();
    let mut custom = SidebarState::default();
    custom.set_width(333);
    custom.toggle_sidebar();
    let mut repaired = custom.clone();
    repaired.reset_width();
    let invalid_width = custom
        .to_canonical_json()
        .unwrap()
        .replace(r#""width":333"#, r#""width":100"#);
    let cases = [
        (
            "invalid-json",
            "not-json".to_owned(),
            SidebarState::default(),
            false,
            1,
        ),
        (
            "unknown-kind",
            default_json.replace(r#""kind":"sidebar_state""#, r#""kind":"other""#),
            SidebarState::default(),
            false,
            1,
        ),
        (
            "outdated-version",
            default_json.replace(r#""version":2"#, r#""version":1"#),
            SidebarState::default(),
            true,
            0,
        ),
        (
            "unsupported-version",
            default_json.replace(r#""version":2"#, r#""version":3"#),
            SidebarState::default(),
            false,
            1,
        ),
        ("field-repair", invalid_width, repaired, false, 1),
    ];

    for (name, raw, expected, version_reset, repairs) in cases {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(&temp);
        let mut store = WorkspaceDatabase::open(&paths).unwrap();
        store.save_sidebar_state(&SidebarState::default()).unwrap();
        let raw_store = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        raw_store
            .execute(
                "UPDATE app_state SET sidebar_json = ?1 WHERE singleton = 1",
                [&raw],
            )
            .unwrap();
        drop(store);

        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let mut persistence = AppRootPersistence::load(&paths, Some(writer.client()));
        assert_eq!(persistence.sidebar_version_reset(), version_reset, "{name}");
        assert_eq!(persistence.recovery_warning_count(), repairs, "{name}");
        assert_eq!(persistence.take_sidebar_state(), expected, "{name}");
        drop(persistence);
        writer.flush().unwrap();
        writer.shutdown().unwrap();

        let preserved = raw_store
            .query_row(
                "SELECT sidebar_json FROM app_state WHERE singleton = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        assert_eq!(preserved, raw, "{name}");
    }
}

/// 普通队列满时，最新组织状态经独立终态通道在退出时提交。
#[test]
fn sidebar_queue_full_edit_is_submitted_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let queued = SidebarState::default();
    client.save_sidebar_state(&queued).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for _ in 0..64 {
        client.save_sidebar_state(&queued).unwrap();
    }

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

/// 拒收后的新组织编辑一旦成功入队，退出时不得倒灌旧待终态。
#[test]
fn sidebar_successful_edit_supersedes_deferred_final_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let queued = SidebarState::default();
    client.save_sidebar_state(&queued).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for _ in 0..64 {
        client.save_sidebar_state(&queued).unwrap();
    }

    let mut persistence = AppRootPersistence::empty(Some(client));
    let mut rejected = persistence.take_sidebar_state();
    rejected.set_width(333);
    persistence.save_sidebar_state(&rejected);
    assert_eq!(persistence.pending_final_sidebar, Some(rejected));
    fault.execute_batch("ROLLBACK").unwrap();
    writer.flush().unwrap();

    let mut latest = persistence.take_sidebar_state();
    latest.set_width(444);
    latest.toggle_sidebar();
    persistence.save_sidebar_state(&latest);
    assert!(persistence.pending_final_sidebar.is_none());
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
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let state = |scroll| {
        ViewState::new(&key, json!({"projects": [], "scroll": scroll}), &registry).unwrap()
    };
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    client.save_view_state(&key, &state(1.0)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for scroll in 2..66 {
        client
            .save_view_state(&key, &state(f64::from(scroll)))
            .unwrap();
    }

    let persistence = AppRootPersistence::empty(Some(client));
    let mut view = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        persistence.writer.clone(),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    );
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

/// 拒收后的新代次一旦成功提交，退出时不得再补写旧关闭快照。
#[test]
fn side_view_successful_reopen_supersedes_deferred_final_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let state = |scroll| {
        ViewState::new(&key, json!({"projects": [], "scroll": scroll}), &registry).unwrap()
    };
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault.execute_batch("BEGIN EXCLUSIVE").unwrap();
    client.save_view_state(&key, &state(1.0)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    for scroll in 2..66 {
        client
            .save_view_state(&key, &state(f64::from(scroll)))
            .unwrap();
    }

    let persistence = AppRootPersistence::empty(Some(client));
    let mut first = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        persistence.writer.clone(),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    );
    first.state = SideViewState::from_view_state(SideViewId::Nav, state(99.0)).unwrap();
    first.checkpoint();
    drop(first);
    fault.execute_batch("ROLLBACK").unwrap();
    writer.flush().unwrap();

    let mut reopened = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        persistence.writer.clone(),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
    );
    reopened.state = SideViewState::from_view_state(SideViewId::Nav, state(123.0)).unwrap();
    reopened.checkpoint();
    drop(reopened);
    drop(persistence);
    writer.shutdown().unwrap();

    let store = WorkspaceDatabase::open(&paths).unwrap();
    let stored = store.view_state(&key, &registry).unwrap().unwrap();
    assert_eq!(stored.state.state()["scroll"], json!(123.0));
}

/// 析构保存与关闭重开共用强类型状态；writer 不可用仍保留内存恢复事实。
#[test]
fn side_view_drop_saves_and_reopen_restores_persistent_state() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    let cache = Rc::new(RefCell::new(BTreeMap::from([(
        SideViewId::Nav,
        SideViewState::from_view_state(SideViewId::Nav, persisted.clone()).unwrap(),
    )])));
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();

    let mut first = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&cache),
        Arc::clone(&registry),
        Some(writer.client()),
        Default::default(),
        Default::default(),
    );
    assert_eq!(first.view_state().unwrap(), persisted);
    let updated = ViewState::new(
        &ViewKey::SideView {
            side_view_id: SideViewId::Nav,
        },
        json!({"projects": [], "scroll": 84.0}),
        &registry,
    )
    .unwrap();
    first.state = SideViewState::from_view_state(SideViewId::Nav, updated.clone()).unwrap();
    drop(first);
    writer.flush().unwrap();

    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let stored = observer
        .view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &registry,
        )
        .unwrap()
        .expect("实体析构必须经 writer 保存 ViewState");
    assert_eq!(stored.state, updated);

    let reopened = SideView::with_persistence(
        SideViewId::Nav,
        Rc::clone(&cache),
        Arc::clone(&registry),
        None,
        Default::default(),
        Default::default(),
    );
    assert_eq!(reopened.view_state().unwrap(), updated);
    drop(reopened);
    writer.shutdown().unwrap();
}

/// 启动恢复未知的视图只能使用内存默认态，关闭时不得覆盖已有持久记录。
#[test]
fn side_view_recovery_barrier_prevents_default_state_overwrite() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let persisted = persisted_nav(&registry);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store
        .save_view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &persisted,
        )
        .unwrap();
    drop(store);
    let cache = Rc::new(RefCell::new(BTreeMap::new()));
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let view = SideView::with_persistence(
        SideViewId::Nav,
        cache,
        Arc::clone(&registry),
        Some(writer.client()),
        Rc::new(RefCell::new(BTreeSet::from([SideViewId::Nav]))),
        Default::default(),
    );
    assert_eq!(view.view_state().unwrap().state()["scroll"], json!(0.0));
    drop(view);
    writer.flush().unwrap();

    let observer = WorkspaceDatabase::open(&paths).unwrap();
    let stored = observer
        .view_state(
            &ViewKey::SideView {
                side_view_id: SideViewId::Nav,
            },
            &registry,
        )
        .unwrap()
        .expect("原有有效记录必须保留");
    assert_eq!(stored.state, persisted);
    writer.shutdown().unwrap();
}

/// 修复提交进入写通道失败：不伪装为已修复，必须计入不可修复并设置屏障。
#[test]
fn side_view_repair_submit_failure_counts_as_damaged_with_barrier() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let persisted = persisted_nav(&registry);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store.save_view_state(&key, &persisted).unwrap();
    drop(store);
    let raw = raw_envelope(&key, r#"{"projects":[],"scroll":42.0,"future":true}"#);
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
            [&raw],
        )
        .unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    writer.shutdown_discard().unwrap();
    let persistence = AppRootPersistence::load(&paths, Some(client));
    assert_eq!(
        persistence.repaired_side_view_count(),
        0,
        "提交失败不得计为修复成功"
    );
    assert_eq!(persistence.damaged_side_view_count(), 1);
    assert_eq!(persistence.damaged_side_view_ids(), vec![SideViewId::Nav]);
    assert!(
        persistence
            .write_barriers
            .borrow()
            .contains(&SideViewId::Nav),
        "提交失败必须保留写屏障"
    );
}

/// 损坏记录重置成功删除数据库后，旧内存副本与待终态不得在关闭时复活。
#[test]
fn reset_damaged_view_state_suppresses_stale_resurrection_until_explicit_edit() {
    let temp = tempfile::tempdir().unwrap();
    let paths = paths(&temp);
    let registry = workspace_view_state_registry();
    let key = ViewKey::SideView {
        side_view_id: SideViewId::Nav,
    };
    let persisted = persisted_nav(&registry);
    let mut store = WorkspaceDatabase::open(&paths).unwrap();
    store.save_view_state(&key, &persisted).unwrap();
    drop(store);
    let raw = raw_envelope(&key, r#"{"projects":[],"scroll":42.0,"future":true}"#);
    rusqlite::Connection::open(paths.workspace_db_path())
        .unwrap()
        .execute(
            "UPDATE view_states SET state_json = ?1 WHERE scope = 'application'",
            [&raw],
        )
        .unwrap();
    let writer = WorkspaceWriter::start(paths.clone()).unwrap();
    let client = writer.client();
    let persistence = AppRootPersistence::load(&paths, Some(client.clone()));
    assert_eq!(persistence.repaired_side_view_count(), 1);
    assert!(persistence.cache.borrow().contains_key(&SideViewId::Nav));
    let mut stale = SideView::with_persistence_and_resets(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        Some(client.clone()),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
        Rc::clone(&persistence.reset_side_views),
    );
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
    let mut fresh = SideView::with_persistence_and_resets(
        SideViewId::Nav,
        Rc::clone(&persistence.cache),
        Arc::clone(&persistence.registry),
        Some(client),
        Rc::clone(&persistence.write_barriers),
        Rc::clone(&persistence.pending_final_states),
        Rc::clone(&persistence.reset_side_views),
    );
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
