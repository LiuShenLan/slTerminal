//! 活动栏按钮拖拽几何：真实槽边界、按钮链锚点与插入线位置。
//!
//! 命中与高亮共用同一几何来源，渲染层不得另算落点。

use gpui::Point;
use slterm_sidebar::{ButtonPlacement, SideSlot, SidebarState};
use slterm_workspace::SideViewId;

use super::sidebar::{DUAL_SLOT_MIN_HEIGHT, SIDE_SLOT_MIN_HEIGHT};

const SIDE_BUTTON_SIZE: f32 = 34.0;
const SIDE_BUTTON_GAP: f32 = 4.0;
const ACTIVITY_BAR_PADDING: f32 = 8.0;
const SIDE_DRAG_THRESHOLD: f32 = 4.0;

/// 100% 逻辑尺寸换算为实际像素；几何计算与渲染共用同一系数。
fn sc(value: f32) -> f32 {
    crate::app_shell::ui_scale::px(value).as_f32()
}

/// 活动栏与侧栏内容区的真实拖拽几何；所有命中与高亮共用同一来源。
#[derive(Clone, Copy, Debug)]
pub(super) struct SideButtonDragGeometry {
    pub(super) content_top: f32,
    pub(super) content_height: f32,
    pub(super) activity_bar_width: f32,
    pub(super) sidebar_width: f32,
}

/// 拖拽落点：目标槽与槽内锚点/首末插入位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SideButtonDropTarget {
    pub(super) slot: SideSlot,
    pub(super) placement: ButtonPlacement,
}

pub(super) fn effective_ratio(state: &SidebarState, viewport_height: f32) -> f32 {
    let container_height = viewport_height.max(sc(DUAL_SLOT_MIN_HEIGHT));
    let max_upper = container_height - sc(slterm_split::DIVIDER_GAP) - sc(SIDE_SLOT_MIN_HEIGHT);
    let upper = (container_height * state.ratio()).clamp(sc(SIDE_SLOT_MIN_HEIGHT), max_upper);
    upper / container_height
}

/// 以按下点为零点的欧氏距离阈值；按钮点击不受轻微抖动影响。
pub(super) fn side_drag_threshold_passed(
    start: Point<gpui::Pixels>,
    current: Point<gpui::Pixels>,
) -> bool {
    let dx = f32::from(current.x) - f32::from(start.x);
    let dy = f32::from(current.y) - f32::from(start.y);
    let threshold = sc(SIDE_DRAG_THRESHOLD);
    dx * dx + dy * dy > threshold * threshold
}

pub(super) fn side_slot_bounds(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    slot: SideSlot,
) -> (f32, f32) {
    let container = geometry.content_height.max(sc(DUAL_SLOT_MIN_HEIGHT));
    let boundary =
        geometry.content_top + container * effective_ratio(state, geometry.content_height);
    match slot {
        SideSlot::Upper => (geometry.content_top, boundary - geometry.content_top),
        SideSlot::Lower => (
            boundary,
            geometry.content_top + geometry.content_height - boundary,
        ),
    }
}

fn side_button_group_top(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    slot: SideSlot,
) -> f32 {
    let count = state.buttons(slot).len();
    let group_height = if count == 0 {
        0.0
    } else {
        count as f32 * sc(SIDE_BUTTON_SIZE) + (count - 1) as f32 * sc(SIDE_BUTTON_GAP)
    };
    match slot {
        SideSlot::Upper => geometry.content_top + sc(ACTIVITY_BAR_PADDING),
        SideSlot::Lower => {
            geometry.content_top + geometry.content_height
                - sc(ACTIVITY_BAR_PADDING)
                - sc(SIDE_BUTTON_SIZE)
                - sc(SIDE_BUTTON_GAP)
                - group_height
        }
    }
}

fn side_button_center(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    slot: SideSlot,
    index: usize,
) -> f32 {
    side_button_group_top(state, geometry, slot)
        + index as f32 * (sc(SIDE_BUTTON_SIZE) + sc(SIDE_BUTTON_GAP))
        + sc(SIDE_BUTTON_SIZE) * 0.5
}

