use serde_json::{Value, json};
use slterm_workspace::{SideViewId, ViewKey, ViewState, ViewStateError, ViewStateRegistry};

use super::side_view_state::{SideViewState, side_view_state_schema};

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const ROOT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
const ROOT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d";
const ROOT_PATH_A: &str = r"C:\agents\a";
const ROOT_PATH_B: &str = r"C:\agents\b";

fn registry() -> ViewStateRegistry {
    ViewStateRegistry::new(&[side_view_state_schema()]).unwrap()
}

fn key(view: SideViewId) -> ViewKey {
    ViewKey::SideView { side_view_id: view }
}

fn create(view: SideViewId, value: Value) -> Result<ViewState, ViewStateError> {
    ViewState::new(&key(view), value, &registry())
}

fn assert_invalid(view: SideViewId, value: Value) {
    assert_eq!(create(view, value), Err(ViewStateError::InvalidState));
}

fn assert_invalid_raw(view: SideViewId, value: &str) {
    assert_eq!(restore_raw(view, value), Err(ViewStateError::InvalidState));
}

fn envelope_json(view: SideViewId, state: &str) -> String {
    let identity = key(view).to_canonical_json().unwrap();
    format!(r#"{{"key":{identity},"kind":"side_view","state":{state},"version":1}}"#)
}

fn restore_raw(view: SideViewId, state: &str) -> Result<ViewState, ViewStateError> {
    let envelope = envelope_json(view, state);
    ViewState::from_canonical_json(&envelope, &key(view), &registry())
}

fn nav_state() -> Value {
    json!({
        "projects": [
            {"project_id": PROJECT_B, "expanded": false},
            {"project_id": PROJECT_A, "expanded": true}
        ],
        "scroll": 12.5
    })
}

fn agent_history_state() -> Value {
    json!({
        "version": 1,
        "projects": [
            {"project_id": PROJECT_B, "expanded": true},
            {"project_id": PROJECT_A, "expanded": false}
        ],
        "paths": [
            {"path": "d:/work/beta", "expanded": false},
            {"path": "d:/work/alpha", "expanded": true}
        ],
        "path_unknown_expanded": true,
        "scroll": 18.0
    })
}

fn explorer_state() -> Value {
    json!({
        "projects": [{
            "project_id": PROJECT_A,
            "expanded": ["src/net", "docs", "src"],
            "current_row": "src/main.rs",
            "scroll": 48.0
        }]
    })
}

fn commit_state() -> Value {
    json!({
        "changes_collapsed": false,
        "unversioned_collapsed": true,
        "ignored_collapsed": false,
        "show_ignored": true,
        "scroll": 24.0
    })
}

fn agent_files_state() -> Value {
    json!({
        "version": 2,
        "roots": [
            {"agent_root_id": ROOT_B, "root_path": ROOT_PATH_B, "expanded": false, "directories": []},
            {"agent_root_id": ROOT_A, "root_path": ROOT_PATH_A, "expanded": true, "directories": ["skills/a", "skills"]}
        ],
        "current_row": {"agent_root_id": ROOT_A, "root_path": ROOT_PATH_A, "path": "skills/a/run.md"},
        "scroll": 36.0
    })
}

fn persistent_state(view: SideViewId) -> Value {
    match view {
        SideViewId::Nav => nav_state(),
        SideViewId::AgentHistory => agent_history_state(),
        SideViewId::Explorer => explorer_state(),
        SideViewId::Commit => commit_state(),
        SideViewId::AgentFiles => agent_files_state(),
    }
}

/// 强类型运行态只经同一 schema 编解码，并拒绝跨视图恢复。
#[test]
fn typed_side_view_state_roundtrips_through_the_registered_schema() {
    for view in SideViewId::ALL {
        let persisted = create(view, persistent_state(view)).unwrap();
        let restored = SideViewState::from_view_state(view, persisted.clone()).unwrap();
        assert_eq!(restored.id(), view);
        assert_eq!(restored.to_view_state(&registry()).unwrap(), persisted);

        let wrong_view = match view {
            SideViewId::Nav => SideViewId::Explorer,
            _ => SideViewId::Nav,
        };
        assert!(SideViewState::from_view_state(wrong_view, persisted).is_err());

        let default = SideViewState::new(view).to_view_state(&registry()).unwrap();
        assert_eq!(
            default.scope(&key(view)).unwrap(),
            slterm_workspace::ViewStateScope::Application
        );
        let restored_default = SideViewState::from_view_state(view, default.clone()).unwrap();
        assert_eq!(
            restored_default.to_view_state(&registry()).unwrap(),
            default
        );
    }
}

/// fake position、其他视图的字段集合与瞬态字段均不得进入持久状态。
#[test]
fn side_view_schemas_reject_fake_cross_view_and_transient_states() {
    for view in SideViewId::ALL {
        assert_eq!(
            create(view, json!({"position": 7})),
            Err(ViewStateError::InvalidState),
            "{view:?} 不得再接受 fake position"
        );
        let mut transient = persistent_state(view);
        transient["search"] = json!("secret query");
        transient["multi_select"] = json!(["a"]);
        transient["focus"] = json!(true);
        assert_eq!(
            create(view, transient),
            Err(ViewStateError::InvalidState),
            "{view:?} 不得保存瞬态字段"
        );
    }

    assert_invalid(SideViewId::Nav, explorer_state());
    assert_invalid(SideViewId::Explorer, commit_state());
    assert_invalid(SideViewId::Commit, agent_files_state());
    assert_invalid(SideViewId::AgentFiles, nav_state());
}

/// 分区身份和路径集合不得因 map/set 去重而静默丢失记录。
#[test]
fn side_view_schemas_reject_duplicate_partitions_and_paths() {
    let mut duplicate_project = nav_state();
    duplicate_project["projects"][1] = duplicate_project["projects"][0].clone();
    assert_invalid(SideViewId::Nav, duplicate_project);

    let mut duplicate_explorer_project = explorer_state();
    duplicate_explorer_project["projects"] = json!([
        duplicate_explorer_project["projects"][0].clone(),
        duplicate_explorer_project["projects"][0].clone()
    ]);
    assert_invalid(SideViewId::Explorer, duplicate_explorer_project);

    let mut duplicate_path = explorer_state();
    duplicate_path["projects"][0]["expanded"] = json!(["src", "src"]);
    assert_invalid(SideViewId::Explorer, duplicate_path);

    let mut duplicate_root = agent_files_state();
    duplicate_root["roots"][1] = duplicate_root["roots"][0].clone();
    assert_invalid(SideViewId::AgentFiles, duplicate_root);

    let mut duplicate_directory = agent_files_state();
    duplicate_directory["roots"][0]["directories"] = json!(["skills", "skills"]);
    assert_invalid(SideViewId::AgentFiles, duplicate_directory);

    assert_invalid_raw(
        SideViewId::Commit,
        r#"{"changes_collapsed":false,"changes_collapsed":true,"unversioned_collapsed":false,"ignored_collapsed":false,"show_ignored":false,"scroll":0.0}"#,
    );
    assert_invalid_raw(
        SideViewId::Nav,
        &format!(
            r#"{{"projects":[{{"project_id":"{PROJECT_A}","expanded":false,"expanded":true}}],"scroll":0.0}}"#
        ),
    );
    assert_invalid_raw(
        SideViewId::AgentHistory,
        &format!(
            r#"{{"projects":[{{"project_id":"{PROJECT_A}","expanded":true,"expanded":false}}],"unassigned_expanded":false,"scroll":0.0}}"#
        ),
    );
    assert_invalid_raw(
        SideViewId::AgentFiles,
        &format!(
            r#"{{"version":2,"roots":[{{"agent_root_id":"{ROOT_A}","root_path":"C:/agents/a","expanded":true,"directories":[],"directories":[]}}],"current_row":null,"scroll":0.0}}"#
        ),
    );
}

/// 重复或空路径分组属于非法状态，不得静默去重。
#[test]
fn agent_history_state_rejects_duplicate_and_empty_path_groups() {
    let mut duplicate = agent_history_state();
    duplicate["paths"] = json!([
        {"path": "d:/work/alpha", "expanded": true},
        {"path": "d:/work/alpha", "expanded": false}
    ]);
    assert_invalid(SideViewId::AgentHistory, duplicate);

    let mut empty = agent_history_state();
    empty["paths"] = json!([{"path": "  ", "expanded": true}]);
    assert_invalid(SideViewId::AgentHistory, empty);
}
