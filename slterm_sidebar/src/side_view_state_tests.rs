use serde_json::{Value, json};
use slterm_workspace::{
    SideViewId, ViewKey, ViewState, ViewStateError, ViewStateRecovery, ViewStateRegistry,
};

use super::side_view_state::{
    AgentFilesState, AgentRootIdentity, AgentRootPath, SideViewState, side_view_state_schema,
};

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

fn root_identity(root_id: &str, path: &str) -> AgentRootIdentity {
    use std::str::FromStr;

    AgentRootIdentity::new(
        slterm_settings::AgentRootId::from_str(root_id).unwrap(),
        AgentRootPath::new(path.to_owned()).unwrap(),
    )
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

fn set_scroll(state: &mut Value, view: SideViewId, scroll: Value) {
    match view {
        SideViewId::Explorer => state["projects"][0]["scroll"] = scroll,
        _ => state["scroll"] = scroll,
    }
}

/// 五种视图只保存各自声明的持久字段，并按稳定身份与路径生成确定顺序。
#[test]
fn side_view_schemas_accept_and_canonicalize_persistent_fields() {
    let nav = create(SideViewId::Nav, nav_state()).unwrap();
    assert_eq!(
        nav.state()["projects"][0]["project_id"],
        Value::String(PROJECT_A.to_owned())
    );
    assert_eq!(nav.state()["scroll"], json!(12.5));

    let history = create(SideViewId::AgentHistory, agent_history_state()).unwrap();
    assert_eq!(history.state()["version"], json!(1));
    assert_eq!(
        history.state()["projects"][0]["project_id"],
        Value::String(PROJECT_A.to_owned())
    );
    assert_eq!(
        history.state()["paths"][0]["path"],
        json!("d:/work/alpha"),
        "路径分组必须按归一化键确定排序"
    );
    assert_eq!(history.state()["paths"][1]["path"], json!("d:/work/beta"));
    assert_eq!(history.state()["path_unknown_expanded"], json!(true));
    assert_eq!(history.state()["scroll"], json!(18.0));

    let explorer = create(SideViewId::Explorer, explorer_state()).unwrap();
    assert_eq!(
        explorer.state()["projects"][0]["expanded"],
        json!(["docs", "src", "src/net"])
    );

    let commit = create(SideViewId::Commit, commit_state()).unwrap();
    assert_eq!(commit.state()["unversioned_collapsed"], json!(true));
    assert_eq!(commit.state()["show_ignored"], json!(true));

    let agent = create(SideViewId::AgentFiles, agent_files_state()).unwrap();
    assert_eq!(agent.state()["version"], json!(2));
    assert_eq!(
        agent.state()["roots"][0]["agent_root_id"],
        Value::String(ROOT_A.to_owned())
    );
    assert_eq!(agent.state()["roots"][0]["root_path"], json!(ROOT_PATH_A));
    assert_eq!(
        agent.state()["roots"][0]["directories"],
        json!(["skills", "skills/a"])
    );

    for (view, state) in [
        (SideViewId::Nav, nav),
        (SideViewId::AgentHistory, history),
        (SideViewId::Explorer, explorer),
        (SideViewId::Commit, commit),
        (SideViewId::AgentFiles, agent),
    ] {
        let canonical = state.to_canonical_json().unwrap();
        let restored = ViewState::from_canonical_json(&canonical, &key(view), &registry()).unwrap();
        assert_eq!(restored, state);
        assert_eq!(restored.to_canonical_json().unwrap(), canonical);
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

/// 分区清理只删除目标身份；共享字段、其他分区与无关视图保持原值。
#[test]
fn side_view_partition_removal_is_precise_and_clears_deleted_current_row() {
    use std::str::FromStr;

    use slterm_settings::AgentRootId;
    use slterm_workspace::ProjectId;

    let project_a = ProjectId::from_str(PROJECT_A).unwrap();
    let project_b = ProjectId::from_str(PROJECT_B).unwrap();
    let root_a = AgentRootId::from_str(ROOT_A).unwrap();

    let mut nav = SideViewState::from_view_state(
        SideViewId::Nav,
        create(SideViewId::Nav, nav_state()).unwrap(),
    )
    .unwrap();
    assert!(nav.remove_project(project_a));
    let nav = nav.to_view_state(&registry()).unwrap();
    assert_eq!(nav.state()["projects"].as_array().unwrap().len(), 1);
    assert_eq!(nav.state()["projects"][0]["project_id"], json!(PROJECT_B));
    assert_eq!(nav.state()["scroll"], json!(12.5));

    let mut history = SideViewState::from_view_state(
        SideViewId::AgentHistory,
        create(SideViewId::AgentHistory, agent_history_state()).unwrap(),
    )
    .unwrap();
    assert!(history.remove_project(project_a));
    assert!(!history.remove_project(project_a));
    let history = history.to_view_state(&registry()).unwrap();
    assert_eq!(history.state()["projects"].as_array().unwrap().len(), 1);
    assert_eq!(
        history.state()["projects"][0]["project_id"],
        json!(PROJECT_B)
    );
    assert_eq!(history.state()["path_unknown_expanded"], json!(true));

    let mut explorer_value = explorer_state();
    let mut project_b_state = explorer_value["projects"][0].clone();
    project_b_state["project_id"] = json!(PROJECT_B);
    project_b_state["current_row"] = Value::Null;
    project_b_state["scroll"] = json!(64.0);
    explorer_value["projects"]
        .as_array_mut()
        .unwrap()
        .push(project_b_state);
    let mut explorer = SideViewState::from_view_state(
        SideViewId::Explorer,
        create(SideViewId::Explorer, explorer_value).unwrap(),
    )
    .unwrap();
    assert!(explorer.remove_project(project_a));
    assert!(!explorer.remove_project(project_a));
    let explorer = explorer.to_view_state(&registry()).unwrap();
    assert_eq!(explorer.state()["projects"].as_array().unwrap().len(), 1);
    assert_eq!(
        explorer.state()["projects"][0]["project_id"],
        json!(PROJECT_B)
    );
    assert_eq!(explorer.state()["projects"][0]["scroll"], json!(64.0));

    let mut agent = SideViewState::from_view_state(
        SideViewId::AgentFiles,
        create(SideViewId::AgentFiles, agent_files_state()).unwrap(),
    )
    .unwrap();
    assert!(agent.remove_agent_root(root_a));
    let agent = agent.to_view_state(&registry()).unwrap();
    assert_eq!(agent.state()["roots"].as_array().unwrap().len(), 1);
    assert_eq!(agent.state()["roots"][0]["agent_root_id"], json!(ROOT_B));
    assert_eq!(agent.state()["current_row"], Value::Null);
    assert_eq!(agent.state()["scroll"], json!(36.0));

    let mut commit = SideViewState::from_view_state(
        SideViewId::Commit,
        create(SideViewId::Commit, commit_state()).unwrap(),
    )
    .unwrap();
    let before = commit.to_view_state(&registry()).unwrap();
    assert!(!commit.remove_project(project_b));
    assert!(!commit.remove_agent_root(root_a));
    assert_eq!(commit.to_view_state(&registry()).unwrap(), before);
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

    assert_eq!(
        create(SideViewId::Nav, explorer_state()),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        create(SideViewId::Explorer, commit_state()),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        create(SideViewId::Commit, agent_files_state()),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        create(SideViewId::AgentFiles, nav_state()),
        Err(ViewStateError::InvalidState)
    );
}

/// 分区身份和路径集合不得因 map/set 去重而静默丢失记录。
#[test]
fn side_view_schemas_reject_duplicate_partitions_and_paths() {
    let mut duplicate_project = nav_state();
    duplicate_project["projects"][1] = duplicate_project["projects"][0].clone();
    assert_eq!(
        create(SideViewId::Nav, duplicate_project),
        Err(ViewStateError::InvalidState)
    );

    let mut duplicate_explorer_project = explorer_state();
    duplicate_explorer_project["projects"] = json!([
        duplicate_explorer_project["projects"][0].clone(),
        duplicate_explorer_project["projects"][0].clone()
    ]);
    assert_eq!(
        create(SideViewId::Explorer, duplicate_explorer_project),
        Err(ViewStateError::InvalidState)
    );

    let mut duplicate_path = explorer_state();
    duplicate_path["projects"][0]["expanded"] = json!(["src", "src"]);
    assert_eq!(
        create(SideViewId::Explorer, duplicate_path),
        Err(ViewStateError::InvalidState)
    );

    let mut duplicate_root = agent_files_state();
    duplicate_root["roots"][1] = duplicate_root["roots"][0].clone();
    assert_eq!(
        create(SideViewId::AgentFiles, duplicate_root),
        Err(ViewStateError::InvalidState)
    );

    let mut duplicate_directory = agent_files_state();
    duplicate_directory["roots"][0]["directories"] = json!(["skills", "skills"]);
    assert_eq!(
        create(SideViewId::AgentFiles, duplicate_directory),
        Err(ViewStateError::InvalidState)
    );

    assert_eq!(
        restore_raw(
            SideViewId::Commit,
            r#"{"changes_collapsed":false,"changes_collapsed":true,"unversioned_collapsed":false,"ignored_collapsed":false,"show_ignored":false,"scroll":0.0}"#,
        ),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        restore_raw(
            SideViewId::Nav,
            &format!(
                r#"{{"projects":[{{"project_id":"{PROJECT_A}","expanded":false,"expanded":true}}],"scroll":0.0}}"#
            ),
        ),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        restore_raw(
            SideViewId::AgentHistory,
            &format!(
                r#"{{"projects":[{{"project_id":"{PROJECT_A}","expanded":true,"expanded":false}}],"unassigned_expanded":false,"scroll":0.0}}"#
            ),
        ),
        Err(ViewStateError::InvalidState)
    );
    assert_eq!(
        restore_raw(
            SideViewId::AgentFiles,
            &format!(
                r#"{{"version":2,"roots":[{{"agent_root_id":"{ROOT_A}","root_path":"C:/agents/a","expanded":true,"directories":[],"directories":[]}}],"current_row":null,"scroll":0.0}}"#
            ),
        ),
        Err(ViewStateError::InvalidState)
    );
}

/// 分区只接受规范 UUIDv7，路径只接受非空、正斜杠、无跳转的根相对路径。
#[test]
fn side_view_schemas_validate_stable_ids_and_relative_paths() {
    for invalid in [
        "not-a-uuid",
        "550e8400-e29b-41d4-a716-446655440000",
        &PROJECT_A.to_uppercase(),
    ] {
        let mut state = nav_state();
        state["projects"][0]["project_id"] = json!(invalid);
        assert_eq!(
            create(SideViewId::Nav, state),
            Err(ViewStateError::InvalidState),
            "{invalid}"
        );

        let mut explorer = explorer_state();
        explorer["projects"][0]["project_id"] = json!(invalid);
        assert_eq!(
            create(SideViewId::Explorer, explorer),
            Err(ViewStateError::InvalidState),
            "{invalid}"
        );

        let mut agent_root = agent_files_state();
        agent_root["roots"][0]["agent_root_id"] = json!(invalid);
        assert_eq!(
            create(SideViewId::AgentFiles, agent_root),
            Err(ViewStateError::InvalidState),
            "{invalid}"
        );

        let mut agent_current = agent_files_state();
        agent_current["current_row"]["agent_root_id"] = json!(invalid);
        assert_eq!(
            create(SideViewId::AgentFiles, agent_current),
            Err(ViewStateError::InvalidState),
            "{invalid}"
        );
    }

    for invalid in [
        "",
        "/src",
        "src/",
        "src//net",
        "src\\net",
        "C:/src",
        ".",
        "..",
        "src/../net",
        "src/./net",
        "bad\0path",
    ] {
        let mut state = explorer_state();
        state["projects"][0]["current_row"] = json!(invalid);
        assert_eq!(
            create(SideViewId::Explorer, state),
            Err(ViewStateError::InvalidState),
            "{invalid:?}"
        );

        let mut expanded = explorer_state();
        expanded["projects"][0]["expanded"] = json!([invalid]);
        assert_eq!(
            create(SideViewId::Explorer, expanded),
            Err(ViewStateError::InvalidState),
            "{invalid:?}"
        );

        let mut directories = agent_files_state();
        directories["roots"][0]["directories"] = json!([invalid]);
        assert_eq!(
            create(SideViewId::AgentFiles, directories),
            Err(ViewStateError::InvalidState),
            "{invalid:?}"
        );

        let mut current = agent_files_state();
        current["current_row"]["path"] = json!(invalid);
        assert_eq!(
            create(SideViewId::AgentFiles, current),
            Err(ViewStateError::InvalidState),
            "{invalid:?}"
        );
    }
}

/// 滚动必须是非负有限逻辑像素；Agent 当前行必须归属已声明根分区。
#[test]
fn side_view_schemas_validate_scroll_and_agent_current_row() {
    for view in SideViewId::ALL {
        for invalid in [json!(-1.0), json!("12"), Value::Null] {
            let mut state = persistent_state(view);
            set_scroll(&mut state, view, invalid);
            assert_eq!(
                create(view, state),
                Err(ViewStateError::InvalidState),
                "{view:?}"
            );
        }
    }
    assert_eq!(
        restore_raw(
            SideViewId::Commit,
            r#"{"changes_collapsed":false,"unversioned_collapsed":false,"ignored_collapsed":false,"show_ignored":false,"scroll":1e999}"#,
        ),
        Err(ViewStateError::InvalidState)
    );

    let mut root_row = agent_files_state();
    root_row["current_row"] = json!({
        "agent_root_id": ROOT_A,
        "root_path": ROOT_PATH_A,
        "path": null
    });
    assert!(create(SideViewId::AgentFiles, root_row).is_ok());

    let mut missing_current = agent_files_state();
    missing_current["current_row"] = Value::Null;
    assert!(create(SideViewId::AgentFiles, missing_current).is_ok());

    let mut unknown_root = agent_files_state();
    unknown_root["current_row"] = json!({
        "agent_root_id": "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2e",
        "root_path": ROOT_PATH_A,
        "path": null
    });
    assert_eq!(
        create(SideViewId::AgentFiles, unknown_root),
        Err(ViewStateError::InvalidState)
    );
}

/// 负零滚动统一规范为正零，规范字节可稳定往返。
#[test]
fn side_view_schemas_canonicalize_negative_zero_scroll() {
    for view in SideViewId::ALL {
        let mut state = persistent_state(view);
        set_scroll(&mut state, view, json!(-0.0));
        let state = create(view, state).unwrap();
        let canonical = state.to_canonical_json().unwrap();
        assert!(!canonical.contains("-0.0"), "{view:?}: {canonical}");
        let restored = ViewState::from_canonical_json(&canonical, &key(view), &registry()).unwrap();
        assert_eq!(restored, state);
        assert_eq!(restored.to_canonical_json().unwrap(), canonical);
    }
}

/// 缺字段、null 与额外字段都属于结构非法，不做字段级默认补齐。
#[test]
fn side_view_schemas_require_exact_field_sets() {
    for state in [
        json!({}),
        Value::Null,
        json!({"projects": null, "unassigned_expanded": false, "scroll": 0.0}),
        json!({"projects": [], "unassigned_expanded": false}),
    ] {
        assert_eq!(
            create(SideViewId::Nav, state),
            Err(ViewStateError::InvalidState)
        );
    }

    let mut missing_current = explorer_state();
    missing_current["projects"][0]
        .as_object_mut()
        .unwrap()
        .remove("current_row");
    assert_eq!(
        create(SideViewId::Explorer, missing_current),
        Err(ViewStateError::InvalidState)
    );

    let mut missing_agent_path = agent_files_state();
    missing_agent_path["current_row"]
        .as_object_mut()
        .unwrap()
        .remove("path");
    assert_eq!(
        create(SideViewId::AgentFiles, missing_agent_path),
        Err(ViewStateError::InvalidState)
    );

    let mut extra_nested = explorer_state();
    extra_nested["projects"][0]["menu"] = json!(true);
    assert_eq!(
        create(SideViewId::Explorer, extra_nested),
        Err(ViewStateError::InvalidState)
    );

    let mut extra_agent_row = agent_files_state();
    extra_agent_row["current_row"]["error"] = json!("transient");
    assert_eq!(
        create(SideViewId::AgentFiles, extra_agent_row),
        Err(ViewStateError::InvalidState)
    );

    let mut extra = commit_state();
    extra["position"] = json!(7);
    assert_eq!(
        create(SideViewId::Commit, extra),
        Err(ViewStateError::InvalidState)
    );
}

/// Explorer 持久分区可经强类型 API 读写，并按项目身份确定排序。
#[test]
fn explorer_state_typed_edits_roundtrip_through_the_schema() {
    use std::str::FromStr;

    use slterm_workspace::ProjectId;

    use super::{ExplorerState, SideViewPath};

    let project_a = ProjectId::from_str(PROJECT_A).unwrap();
    let project_b = ProjectId::from_str(PROJECT_B).unwrap();
    let mut explorer = ExplorerState::default();
    assert!(explorer.project(project_a).is_none());

    let project = explorer.project_mut(project_b);
    project.set_scroll(12.0);
    let project = explorer.project_mut(project_a);
    project.set_expanded(vec![
        SideViewPath::new("src".to_owned()).unwrap(),
        SideViewPath::new("docs".to_owned()).unwrap(),
    ]);
    project.set_current_row(Some(SideViewPath::new("src/main.rs".to_owned()).unwrap()));
    project.set_scroll(24.0);
    assert_eq!(explorer.project_mut(project_a).scroll(), 24.0);

    let state = SideViewState::Explorer(explorer);
    let encoded = state.to_view_state(&registry()).unwrap();
    let projects = encoded.state()["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(
        projects[0]["project_id"],
        json!(PROJECT_A),
        "分区必须按稳定身份排序"
    );
    assert_eq!(projects[0]["expanded"], json!(["docs", "src"]));
    assert_eq!(projects[0]["current_row"], json!("src/main.rs"));
    assert_eq!(projects[0]["scroll"], json!(24.0));
    assert!(
        projects[0].get("show_ignored").is_none(),
        "退休字段不得进入持久状态"
    );
    assert_eq!(projects[1]["project_id"], json!(PROJECT_B));
    assert_eq!(projects[1]["scroll"], json!(12.0));

    let restored = SideViewState::from_view_state(SideViewId::Explorer, encoded).unwrap();
    let SideViewState::Explorer(restored) = &restored else {
        unreachable!()
    };
    let project = restored.project(project_a).unwrap();
    let expanded = project
        .expanded()
        .map(SideViewPath::as_str)
        .collect::<Vec<_>>();
    assert_eq!(expanded, ["docs", "src"]);
    assert_eq!(project.current_row().unwrap().as_str(), "src/main.rs");
    assert_eq!(project.scroll(), 24.0);
}

/// Commit 持久展示参数可经强类型 API 读写并原样往返。
#[test]
fn commit_state_typed_edits_roundtrip_through_the_schema() {
    use super::CommitState;

    let mut commit = CommitState::default();
    assert!(!commit.show_ignored());
    commit.set_changes_collapsed(true);
    commit.set_unversioned_collapsed(true);
    commit.set_ignored_collapsed(true);
    commit.set_show_ignored(true);
    commit.set_scroll(36.0);

    let state = SideViewState::Commit(commit);
    let encoded = state.to_view_state(&registry()).unwrap();
    assert_eq!(encoded.state()["changes_collapsed"], json!(true));
    assert_eq!(encoded.state()["scroll"], json!(36.0));

    let restored = SideViewState::from_view_state(SideViewId::Commit, encoded).unwrap();
    let SideViewState::Commit(restored) = &restored else {
        unreachable!()
    };
    assert!(restored.changes_collapsed());
    assert!(restored.unversioned_collapsed());
    assert!(restored.ignored_collapsed());
    assert!(restored.show_ignored());
    assert_eq!(restored.scroll(), 36.0);
}

#[test]
fn agent_files_state_exposes_roots_and_current_row() {
    use super::side_view_state::SideViewPath;

    let root = root_identity(ROOT_A, ROOT_PATH_A);
    let moved = root_identity(ROOT_A, ROOT_PATH_B);
    let skills = SideViewPath::new("skills".to_owned()).unwrap();
    let mut state = AgentFilesState::default();
    state.set_root(&root, true, vec![skills.clone()]);
    let partitions: Vec<_> = state
        .partitions()
        .map(|(identity, expanded, directories)| (identity, expanded, directories.to_vec()))
        .collect();
    assert_eq!(partitions, vec![(root.clone(), true, vec![skills.clone()])]);
    assert!(
        state.partitions().all(|(identity, _, _)| identity != moved),
        "路径不同即不同身份"
    );

    state.set_current_row(&root, Some(skills.clone()));
    assert_eq!(state.current_row(), Some((root.clone(), Some(&skills))));
    state.set_current_row(&root, None);
    assert_eq!(state.current_row(), Some((root.clone(), None)));

    state.set_scroll(12.5);
    assert_eq!(state.scroll(), 12.5);
}

/// 旧版根身份按无记录处理；未来版本保持不可覆盖，两者都不伪装成字段损坏。
#[test]
fn agent_files_state_version_is_classified_before_fields() {
    let old = json!({
        "roots": [],
        "current_row": null,
        "scroll": 0.0
    });
    assert_eq!(
        restore_raw(SideViewId::AgentFiles, &old.to_string()),
        Err(ViewStateError::OutdatedVersion)
    );
    assert_eq!(
        create(SideViewId::AgentFiles, old),
        Err(ViewStateError::InvalidState)
    );

    let mut future = agent_files_state();
    future["version"] = json!(3);
    assert_eq!(
        restore_raw(SideViewId::AgentFiles, &future.to_string()),
        Err(ViewStateError::UnsupportedVersion)
    );

    let mut broken_new = agent_files_state();
    broken_new["roots"][0]
        .as_object_mut()
        .unwrap()
        .remove("root_path");
    assert_eq!(
        create(SideViewId::AgentFiles, broken_new),
        Err(ViewStateError::InvalidState)
    );
}

/// 同 id 不同路径是两个分区；按 id 删除全部身份并清空当前行。
#[test]
fn agent_files_identity_allows_moved_root_partitions_and_removes_all_by_id() {
    let root = root_identity(ROOT_A, ROOT_PATH_A);
    let moved = root_identity(ROOT_A, ROOT_PATH_B);
    let mut files = AgentFilesState::default();
    files.set_root(&root, true, Vec::new());
    files.set_root(&moved, false, Vec::new());
    files.set_current_row(&moved, None);
    let mut state = SideViewState::AgentFiles(files);
    assert_eq!(
        state.to_view_state(&registry()).unwrap().state()["roots"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    assert!(state.remove_agent_root(root.root_id()));
    let encoded = state.to_view_state(&registry()).unwrap();
    assert!(encoded.state()["roots"].as_array().unwrap().is_empty());
    assert_eq!(encoded.state()["current_row"], Value::Null);
}

/// 根路径身份只接受词法绝对路径，不做有损或相对路径猜测。
#[test]
fn agent_files_root_path_rejects_relative_and_control_characters() {
    for invalid in ["", "relative", "C:agents", "badpath"] {
        assert!(
            AgentRootPath::new(invalid.to_owned()).is_err(),
            "{invalid:?}"
        );
    }
    for valid in [r"C:\agents", "C:/agents", r"\\server\share", "/root"] {
        assert!(AgentRootPath::new(valid.to_owned()).is_ok(), "{valid:?}");
    }
}

fn recover_raw(view: SideViewId, state: &str) -> ViewStateRecovery {
    let envelope = envelope_json(view, state);
    ViewState::recover_canonical_json(&envelope, &key(view), &registry())
}

/// Nav 修复移除未知字段、丢弃非法/重复分区并归一滚动值，保留合法分区。
#[test]
fn nav_repair_preserves_valid_partitions_and_normalizes_minimum_schema() {
    let raw = format!(
        r#"{{
            "projects": [
                {{"project_id": "{PROJECT_A}", "expanded": true, "future": 1}},
                {{"project_id": "{PROJECT_A}", "expanded": false}},
                {{"project_id": "not-a-project", "expanded": true}},
                {{"expanded": true}}
            ],
            "scroll": -8.0,
            "unknown": "drop"
        }}"#
    );

    let ViewStateRecovery::Repaired(state) = recover_raw(SideViewId::Nav, &raw) else {
        panic!("Nav 记录必须可修复");
    };
    let SideViewState::Nav(nav) = SideViewState::from_view_state(SideViewId::Nav, state).unwrap()
    else {
        panic!("修复结果必须仍是 Nav");
    };
    assert_eq!(nav.project_count(), 1);
    assert_eq!(nav.scroll(), 0.0);
}

/// Explorer 修复丢弃非法路径分区字段，保留项目身份与可表达字段。
#[test]
fn explorer_repair_drops_invalid_expanded_and_current_row_entries() {
    let raw = format!(
        r#"{{
            "projects": [
                {{
                    "project_id": "{PROJECT_A}",
                    "expanded": ["src", "../escape", "src", "", "docs"],
                    "current_row": "../escape",
                    "scroll": 12.0,
                    "unknown": 1
                }},
                {{"project_id": "bad", "expanded": [], "current_row": null, "scroll": 0.0}}
            ],
            "extra": true
        }}"#
    );

    let ViewStateRecovery::Repaired(state) = recover_raw(SideViewId::Explorer, &raw) else {
        panic!("Explorer 记录必须可修复");
    };
    let SideViewState::Explorer(explorer) =
        SideViewState::from_view_state(SideViewId::Explorer, state).unwrap()
    else {
        panic!("修复结果必须仍是 Explorer");
    };
    let project = explorer.project(PROJECT_A.parse().unwrap()).unwrap();
    assert_eq!(
        project
            .expanded()
            .map(|path| path.as_str())
            .collect::<Vec<_>>(),
        vec!["docs", "src"]
    );
    assert_eq!(project.current_row(), None);
    assert_eq!(project.scroll(), 12.0);
}

/// AgentHistory 修复补齐缺省字段，重复项目分区只保留首个。
#[test]
fn agent_history_repair_keeps_first_partition_and_defaults_booleans() {
    let raw = format!(
        r#"{{
            "projects": [
                {{"project_id": "{PROJECT_B}", "expanded": true, "unknown": 1}},
                {{"project_id": "{PROJECT_B}", "expanded": false}},
                {{"project_id": "{PROJECT_A}"}}
            ],
            "scroll": "broken"
        }}"#
    );

    let ViewStateRecovery::Repaired(state) = recover_raw(SideViewId::AgentHistory, &raw) else {
        panic!("AgentHistory 记录必须可修复");
    };
    let SideViewState::AgentHistory(history) =
        SideViewState::from_view_state(SideViewId::AgentHistory, state).unwrap()
    else {
        panic!("修复结果必须仍是 AgentHistory");
    };
    assert!(
        history
            .project(PROJECT_B.parse().unwrap())
            .unwrap()
            .expanded()
    );
    assert!(
        !history
            .project(PROJECT_A.parse().unwrap())
            .unwrap()
            .expanded()
    );
    assert_eq!(history.scroll(), 0.0);
    assert!(history.paths().is_empty());
    assert!(
        history.path_unknown_expanded(),
        "缺失的未归属展开态按首次出现默认展开"
    );
    let encoded = SideViewState::AgentHistory(history)
        .to_view_state(&registry())
        .unwrap();
    assert_eq!(encoded.state()["version"], json!(1));
    assert_eq!(
        encoded
            .state()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "path_unknown_expanded",
            "paths",
            "projects",
            "scroll",
            "version"
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>(),
        "修复后的记录必须收敛到当前精确字段集"
    );
}

