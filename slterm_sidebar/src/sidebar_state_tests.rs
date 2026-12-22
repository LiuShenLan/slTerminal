use slterm_workspace::SideViewId;

use crate::{
    ButtonMovement, ButtonPlacement, SideSlot, SidebarError, SidebarState, SidebarTransition,
};

fn assert_transition(
    transition: &SidebarTransition,
    opened: &[SideViewId],
    closed: &[SideViewId],
    focus: Option<SideViewId>,
    was_visible: bool,
    is_visible: bool,
) {
    assert_eq!(transition.opened, opened);
    assert_eq!(transition.closed, closed);
    assert_eq!(transition.focus, focus);
    assert_eq!(transition.was_visible, was_visible);
    assert_eq!(transition.is_visible, is_visible);
}

#[test]
fn sidebar_removing_entry_closes_view_and_rejects_mouse_activation() {
    let mut state = SidebarState::default();
    let transition = state.set_button_hidden(SideViewId::Nav, true);
    assert_transition(&transition, &[], &[SideViewId::Nav], None, true, false);
    let before_click = state.clone();

    assert_eq!(
        state.click_button(SideViewId::Nav),
        Err(SidebarError::HiddenButton)
    );
    assert_eq!(state, before_click);
    assert_eq!(state.open_view(SideSlot::Upper), None);
    assert!(!state.is_visible());
    assert!(!state.button_is_visible(SideViewId::Nav));
    assert!(!state.visible_buttons().contains(&SideViewId::Nav));

    state.set_button_hidden(SideViewId::Nav, false);
    assert!(state.button_is_visible(SideViewId::Nav));
    assert_eq!(state.open_view(SideSlot::Upper), None);
    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
}

#[test]
fn sidebar_reordering_preserves_groups_visibility_and_open_views() {
    let mut state = SidebarState::default();
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
        )
        .unwrap();

    state.reorder_button(SideViewId::Nav, ButtonMovement::Down);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::AgentHistory,
            SideViewId::Nav,
            SideViewId::Commit,
            SideViewId::AgentFiles,
        ]
    );
    state.reorder_button(SideViewId::Nav, ButtonMovement::Bottom);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::AgentFiles,
            SideViewId::Nav,
        ]
    );
    state.reorder_button(SideViewId::Nav, ButtonMovement::Top);
    state.reorder_button(SideViewId::Nav, ButtonMovement::Up);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::Nav,
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::AgentFiles,
        ]
    );

    state.reset_button_order();
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::Nav,
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::AgentFiles,
        ]
    );
    assert_eq!(state.buttons(SideSlot::Lower), [SideViewId::Explorer]);
    assert_eq!(state.open_view(SideSlot::Upper), Some(SideViewId::Nav));
    assert_eq!(state.open_view(SideSlot::Lower), None);

    state.reorder_button(SideViewId::AgentFiles, ButtonMovement::Down);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::Nav,
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::AgentFiles,
        ]
    );
}

#[test]
fn sidebar_restore_defaults_keeps_first_registered_open_view_and_closes_conflicts() {
    let mut state = SidebarState::default();
    state.close_view(SideViewId::Nav);
    state
        .move_button_to_slot(
            SideViewId::Explorer,
            SideSlot::Lower,
            ButtonPlacement::Start,
        )
        .unwrap();
    state.click_button(SideViewId::Explorer).unwrap();
    state.click_button(SideViewId::Commit).unwrap();
    assert_eq!(state.open_view(SideSlot::Upper), Some(SideViewId::Commit));
    assert_eq!(state.open_view(SideSlot::Lower), Some(SideViewId::Explorer));
    state.reorder_button(SideViewId::Nav, ButtonMovement::Bottom);
    state.set_button_hidden(SideViewId::AgentFiles, true);
    assert_eq!(
        state.buttons(SideSlot::Upper),
        [
            SideViewId::AgentHistory,
            SideViewId::Commit,
            SideViewId::Nav,
        ]
    );
    assert!(!state.button_is_visible(SideViewId::AgentFiles));
    state.toggle_sidebar();
    state.set_width(333);
    state.set_ratio(0.42).unwrap();

    let restored = state.restore_default_buttons();

    assert_transition(&restored, &[], &[SideViewId::Commit], None, false, false);
    assert_eq!(state.buttons(SideSlot::Upper), SideViewId::ALL);
    assert_eq!(state.buttons(SideSlot::Lower), &[]);
    assert_eq!(state.visible_buttons(), SideViewId::ALL);
    assert_eq!(state.open_view(SideSlot::Upper), Some(SideViewId::Explorer));
    assert_eq!(state.open_view(SideSlot::Lower), None);
    assert!(!state.visible_intent());
    assert_eq!(state.width(), 333);
    assert_eq!(state.ratio(), 0.42);
}

#[test]
fn sidebar_errors_describe_rejected_requests() {
    assert_eq!(SidebarError::HiddenButton.to_string(), "侧栏按钮已隐藏");
    assert_eq!(
        SidebarError::InvalidButtonIndex.to_string(),
        "侧栏按钮目标索引非法"
    );
    assert_eq!(
        SidebarError::InvalidRatio.to_string(),
        "侧栏分割比例不是有限数值"
    );
}
