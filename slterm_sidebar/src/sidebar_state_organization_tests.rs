use slterm_workspace::SideViewId;

use crate::{ButtonPlacement, SideSlot, SidebarError, SidebarState, SidebarTransition};

type OrganizationOperation = Box<dyn Fn(&mut SidebarState)>;

fn assert_transition(
    transition: &SidebarTransition,
    opened: &[SideViewId],
    closed: &[SideViewId],
    focus: Option<SideViewId>,
) {
    assert_eq!(transition.opened, opened);
    assert_eq!(transition.closed, closed);
    assert_eq!(transition.focus, focus);
}

fn two_open_views() -> SidebarState {
    let mut state = SidebarState::default();
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
        )
        .unwrap();
    state.click_button(SideViewId::Explorer).unwrap();
    state
}

#[test]
fn organization_removing_entry_closes_open_view_and_keeps_registry_complete() {
    let mut state = SidebarState::default();
    let transition = state.set_button_hidden(SideViewId::Nav, true);

    assert_transition(&transition, &[], &[SideViewId::Nav], None);
    assert_eq!(state.open_view(SideSlot::Upper), None);
    assert!(!state.button_is_visible(SideViewId::Nav));
    assert!(!state.buttons(SideSlot::Upper).contains(&SideViewId::Nav));
    assert_eq!(state.hidden_buttons(), vec![SideViewId::Nav]);
    assert_eq!(state.visible_buttons(), SideViewId::ALL[1..].to_vec());
    // 入口移除后活动栏仍持有完整视图登记，恢复后可回到组织状态。
    assert_eq!(
        state.hidden_button_anchor(SideViewId::Nav),
        Some((SideSlot::Upper, None))
    );
}

#[test]
fn organization_restore_returns_entry_to_recorded_slot_and_neighbor_anchor() {
    let mut state = SidebarState::default();
    state.set_button_hidden(SideViewId::Nav, true);
    state.set_button_hidden(SideViewId::Explorer, true);

    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::AgentFiles
        ]
    );
    let transition = state.restore_hidden_buttons();

    assert_transition(&transition, &[], &[], None);
    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
    assert!(state.hidden_buttons().is_empty());
}

#[test]
fn organization_restore_returns_entry_to_lower_slot_after_neighbor() {
    let mut state = SidebarState::default();
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
        )
        .unwrap();
    state.set_button_hidden(SideViewId::Explorer, true);

    assert_eq!(state.buttons(SideSlot::Lower), &[]);
    assert_eq!(
        state.hidden_button_anchor(SideViewId::Explorer),
        Some((SideSlot::Lower, None))
    );
    state.restore_hidden_buttons();

    assert_eq!(state.buttons(SideSlot::Lower), [SideViewId::Explorer]);
}

#[test]
fn organization_restore_falls_back_to_default_slot_end_when_anchor_is_invalid() {
    let mut state = SidebarState::default();
    // Commit 的锚点邻居是 Explorer；邻居被移到另一槽后锚点失效。
    state.set_button_hidden(SideViewId::Commit, true);
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
        )
        .unwrap();

    state.restore_hidden_buttons();

    assert_eq!(state.button_slot(SideViewId::Commit), SideSlot::Upper);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::Nav,
            SideViewId::AgentHistory,
            SideViewId::AgentFiles,
            SideViewId::Commit,
        ],
        "锚点失效时按描述符默认槽末位恢复"
    );
}

#[test]
fn organization_placing_unopened_button_in_empty_visible_slot_opens_dual_pane() {
    let mut state = SidebarState::default();
    let transition = state
        .place_button(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
            true,
        )
        .unwrap();

    assert_transition(
        &transition,
        &[SideViewId::Explorer],
        &[],
        Some(SideViewId::Explorer),
    );
    assert_eq!(state.open_view(SideSlot::Upper), Some(SideViewId::Nav));
    assert_eq!(state.open_view(SideSlot::Lower), Some(SideViewId::Explorer));
    assert_eq!(
        state.buttons(SideSlot::Lower),
        [SideViewId::Explorer],
        "拖入下半区的按钮必须落在下半区"
    );
}