/// 旧记录显式折叠的未归属展开态迁移时不得被新默认覆盖。
#[test]
fn agent_history_repair_migrates_explicit_legacy_collapse() {
    let raw = format!(
        r#"{{"projects":[{{"project_id":"{PROJECT_A}","expanded":true}}],"unassigned_expanded":false,"scroll":0.0}}"#
    );
    let ViewStateRecovery::Repaired(state) = recover_raw(SideViewId::AgentHistory, &raw) else {
        panic!("旧版 AgentHistory 记录必须可修复");
    };
    let SideViewState::AgentHistory(history) =
        SideViewState::from_view_state(SideViewId::AgentHistory, state).unwrap()
    else {
        panic!("修复结果必须仍是 AgentHistory");
    };
    assert!(
        !history.path_unknown_expanded(),
        "显式折叠的旧值不得被新默认覆盖"
    );
    assert!(history.paths().is_empty());
}

/// AgentHistory 未来版本不得被修复器降级改写。
#[test]
fn agent_history_repair_rejects_future_version() {
    let raw = r#"{"version":2,"projects":[],"paths":[],"path_unknown_expanded":true,"scroll":0.0}"#
        .to_owned();
    assert!(matches!(
        recover_raw(SideViewId::AgentHistory, &raw),
        ViewStateRecovery::UnsupportedVersion
    ));
}

