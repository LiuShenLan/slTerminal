use std::str::FromStr;

use slterm_path::CanonicalPath;

use crate::{
    PanelGroup, PanelGroupId, Project, ProjectId, ProjectLayout, ProjectRegistry,
    ProjectRegistryError, ProjectRootStatus, TerminalId, ViewKey,
};

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
const PROJECT_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
const GROUP_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a";
const TERMINAL_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a";

fn id(text: &str) -> ProjectId {
    ProjectId::from_str(text).unwrap()
}

fn root(text: &str) -> CanonicalPath {
    CanonicalPath::new(text).unwrap()
}

fn add(registry: &mut ProjectRegistry, project: &str, path: &str) {
    registry.add_project(id(project), root(path)).unwrap();
}

/// 给项目放入可区分的非空布局，避免空布局掩盖关联被重置的问题。
fn populate_layout(registry: &mut ProjectRegistry, project: &str) {
    let project_id = id(project);
    let view = ViewKey::Terminal {
        project_id,
        terminal_id: TerminalId::from_str(TERMINAL_A).unwrap(),
    };
    let group = PanelGroup::new(vec![view.clone()], view.clone()).unwrap();
    registry
        .edit_layout(project_id, |layout| {
            layout.open_first_group(PanelGroupId::from_str(GROUP_A).unwrap(), group)
        })
        .expect("已登记项目必须提供受控的事务式布局编辑");
    assert_eq!(
        registry.project(project_id).unwrap().layout().view_keys(),
        vec![view]
    );
}

/// 持久恢复同样受显示名忽略大小写唯一约束。
#[test]
fn project_registry_rejects_case_insensitive_duplicate_names_on_restore() {
    let alpha = Project::restore(
        id(PROJECT_A),
        root("D:/work/alpha"),
        "Alpha".to_owned(),
        ProjectLayout::empty(id(PROJECT_A)),
        ProjectRootStatus::Ready,
    )
    .unwrap();
    let beta = Project::restore(
        id(PROJECT_B),
        root("D:/work/beta"),
        "alpha".to_owned(),
        ProjectLayout::empty(id(PROJECT_B)),
        ProjectRootStatus::Ready,
    )
    .unwrap();

    assert_eq!(
        ProjectRegistry::restore(vec![alpha, beta], Some(id(PROJECT_A))),
        Err(ProjectRegistryError::DuplicateDisplayName(id(PROJECT_A)))
    );
}

/// 排序只改变导航顺序，不改变活跃项目；非法索引不得产生部分移动。
#[test]
fn project_registry_reorder_preserves_active_and_rejects_bad_index() {
    let mut registry = ProjectRegistry::new();
    for (id_text, path) in [
        (PROJECT_A, "D:/work/a"),
        (PROJECT_B, "D:/work/b"),
        (PROJECT_C, "D:/work/c"),
    ] {
        registry.add_project(id(id_text), root(path)).unwrap();
    }
    registry.activate_project(id(PROJECT_B)).unwrap();

    assert_eq!(registry.move_project(id(PROJECT_A), 2), Ok(()));
    assert_eq!(
        registry
            .projects()
            .iter()
            .map(|project| project.id())
            .collect::<Vec<_>>(),
        vec![id(PROJECT_B), id(PROJECT_C), id(PROJECT_A)]
    );
    assert_eq!(registry.active(), Some(id(PROJECT_B)));
    let before_invalid_move = registry.projects().to_vec();
    assert_eq!(
        registry.move_project(id(PROJECT_A), 3),
        Err(ProjectRegistryError::InvalidProjectIndex)
    );
    assert_eq!(registry.projects(), before_invalid_move);
    assert_eq!(registry.active(), Some(id(PROJECT_B)));
}

/// 重定位冲突保留全部关联；成功只替换根，不改身份、名称、布局或活跃项。
#[test]
fn project_registry_relocation_preserves_layout_and_is_atomic() {
    let mut registry = ProjectRegistry::new();
    add(&mut registry, PROJECT_A, "D:/work/a");
    add(&mut registry, PROJECT_B, "D:/work/b");
    registry.activate_project(id(PROJECT_A)).unwrap();
    populate_layout(&mut registry, PROJECT_A);
    let original = registry.project(id(PROJECT_A)).unwrap().clone();

    assert_eq!(
        registry.relocate_project(id(PROJECT_A), root("D:/work/b")),
        Err(ProjectRegistryError::DuplicateRoot(id(PROJECT_B)))
    );
    assert_eq!(registry.project(id(PROJECT_A)), Some(&original));
    assert_eq!(
        registry.relocate_project(id(PROJECT_A), root("D:/new/root")),
        Ok(())
    );
    let relocated = registry.project(id(PROJECT_A)).unwrap();
    assert_eq!(relocated.id(), original.id());
    assert_eq!(relocated.display_name(), original.display_name());
    assert_eq!(relocated.layout(), original.layout());
    assert_eq!(
        relocated.root().as_path(),
        std::path::Path::new("D:/new/root")
    );
    assert_eq!(registry.active(), Some(id(PROJECT_A)));
}

