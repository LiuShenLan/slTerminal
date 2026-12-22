use slterm_workspace::SideViewId;

use crate::{ButtonPlacement, SideSlot, SidebarError, SidebarState};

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