#[test]
fn organization_placing_unopened_button_in_empty_hidden_slot_only_moves_button() {
    let mut state = SidebarState::default();
    state.toggle_sidebar();
    let transition = state
        .place_button(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
            true,
        )
        .unwrap();

    assert_transition(&transition, &[], &[], None);
    assert_eq!(state.open_view(SideSlot::Lower), None);
    assert_eq!(state.buttons(SideSlot::Lower), [SideViewId::Explorer]);
    assert!(!state.is_visible());
}

#[test]
fn organization_placing_unopened_button_into_occupied_slot_keeps_target_view() {
    let mut state = two_open_views();
    let transition = state
        .place_button(
            SideViewId::AgentHistory,
            SideSlot::Lower,
            ButtonPlacement::After(SideViewId::Explorer),
            true,
        )
        .unwrap();

    assert_transition(&transition, &[], &[], None);
    assert_eq!(state.open_view(SideSlot::Lower), Some(SideViewId::Explorer));
    assert_eq!(
        state.buttons(SideSlot::Lower),
        [SideViewId::Explorer, SideViewId::AgentHistory]
    );
}

#[test]
fn organization_placing_open_view_into_empty_slot_migrates_view() {
    for placement in [ButtonPlacement::Start, ButtonPlacement::End] {
        let mut state = SidebarState::default();
        let transition = state
            .place_button(SideViewId::Nav, SideSlot::Lower, placement, true)
            .unwrap();

        assert_transition(&transition, &[], &[], None);
        assert!(transition.was_visible && transition.is_visible);
        assert_eq!(state.open_view(SideSlot::Upper), None);
        assert_eq!(state.open_view(SideSlot::Lower), Some(SideViewId::Nav));
        assert_eq!(state.open_slot(SideViewId::Nav), Some(SideSlot::Lower));
    }
}

#[test]
fn organization_placing_open_view_into_occupied_slot_closes_source_view() {
    let mut state = two_open_views();
    let transition = state
        .place_button(
            SideViewId::Nav,
            SideSlot::Lower,
            ButtonPlacement::Before(SideViewId::Explorer),
            true,
        )
        .unwrap();

    assert_transition(&transition, &[], &[SideViewId::Nav], None);
    assert_eq!(state.open_view(SideSlot::Upper), None);
    assert_eq!(state.open_view(SideSlot::Lower), Some(SideViewId::Explorer));
    assert_eq!(
        state.buttons(SideSlot::Lower),
        [SideViewId::Nav, SideViewId::Explorer]
    );
}

#[test]
fn organization_same_slot_placement_uses_before_and_after_anchors() {
    let mut state = SidebarState::default();
    state.set_button_hidden(SideViewId::AgentHistory, true);

    let moved = state
        .place_button(
            SideViewId::AgentFiles,
            SideSlot::Upper,
            ButtonPlacement::Before(SideViewId::Nav),
            false,
        )
        .unwrap();
    assert_transition(&moved, &[], &[], None);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::AgentFiles,
            SideViewId::Nav,
            SideViewId::Explorer,
            SideViewId::Commit
        ]
    );

    state
        .place_button(
            SideViewId::AgentFiles,
            SideSlot::Upper,
            ButtonPlacement::After(SideViewId::Commit),
            false,
        )
        .unwrap();
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::Nav,
            SideViewId::Explorer,
            SideViewId::Commit,
            SideViewId::AgentFiles
        ]
    );
}

#[test]
fn organization_placement_at_original_position_is_a_no_op() {
    let mut state = SidebarState::default();
    let before = state.clone();

    let transition = state
        .place_button(
            SideViewId::AgentHistory,
            SideSlot::Upper,
            ButtonPlacement::Before(SideViewId::Explorer),
            true,
        )
        .unwrap();
    // 移除源之后 AgentHistory 恰好位于 Explorer 之前，顺序不变。
    assert_transition(&transition, &[], &[], None);
    assert_eq!(state, before);
}

#[test]
fn organization_anchor_on_self_is_a_no_op() {
    let mut state = SidebarState::default();
    let before = state.clone();

    for placement in [
        ButtonPlacement::Before(SideViewId::Nav),
        ButtonPlacement::After(SideViewId::Nav),
    ] {
        let transition = state
            .place_button(SideViewId::Nav, SideSlot::Upper, placement, false)
            .unwrap();
        assert_transition(&transition, &[], &[], None);
        assert_eq!(state, before);
    }
}