/// 持久恢复保留全部项目字段，并拒绝身份、名称、布局和活跃关系损坏。
#[test]
fn project_registry_restore_preserves_metadata_and_rejects_invalid_relations() {
    let restored_a = Project::restore(
        id(PROJECT_A),
        root("D:/work/a"),
        "custom".to_owned(),
        ProjectLayout::empty(id(PROJECT_A)),
        ProjectRootStatus::Inaccessible,
    );
    assert!(restored_a.is_ok(), "合法项目必须可精确恢复");
    let restored_a = restored_a.unwrap();
    assert_eq!(restored_a.display_name(), "custom");
    assert_eq!(restored_a.root_status(), ProjectRootStatus::Inaccessible);

    let restored_b = Project::restore(
        id(PROJECT_B),
        root("D:/work/b"),
        "custom-b".to_owned(),
        ProjectLayout::empty(id(PROJECT_B)),
        ProjectRootStatus::RelocationRequired,
    )
    .unwrap();
    let restored = ProjectRegistry::restore(
        vec![restored_a.clone(), restored_b.clone()],
        Some(id(PROJECT_B)),
    );
    assert!(restored.is_ok(), "合法项目集合必须可恢复");
    let restored = restored.unwrap();
    assert_eq!(restored.projects(), &[restored_a.clone(), restored_b]);
    assert_eq!(restored.active(), Some(id(PROJECT_B)));

    assert_eq!(
        Project::restore(
            id(PROJECT_A),
            root("D:/work/a"),
            " \t ".to_owned(),
            ProjectLayout::empty(id(PROJECT_A)),
            ProjectRootStatus::Ready
        ),
        Err(ProjectRegistryError::EmptyName)
    );
    let long_name = "界".repeat(81);
    let restored_long_name = Project::restore(
        id(PROJECT_A),
        root("D:/work/a"),
        long_name.clone(),
        ProjectLayout::empty(id(PROJECT_A)),
        ProjectRootStatus::Ready,
    );
    assert!(
        restored_long_name.is_ok(),
        "长默认名及消歧后缀必须可精确恢复"
    );
    assert_eq!(restored_long_name.unwrap().display_name(), long_name);
    assert_eq!(
        Project::restore(
            id(PROJECT_A),
            root("D:/work/a"),
            "custom".to_owned(),
            ProjectLayout::empty(id(PROJECT_B)),
            ProjectRootStatus::Ready
        ),
        Err(ProjectRegistryError::LayoutProjectMismatch)
    );
    assert_eq!(
        ProjectRegistry::restore(
            vec![restored_a.clone(), restored_a.clone()],
            Some(id(PROJECT_A))
        ),
        Err(ProjectRegistryError::DuplicateProject)
    );
    assert_eq!(
        ProjectRegistry::restore(vec![restored_a.clone()], Some(id(PROJECT_B))),
        Err(ProjectRegistryError::ProjectNotFound)
    );
    assert_eq!(
        ProjectRegistry::restore(vec![restored_a.clone()], None),
        Err(ProjectRegistryError::ProjectNotFound)
    );
    assert_eq!(
        ProjectRegistry::restore(Vec::new(), Some(id(PROJECT_A))),
        Err(ProjectRegistryError::ProjectNotFound)
    );
    assert!(ProjectRegistry::restore(Vec::new(), None).is_ok());

    let duplicate_root = Project::restore(
        id(PROJECT_B),
        root("D:/work/a"),
        "other".to_owned(),
        ProjectLayout::empty(id(PROJECT_B)),
        ProjectRootStatus::Ready,
    )
    .unwrap();
    assert_eq!(
        ProjectRegistry::restore(
            vec![restored_a.clone(), duplicate_root],
            Some(id(PROJECT_A))
        ),
        Err(ProjectRegistryError::DuplicateRoot(id(PROJECT_A)))
    );

    let duplicate_group_projects = [PROJECT_A, PROJECT_B].map(|project| {
        let project_id = id(project);
        let view = ViewKey::Terminal {
            project_id,
            terminal_id: TerminalId::from_str(TERMINAL_A).unwrap(),
        };
        let layout = ProjectLayout::new(
            project_id,
            PanelGroupId::from_str(GROUP_A).unwrap(),
            PanelGroup::new(vec![view.clone()], view).unwrap(),
        )
        .unwrap();
        Project::restore(
            project_id,
            root(if project == PROJECT_A {
                "D:/work/a"
            } else {
                "D:/work/b"
            }),
            format!("custom-{project}"),
            layout,
            ProjectRootStatus::Ready,
        )
        .unwrap()
    });
    assert_eq!(
        ProjectRegistry::restore(
            duplicate_group_projects.into_iter().collect(),
            Some(id(PROJECT_A))
        ),
        Err(ProjectRegistryError::DuplicatePanelGroup(
            PanelGroupId::from_str(GROUP_A).unwrap()
        ))
    );
}