/// 路径分组按归一化键排序、首次出现默认展开，并随视图状态往返。
#[test]
fn agent_history_state_persists_path_groups_sorted_and_defaults_expanded() {
    use super::AgentHistoryState;

    let mut state = AgentHistoryState::default();
    assert!(
        state.path_unknown_expanded(),
        "路径未知分组首次出现默认展开"
    );
    assert!(state.path("d:/work/alpha").is_none());
    state.path_mut("d:/work/beta").unwrap().set_expanded(false);
    state.path_mut("d:/work/alpha").unwrap();
    assert!(state.path("d:/work/alpha").unwrap().expanded());
    assert!(!state.path("d:/work/beta").unwrap().expanded());

    let encoded = SideViewState::AgentHistory(state)
        .to_view_state(&registry())
        .unwrap();
    let paths = encoded.state()["paths"].as_array().unwrap();
    assert_eq!(paths[0]["path"], json!("d:/work/alpha"));
    assert_eq!(paths[1]["path"], json!("d:/work/beta"));
    assert_eq!(paths[0]["expanded"], json!(true));
    assert_eq!(paths[1]["expanded"], json!(false));

    let restored = SideViewState::from_view_state(SideViewId::AgentHistory, encoded).unwrap();
    let SideViewState::AgentHistory(restored) = restored else {
        unreachable!()
    };
    assert!(!restored.path("d:/work/beta").unwrap().expanded());
    assert!(restored.path("d:/work/alpha").unwrap().expanded());
}