#[test]
fn organization_hidden_entry_cannot_be_drag_source_or_target_anchor() {
    let mut state = SidebarState::default();
    state.set_button_hidden(SideViewId::AgentHistory, true);
    let before = state.clone();

    assert_eq!(
        state.place_button(
            SideViewId::AgentHistory,
            SideSlot::Lower,
            ButtonPlacement::Start,
            false,
        ),
        Err(SidebarError::HiddenButton)
    );
    assert_eq!(
        state.place_button(
            SideViewId::AgentFiles,
            SideSlot::Upper,
            ButtonPlacement::Before(SideViewId::AgentHistory),
            false,
        ),
        Err(SidebarError::InvalidButtonIndex)
    );
    assert_eq!(state, before);
}

#[test]
fn organization_placement_rejects_unknown_anchor_without_mutation() {
    let mut state = SidebarState::default();
    let before = state.clone();

    assert_eq!(
        state.place_button(
            SideViewId::AgentFiles,
            SideSlot::Lower,
            ButtonPlacement::Before(SideViewId::Commit),
            false,
        ),
        Err(SidebarError::InvalidButtonIndex),
        "目标锚点不属于目标槽"
    );
    assert_eq!(state, before);
}

#[test]
fn organization_shortcut_restores_removed_entry_at_recorded_anchor() {
    let mut state = SidebarState::default();
    state.set_button_hidden(SideViewId::AgentHistory, true);
    state.close_view(SideViewId::Nav);

    let transition = state.activate_shortcut(SideViewId::AgentHistory, false);

    assert_transition(
        &transition,
        &[SideViewId::AgentHistory],
        &[],
        Some(SideViewId::AgentHistory),
    );
    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
    assert_eq!(
        state.open_view(SideSlot::Upper),
        Some(SideViewId::AgentHistory)
    );
}

#[test]
fn organization_hidden_sidebar_fallback_never_reopens_removed_entry() {
    let mut state = SidebarState::default();
    for view in SideViewId::ALL {
        state.set_button_hidden(view, true);
    }
    assert!(state.open_view(SideSlot::Upper).is_none());

    let transition = state.toggle_sidebar();

    assert_transition(&transition, &[], &[], None);
    assert!(!state.is_visible());
    assert!(state.hidden_buttons().len() == SideViewId::ALL.len());
}

#[test]
fn organization_restoring_all_removed_entries_preserves_registration_order() {
    let mut state = SidebarState::default();
    for view in SideViewId::ALL {
        state.set_button_hidden(view, true);
    }

    state.restore_hidden_buttons();

    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
    assert!(state.hidden_buttons().is_empty());
}

#[test]
fn organization_restore_defaults_clears_removed_entries() {
    let mut state = SidebarState::default();
    state.set_button_hidden(SideViewId::Nav, true);
    state.set_button_hidden(SideViewId::Commit, true);

    state.restore_default_buttons();

    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
    assert!(state.hidden_buttons().is_empty());
}

#[test]
fn organization_transitions_keep_dto_invariant() {
    let mut state = SidebarState::default();
    let operations: Vec<OrganizationOperation> = vec![
        Box::new(|state| {
            state.set_button_hidden(SideViewId::Explorer, true);
        }),
        Box::new(|state| {
            state
                .place_button(
                    SideViewId::Nav,
                    SideSlot::Lower,
                    ButtonPlacement::Start,
                    true,
                )
                .unwrap();
        }),
        Box::new(|state| {
            state
                .place_button(
                    SideViewId::Commit,
                    SideSlot::Upper,
                    ButtonPlacement::End,
                    true,
                )
                .unwrap();
        }),
        Box::new(|state| {
            state.restore_hidden_buttons();
        }),
    ];
    for operation in operations {
        operation(&mut state);
        assert!(
            state.to_canonical_json().is_ok(),
            "组织转换必须始终产生满足 DTO 不变量的状态"
        );
        assert_eq!(
            SidebarState::from_canonical_json(&state.to_canonical_json().unwrap()),
            Ok(state.clone())
        );
    }
}
