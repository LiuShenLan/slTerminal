//! ProjectLayout 领域行为与规范 DTO 测试。

use std::collections::BTreeSet;
use std::str::FromStr;

use proptest::prelude::*;
use slterm_split::SplitDirection;

use crate::{
    LayoutDtoError, LayoutError, LogicalSize, PanelGroup, PanelGroupId, ProjectId, ProjectLayout,
    TerminalId, ViewKey, ViewKeyError,
};

fn project(sequence: u8) -> ProjectId {
    ProjectId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{sequence:02x}")).unwrap()
}

fn group_id(sequence: u8) -> PanelGroupId {
    PanelGroupId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{sequence:02x}")).unwrap()
}

fn terminal(sequence: u8) -> TerminalId {
    TerminalId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d00{sequence:02x}")).unwrap()
}

fn view(project_id: ProjectId, sequence: u8) -> ViewKey {
    ViewKey::Terminal {
        project_id,
        terminal_id: terminal(sequence),
    }
}

fn single_layout_fixture() -> (ProjectLayout, String) {
    let (layout, first) = single_layout();
    let key = first.to_canonical_json().unwrap();
    let project = project(1).to_string();
    let group = group_id(1).to_string();
    let json = format!(
        r#"{{"groups":[{{"active":{key},"group_id":"{group}","views":[{key}]}}],"kind":"project_layout","project_id":"{project}","tree":{{"group_id":"{group}","kind":"group"}},"version":1}}"#
    );
    (layout, json)
}

fn single_layout() -> (ProjectLayout, ViewKey) {
    let project_id = project(1);
    let first = view(project_id, 1);
    let group = PanelGroup::new(vec![first.clone()], first.clone()).unwrap();
    (
        ProjectLayout::new(project_id, group_id(1), group).unwrap(),
        first,
    )
}

#[test]
fn project_layout_rejects_views_outside_project_scope() {
    for foreign in [view(project(2), 1), ViewKey::AppSettingsOverlay] {
        let group = PanelGroup::new(vec![foreign.clone()], foreign).unwrap();
        assert_eq!(
            ProjectLayout::new(project(1), group_id(1), group),
            Err(LayoutError::ProjectMismatch)
        );
    }
}

#[test]
fn project_layout_group_commands_reject_invalid_references_without_mutation() {
    let (original, first) = single_layout();
    let second = view(project(1), 2);

    for (target, content, expected) in [
        (1, first.clone(), LayoutError::DuplicateView),
        (1, view(project(2), 2), LayoutError::ProjectMismatch),
        (1, ViewKey::AppSettingsOverlay, LayoutError::ProjectMismatch),
        (9, second.clone(), LayoutError::GroupNotFound),
    ] {
        let mut layout = original.clone();
        assert_eq!(layout.insert_view(group_id(target), content), Err(expected));
        assert_eq!(layout, original);
    }

    let mut layout = original.clone();
    assert_eq!(
        layout.activate_view(group_id(1), &second),
        Err(LayoutError::ViewNotFound)
    );
    assert_eq!(
        layout.activate_view(group_id(9), &first),
        Err(LayoutError::GroupNotFound)
    );
    assert_eq!(layout.close_view(&second), Err(LayoutError::ViewNotFound));
    let new_group = PanelGroup::new(vec![second.clone()], second).unwrap();
    assert_eq!(
        layout.open_first_group(group_id(2), new_group),
        Err(LayoutError::LayoutNotEmpty)
    );
    assert_eq!(layout, original);
}