/// 重复或空路径分组属于非法状态，不得静默去重。
#[test]
fn agent_history_state_rejects_duplicate_and_empty_path_groups() {
    let mut duplicate = agent_history_state();
    duplicate["paths"] = json!([
        {"path": "d:/work/alpha", "expanded": true},
        {"path": "d:/work/alpha", "expanded": false}
    ]);
    assert_eq!(
        create(SideViewId::AgentHistory, duplicate),
        Err(ViewStateError::InvalidState)
    );

    let mut empty = agent_history_state();
    empty["paths"] = json!([{"path": "  ", "expanded": true}]);
    assert_eq!(
        create(SideViewId::AgentHistory, empty),
        Err(ViewStateError::InvalidState)
    );
}

/// 新 schema 要求完整字段集与当前版本；缺失版本不得按默认值通过。
#[test]
fn agent_history_state_requires_version_and_path_fields() {
    let mut missing_version = agent_history_state();
    missing_version.as_object_mut().unwrap().remove("version");
    assert_eq!(
        create(SideViewId::AgentHistory, missing_version),
        Err(ViewStateError::InvalidState)
    );

    let mut missing_paths = agent_history_state();
    missing_paths.as_object_mut().unwrap().remove("paths");
    assert_eq!(
        create(SideViewId::AgentHistory, missing_paths),
        Err(ViewStateError::InvalidState)
    );
}