fn side_button_chain_placement(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    slot: SideSlot,
    pointer_y: f32,
) -> ButtonPlacement {
    let buttons = state.buttons(slot);
    for (index, view) in buttons.iter().enumerate() {
        if pointer_y < side_button_center(state, geometry, slot, index) {
            return ButtonPlacement::Before(*view);
        }
    }
    ButtonPlacement::End
}

/// 指针在有效侧栏区域内时返回目标槽与插入锚点；区域外返回 None 取消拖拽。
pub(super) fn side_button_drop_target(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    pointer: Point<gpui::Pixels>,
) -> Option<SideButtonDropTarget> {
    let x = f32::from(pointer.x);
    let y = f32::from(pointer.y);
    let content_bottom = geometry.content_top + geometry.content_height;
    if !(geometry.content_top..=content_bottom).contains(&y) {
        return None;
    }
    let sidebar_edge = geometry.activity_bar_width + geometry.sidebar_width;
    if !(0.0..=sidebar_edge).contains(&x) {
        return None;
    }
    let container = geometry.content_height.max(sc(DUAL_SLOT_MIN_HEIGHT));
    let boundary =
        geometry.content_top + container * effective_ratio(state, geometry.content_height);
    let slot = if y < boundary {
        SideSlot::Upper
    } else {
        SideSlot::Lower
    };
    let placement = if x < geometry.activity_bar_width {
        side_button_chain_placement(state, geometry, slot, y)
    } else {
        let (slot_top, slot_height) = side_slot_bounds(state, geometry, slot);
        if y < slot_top + slot_height * 0.5 {
            ButtonPlacement::Start
        } else {
            ButtonPlacement::End
        }
    };
    Some(SideButtonDropTarget { slot, placement })
}

/// 同槽插入线的窗口纵坐标；跨槽不回退为按钮链位置。
pub(super) fn side_button_insertion_y(
    state: &SidebarState,
    geometry: SideButtonDragGeometry,
    slot: SideSlot,
    placement: ButtonPlacement,
) -> f32 {
    let buttons = state.buttons(slot);
    let group_top = side_button_group_top(state, geometry, slot);
    if buttons.is_empty() {
        return group_top;
    }
    let index_of = |anchor: SideViewId| buttons.iter().position(|candidate| *candidate == anchor);
    match placement {
        ButtonPlacement::Start => group_top - sc(SIDE_BUTTON_GAP) * 0.5,
        ButtonPlacement::End => {
            group_top
                + (buttons.len() - 1) as f32 * (sc(SIDE_BUTTON_SIZE) + sc(SIDE_BUTTON_GAP))
                + sc(SIDE_BUTTON_SIZE)
                + sc(SIDE_BUTTON_GAP) * 0.5
        }
        ButtonPlacement::Before(anchor) => index_of(anchor).map_or(group_top, |index| {
            group_top + index as f32 * (sc(SIDE_BUTTON_SIZE) + sc(SIDE_BUTTON_GAP))
                - sc(SIDE_BUTTON_GAP) * 0.5
        }),
        ButtonPlacement::After(anchor) => index_of(anchor).map_or(group_top, |index| {
            group_top
                + index as f32 * (sc(SIDE_BUTTON_SIZE) + sc(SIDE_BUTTON_GAP))
                + sc(SIDE_BUTTON_SIZE)
                + sc(SIDE_BUTTON_GAP) * 0.5
        }),
    }
}

#[cfg(test)]
mod side_button_drag_geometry_tests {
    use gpui::{point, px};

    use super::super::sidebar::ACTIVITY_BAR_WIDTH;
    use super::*;

    fn drag_geometry(content_height: f32, sidebar_width: f32) -> SideButtonDragGeometry {
        SideButtonDragGeometry {
            content_top: 0.0,
            content_height,
            activity_bar_width: ACTIVITY_BAR_WIDTH,
            sidebar_width,
        }
    }