#[test]
fn project_layout_dto_rejects_duplicate_fields_and_nested_view_failures() {
    let (_, valid) = single_layout_fixture();
    let duplicate_groups = valid.replacen(r#""groups":["#, r#""groups":[],"groups":["#, 1);
    let duplicate_view_kind = valid.replacen(
        r#""active":{"kind":"terminal""#,
        r#""active":{"kind":"editor","kind":"terminal""#,
        1,
    );
    assert_eq!(
        ProjectLayout::from_canonical_json(&duplicate_groups),
        Err(LayoutDtoError::InvalidStructure)
    );
    assert_eq!(
        ProjectLayout::from_canonical_json(&duplicate_view_kind),
        Err(LayoutDtoError::ViewKey(ViewKeyError::InvalidStructure))
    );

    let mut group_extra: serde_json::Value = serde_json::from_str(&valid).unwrap();
    group_extra["groups"][0]["extra"] = serde_json::Value::Null;
    let mut tree_extra: serde_json::Value = serde_json::from_str(&valid).unwrap();
    tree_extra["tree"]["extra"] = serde_json::Value::Null;
    let mut unknown_tree_kind: serde_json::Value = serde_json::from_str(&valid).unwrap();
    unknown_tree_kind["tree"]["kind"] = serde_json::Value::String("future".to_owned());
    for value in [group_extra, tree_extra, unknown_tree_kind] {
        assert_eq!(
            ProjectLayout::from_canonical_json(&value.to_string()),
            Err(LayoutDtoError::InvalidStructure)
        );
    }

    let unknown_view = valid.replacen(r#""kind":"terminal""#, r#""kind":"future_view""#, 1);
    assert_eq!(
        ProjectLayout::from_canonical_json(&unknown_view),
        Err(LayoutDtoError::ViewKey(ViewKeyError::UnknownKind))
    );
    let unknown_view_with_fields = unknown_view.replacen(
        r#""kind":"future_view""#,
        r#""kind":"future_view","future_field":null"#,
        1,
    );
    assert_eq!(
        ProjectLayout::from_canonical_json(&unknown_view_with_fields),
        Err(LayoutDtoError::ViewKey(ViewKeyError::UnknownKind))
    );
    let unsupported_view = valid.replacen(r#""version":1"#, r#""version":2"#, 1);
    assert_eq!(
        ProjectLayout::from_canonical_json(&unsupported_view),
        Err(LayoutDtoError::ViewKey(ViewKeyError::UnsupportedVersion))
    );
}

fn group_for_view(layout: &ProjectLayout, view: &ViewKey) -> PanelGroupId {
    layout
        .group_ids()
        .into_iter()
        .find(|group_id| layout.group(*group_id).unwrap().views().contains(view))
        .unwrap()
}

const PROPERTY_VIEWPORT: LogicalSize = LogicalSize::new(4096.0, 4096.0);

fn split_request(extra: u8) -> SplitDirection {
    if extra.is_multiple_of(2) {
        SplitDirection::LeftRight
    } else {
        SplitDirection::TopBottom
    }
}

fn check_layout(layout: &ProjectLayout, expected: &[ViewKey]) -> Result<(), TestCaseError> {
    let actual = layout.view_keys();
    prop_assert_eq!(actual.len(), expected.len());
    for (index, view) in actual.iter().enumerate() {
        prop_assert!(!actual[..index].contains(view));
    }
    for view in expected {
        prop_assert_eq!(
            actual.iter().filter(|candidate| *candidate == view).count(),
            1
        );
    }
    let group_ids = layout.group_ids();
    let unique_ids: BTreeSet<_> = group_ids.iter().copied().collect();
    prop_assert_eq!(unique_ids.len(), group_ids.len());
    for group_id in group_ids {
        let group = layout.group(group_id).unwrap();
        prop_assert!(!group.views().is_empty());
        prop_assert!(group.views().contains(group.active()));
    }
    if let Some(tree) = layout.tree() {
        let rendered = tree.layout(
            slterm_split::Rect::new(0.0, 0.0, PROPERTY_VIEWPORT.width, PROPERTY_VIEWPORT.height),
            1.0,
            1.0,
            slterm_split::DIVIDER_GAP,
            false,
        );
        prop_assert_eq!(rendered.panes.len(), layout.group_ids().len());
        for (_, rect) in rendered.panes {
            prop_assert!(rect.w >= 120.0 && rect.h >= 80.0);
            prop_assert!(rect.x >= 0.0 && rect.y >= 0.0);
            prop_assert!(rect.x + rect.w <= PROPERTY_VIEWPORT.width);
            prop_assert!(rect.y + rect.h <= PROPERTY_VIEWPORT.height);
        }
    }
    let json = layout.to_canonical_json().unwrap();
    let restored = ProjectLayout::from_canonical_json(&json).unwrap();
    prop_assert_eq!(&restored, layout);
    prop_assert_eq!(restored.to_canonical_json().unwrap(), json);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 随机布局操作不得重复或丢失 ViewKey，且每步都可规范往返。
    #[test]
    fn project_layout_properties_random_operations_preserve_views_and_dto(
        operations in prop::collection::vec(any::<(u8, u8, u8)>(), 1..48),
    ) {
        let project_id = project(1);
        let first = view(project_id, 0);
        let group = PanelGroup::new(vec![first.clone()], first.clone()).unwrap();
        let mut layout = ProjectLayout::new(project_id, group_id(0), group).unwrap();
        let mut expected = vec![first];
        let mut next = 1_u8;

        for (operation, selector, extra) in operations {
            match operation % 8 {
                0 => {
                    let key = view(project_id, next);
                    let group = PanelGroup::new(vec![key.clone()], key.clone()).unwrap();
                    let group_ids = layout.group_ids();
                    if group_ids.is_empty() {
                        layout.open_first_group(group_id(next), group).unwrap();
                    } else {
                        layout
                            .insert_view(group_ids[selector as usize % group_ids.len()], key.clone())
                            .unwrap();
                    }
                    expected.push(key);
                    next += 1;
                }
                1 if !layout.group_ids().is_empty() => {
                    let key = view(project_id, next);
                    let group = PanelGroup::new(vec![key.clone()], key.clone()).unwrap();
                    let group_ids = layout.group_ids();
                    let target = group_ids[selector as usize % group_ids.len()];
                    let direction = split_request(extra);
                    let before = layout.clone();
                    match layout.split(
                        target,
                        group_id(next),
                        group,
                        direction,
                        0.5,
                        PROPERTY_VIEWPORT,
                    ) {
                        Ok(()) => {
                            expected.push(key);
                            next += 1;
                        }
                        Err(LayoutError::InsufficientSpace) => {
                            prop_assert_eq!(&layout, &before);
                        }
                        Err(error) => panic!("随机拆分出现意外错误：{error:?}"),
                    }
                }
                2 if !layout.group_ids().is_empty() => {
                    let keys = layout.view_keys();
                    let key = keys[selector as usize % keys.len()].clone();
                    let group_ids = layout.group_ids();
                    let source = group_for_view(&layout, &key);
                    let mut target_index = extra as usize % group_ids.len();
                    if source == group_ids[target_index]
                        && layout.group(source).unwrap().views().len() == 1
                    {
                        if group_ids.len() == 1 {
                            check_layout(&layout, &expected)?;
                            continue;
                        }
                        target_index = (target_index + 1) % group_ids.len();
                    }
                    let direction = split_request(selector);
                    let before = layout.clone();
                    match layout.split_view(
                        &key,
                        group_ids[target_index],
                        group_id(next),
                        direction,
                        0.5,
                        PROPERTY_VIEWPORT,
                    ) {
                        Ok(()) => next += 1,
                        Err(LayoutError::InsufficientSpace) => {
                            prop_assert_eq!(&layout, &before);
                        }
                        Err(error) => panic!("随机视图拆分出现意外错误：{error:?}"),
                    }
                }
                3 if !layout.group_ids().is_empty() => {
                    let keys = layout.view_keys();
                    let key = keys[selector as usize % keys.len()].clone();
                    let source = group_for_view(&layout, &key);
                    let group_ids = layout.group_ids();
                    let target = group_ids[extra as usize % group_ids.len()];
                    let target_len = layout.group(target).unwrap().views().len();
                    let positions = if source == target { target_len } else { target_len + 1 };
                    let target_index = (selector as usize + extra as usize) % positions;
                    layout.move_view(&key, target, target_index).unwrap();
                }
                4 if layout.group_ids().len() >= 2 => {
                    let group_ids = layout.group_ids();
                    let source_index = selector as usize % group_ids.len();
                    let target_index = (source_index + 1 + extra as usize % (group_ids.len() - 1))
                        % group_ids.len();
                    layout
                        .merge_groups(group_ids[source_index], group_ids[target_index])
                        .unwrap();
                }
                5 if !layout.group_ids().is_empty() => {
                    let keys = layout.view_keys();
                    let key = keys[selector as usize % keys.len()].clone();
                    layout.close_view(&key).unwrap();
                    expected.retain(|candidate| candidate != &key);
                }
                6 if !layout.group_ids().is_empty() => {
                    let group_ids = layout.group_ids();
                    let group_id = group_ids[selector as usize % group_ids.len()];
                    let group = layout.group(group_id).unwrap();
                    let key = group.views()[extra as usize % group.views().len()].clone();
                    layout.activate_view(group_id, &key).unwrap();
                }
                7 => {
                    if let Some(tree) = layout.tree() {
                        let paths = tree
                            .layout(
                                slterm_split::Rect::new(
                                    0.0,
                                    0.0,
                                    PROPERTY_VIEWPORT.width,
                                    PROPERTY_VIEWPORT.height,
                                ),
                                1.0,
                                1.0,
                                slterm_split::DIVIDER_GAP,
                                false,
                            )
                            .dividers
                            .into_iter()
                            .map(|divider| divider.path)
                            .collect::<Vec<_>>();
                        if !paths.is_empty() {
                            let before = layout.clone();
                            let ratio = [0.25, 0.5, 0.75][extra as usize % 3];
                            let path = &paths[selector as usize % paths.len()];
                            match layout.resize_split(path, ratio, PROPERTY_VIEWPORT) {
                                Ok(()) => {}
                                Err(LayoutError::InsufficientSpace) => {
                                    prop_assert_eq!(&layout, &before);
                                }
                                Err(error) => panic!("随机尺寸调整出现意外错误：{error:?}"),
                            }
                        }
                    }
                }
                _ => {}
            }
            check_layout(&layout, &expected)?;
        }
    }
}