/// 严格信封损坏（含未知字段）、类型不匹配、未来版本与不可修复状态均不得修复。
#[test]
fn view_state_repair_rejects_unrepairable_and_versioned_records() {
    let state = nav_state();
    let identity = key(SideViewId::Nav).to_canonical_json().unwrap();
    let envelope = format!(
        r#"{{"key":{identity},"kind":"side_view","state":{state},"version":1,"envelope_future":true}}"#
    );
    assert!(matches!(
        ViewState::recover_canonical_json(&envelope, &key(SideViewId::Nav), &registry()),
        ViewStateRecovery::Unrepairable
    ));
    let repairable =
        format!(r#"{{"key":{identity},"kind":"side_view","state":{state},"version":1}}"#);
    assert!(matches!(
        ViewState::recover_canonical_json(&repairable, &key(SideViewId::Nav), &registry()),
        ViewStateRecovery::Valid(_)
    ));

    let mismatch = format!(r#"{{"key":{identity},"kind":"settings","state":{state},"version":1}}"#);
    assert!(matches!(
        ViewState::recover_canonical_json(&mismatch, &key(SideViewId::Nav), &registry()),
        ViewStateRecovery::Unrepairable
    ));

    let future = format!(r#"{{"key":{identity},"kind":"side_view","state":{state},"version":2}}"#);
    assert!(matches!(
        ViewState::recover_canonical_json(&future, &key(SideViewId::Nav), &registry()),
        ViewStateRecovery::UnsupportedVersion
    ));

    let scalar = format!(r#"{{"key":{identity},"kind":"side_view","state":7,"version":1}}"#);
    assert!(matches!(
        ViewState::recover_canonical_json(&scalar, &key(SideViewId::Nav), &registry()),
        ViewStateRecovery::Unrepairable
    ));
}

#[test]
fn runtime_setters_keep_scroll_path_root_and_row_invariants() {
    use super::side_view_state::{
        AgentFilesState, AgentHistoryState, AgentRootIdentity, AgentRootPath, NavigationState,
    };
    use slterm_settings::AgentRootId;
    use slterm_workspace::{ViewKeyKind, ViewStateDecodeError, ViewStateRegistry, ViewStateSchema};

    let mut nav = NavigationState::default();
    nav.set_scroll(-5.0);
    assert_eq!(nav.scroll(), 0.0);
    nav.set_scroll(f64::NAN);
    assert_eq!(nav.scroll(), 0.0);

    let mut history = AgentHistoryState::default();
    assert!(history.path_mut("   ").is_err());
    history.path_mut(r"D:\Work\X").unwrap().set_expanded(false);
    assert!(history.path("d:/work/x").is_some());

    let first = AgentRootIdentity::new(
        AgentRootId::from_bytes([
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2c,
        ])
        .unwrap(),
        AgentRootPath::new(r"C:\b".to_owned()).unwrap(),
    );
    let second = AgentRootIdentity::new(
        AgentRootId::from_bytes([
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2d,
        ])
        .unwrap(),
        AgentRootPath::new(r"C:\a".to_owned()).unwrap(),
    );
    let mut files = AgentFilesState::default();
    files.set_root(&first, true, Vec::new());
    files.set_root(&second, false, Vec::new());
    let identities: Vec<_> = files
        .partitions()
        .map(|(identity, _, _)| identity)
        .collect();
    assert!(identities.windows(2).all(|pair| pair[0] <= pair[1]));
    let unknown = AgentRootIdentity::new(
        AgentRootId::from_bytes([
            0x01, 0x8f, 0x2f, 0x7c, 0x8f, 0x5a, 0x7c, 0x3d, 0x9e, 0x2b, 0x4a, 0x6f, 0x8c, 0x1d,
            0x0e, 0x2e,
        ])
        .unwrap(),
        AgentRootPath::new(r"C:\z".to_owned()).unwrap(),
    );
    files.set_current_row(&first, None);
    assert!(files.current_row().is_some());
    files.set_current_row(&unknown, None);
    assert!(files.current_row().is_none());

    fn passthrough(_: &ViewKey, _: &str) -> Result<Value, ViewStateDecodeError> {
        Ok(json!({"projects": [], "scroll": -3.0}))
    }
    let forged_registry =
        ViewStateRegistry::new(&[ViewStateSchema::new(ViewKeyKind::SideView, passthrough)])
            .unwrap();
    let forged = ViewState::new(&key(SideViewId::Nav), json!({}), &forged_registry).unwrap();
    assert!(SideViewState::from_view_state(SideViewId::Nav, forged).is_err());

    for (version, expected) in [
        ("2.0", ViewStateRecovery::UnsupportedVersion),
        (
            "18446744073709551616",
            ViewStateRecovery::UnsupportedVersion,
        ),
        ("-1", ViewStateRecovery::Unrepairable),
        ("\"2\"", ViewStateRecovery::Unrepairable),
    ] {
        let state = format!(
            r#"{{"version":{version},"projects":[],"paths":[],"path_unknown_expanded":true,"scroll":0.0}}"#
        );
        let identity = key(SideViewId::AgentHistory).to_canonical_json().unwrap();
        let envelope =
            format!(r#"{{"key":{identity},"kind":"side_view","state":{state},"version":1}}"#);
        assert_eq!(
            ViewState::recover_canonical_json(
                &envelope,
                &key(SideViewId::AgentHistory),
                &registry()
            ),
            expected,
            "{version}"
        );
    }
}