    fn pointer(x: f32, y: f32) -> Point<gpui::Pixels> {
        point(px(x), px(y))
    }
    #[test]
    fn side_drag_threshold_uses_euclidean_distance() {
        let start = pointer(10.0, 10.0);
        assert!(!side_drag_threshold_passed(start, pointer(13.0, 10.0)));
        assert!(!side_drag_threshold_passed(start, pointer(10.0, 14.0)));
        assert!(side_drag_threshold_passed(start, pointer(13.0, 13.0)));
        assert!(side_drag_threshold_passed(start, pointer(10.0, 15.0)));
    }

    #[test]
    fn drop_target_uses_button_centers_and_slot_ends() {
        let state = SidebarState::default();
        let geometry = drag_geometry(600.0, 250.0);
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 24.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::Before(SideViewId::Nav)),
            "首个按钮上半区插入首位"
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 26.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::Before(SideViewId::AgentHistory)),
            "首个按钮下半区插入第二个按钮之前"
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 170.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::Before(SideViewId::AgentFiles)),
            "末个按钮上半区插到末位之前"
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 220.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::End),
            "槽尾空白插入末位"
        );
    }

    #[test]
    fn drop_target_slot_split_uses_effective_ratio() {
        let mut state = SidebarState::default();
        state.set_ratio(0.25).unwrap();
        let geometry = drag_geometry(600.0, 250.0);
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 149.0))
                .map(|target| target.slot),
            Some(SideSlot::Upper)
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(10.0, 151.0))
                .map(|target| target.slot),
            Some(SideSlot::Lower)
        );
    }

    #[test]
    fn drop_target_content_area_uses_half_of_real_slot_bounds() {
        let mut state = SidebarState::default();
        state.set_ratio(0.25).unwrap();
        let geometry = drag_geometry(600.0, 250.0);
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(100.0, 74.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::Start)
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(100.0, 76.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::End)
        );
        assert_eq!(
            side_button_drop_target(&state, geometry, pointer(100.0, 200.0))
                .map(|target| target.placement),
            Some(ButtonPlacement::Start),
            "下半槽内容区上半部插入首部"
        );
    }

    #[test]
    fn drop_target_cancels_outside_visible_sidebar_bounds() {
        let state = SidebarState::default();
        let geometry = drag_geometry(600.0, 250.0);
        assert!(
            side_button_drop_target(&state, geometry, pointer(297.0, 200.0)).is_none(),
            "侧栏可见宽度之外必须取消"
        );
        assert!(
            side_button_drop_target(&state, geometry, pointer(10.0, 601.0)).is_none(),
            "内容区之外必须取消"
        );
        let narrow = drag_geometry(600.0, 0.0);
        assert!(
            side_button_drop_target(&state, narrow, pointer(60.0, 200.0)).is_none(),
            "侧栏隐藏时内容区不接收落点"
        );
        assert!(side_button_drop_target(&state, narrow, pointer(10.0, 200.0)).is_some());
    }

    #[test]
    fn insertion_line_follows_anchor_and_slot_bounds() {
        let state = SidebarState::default();
        let geometry = drag_geometry(600.0, 250.0);
        assert_eq!(
            side_button_insertion_y(&state, geometry, SideSlot::Upper, ButtonPlacement::Start),
            ACTIVITY_BAR_PADDING - SIDE_BUTTON_GAP * 0.5
        );
        assert_eq!(
            side_button_insertion_y(
                &state,
                geometry,
                SideSlot::Upper,
                ButtonPlacement::Before(SideViewId::Explorer),
            ),
            ACTIVITY_BAR_PADDING + 2.0 * (SIDE_BUTTON_SIZE + SIDE_BUTTON_GAP)
                - SIDE_BUTTON_GAP * 0.5
        );
        let (lower_top, lower_height) = side_slot_bounds(&state, geometry, SideSlot::Lower);
        assert!((lower_top + lower_height - 600.0).abs() < 0.001);
        assert!(lower_top > 0.0);
    }
}
