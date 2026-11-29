//! 分隔栏命中区与主区分屏鼠标手势的虚拟窗口用例。

use gpui::{Modifiers, MouseButton, TestAppContext, point, px};
use slterm_split::{DIVIDER_GAP, HIT_SLOP, SplitDirection, SplitTree};

use super::{
    PROJECT_A, TERMINAL_A, add_project, draw_frame, new_terminal, open_root, split_terminal,
};

fn double_click(window: &mut gpui::VisualTestContext, position: gpui::Point<gpui::Pixels>) {
    window.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    window.simulate_event(gpui::MouseUpEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
    });
}

fn split_ratio(root: &gpui::Entity<super::AppRoot>, cx: &mut TestAppContext) -> f32 {
    root.read_with(cx, |root, _| {
        let project = root
            .snapshot()
            .registry()
            .project(super::project_id(PROJECT_A))
            .expect("测试项目必须存在");
        match project.layout().tree() {
            Some(SplitTree::Split { ratio, .. }) => *ratio,
            _ => panic!("测试布局必须是单个分割节点"),
        }
    })
}

#[gpui::test]
fn sidebar_width_divider_hit_zone_extends_eight_pixels_into_content(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    draw_frame(&mut window);

    let sidebar = window
        .debug_bounds("app-root-sidebar")
        .expect("侧栏必须绘制");
    let divider = window
        .debug_bounds("app-root-sidebar-width-divider")
        .expect("侧栏宽度分隔栏必须绘制");
    let outward =
        f32::from(divider.origin.x + divider.size.width - sidebar.origin.x - sidebar.size.width);
    assert!(
        outward >= HIT_SLOP - 1.0,
        "分隔栏命中区必须向主区扩出 8 像素（outward={outward}）"
    );
    assert!(
        f32::from(divider.size.width) >= HIT_SLOP + DIVIDER_GAP - 1.0,
        "分隔栏命中宽度必须覆盖视觉线与 8 像素扩边（width={}）",
        divider.size.width
    );
    let inward = f32::from(sidebar.origin.x + sidebar.size.width - divider.origin.x);
    assert!(
        inward <= DIVIDER_GAP + 1.0,
        "命中区不得侵入侧栏滚动条边界（inward={inward}）"
    );
}

#[gpui::test]
fn sidebar_ratio_divider_hit_zone_is_eight_pixels_on_both_sides(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let paths =
        slterm_path::AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut store = super::WorkspaceDatabase::open(&paths).unwrap();
    let mut sidebar = slterm_sidebar::SidebarState::default();
    sidebar
        .move_button_to_slot(
            super::SideViewId::Explorer,
            slterm_sidebar::SideSlot::Lower,
            slterm_sidebar::ButtonPlacement::Start,
        )
        .unwrap();
    sidebar.click_button(super::SideViewId::Explorer).unwrap();
    store.save_sidebar_state(&sidebar).unwrap();
    drop(store);
    let persistence = super::AppRootPersistence::load(&paths, None);
    let (_root, mut window, _) = super::open_root_with_persistence(cx, persistence);
    draw_frame(&mut window);

    let line = window
        .debug_bounds("app-root-sidebar-ratio-divider")
        .expect("比例分隔线必须绘制");
    let hit = window
        .debug_bounds("app-root-sidebar-ratio-divider-hit")
        .expect("比例分隔栏命中区必须绘制");
    assert!(
        f32::from(hit.size.height) >= HIT_SLOP * 2.0 + DIVIDER_GAP - 1.0,
        "比例分隔栏命中高度必须覆盖视觉线与两侧 8 像素扩边（height={}）",
        hit.size.height
    );
    let line_center = f32::from(line.origin.y) + f32::from(line.size.height) / 2.0;
    let hit_center = f32::from(hit.origin.y) + f32::from(hit.size.height) / 2.0;
    assert!(
        (line_center - hit_center).abs() <= 1.0,
        "命中区必须与视觉线同心（line={line_center}, hit={hit_center}）"
    );
}

#[gpui::test]
fn split_divider_hit_zone_is_eight_pixels_on_both_sides(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    draw_frame(&mut window);

    let line = window
        .debug_bounds("app-root-divider-[]")
        .expect("主区分隔线必须绘制");
    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    assert!(
        f32::from(line.size.width) <= DIVIDER_GAP + 1.0,
        "视觉分隔线必须保持 2 像素（width={}）",
        line.size.width
    );
    assert!(
        f32::from(hit.size.width) >= HIT_SLOP * 2.0 + DIVIDER_GAP - 1.0,
        "主区命中宽度必须覆盖视觉线与两侧 8 像素扩边（width={}）",
        hit.size.width
    );
    let line_center = f32::from(line.origin.x) + f32::from(line.size.width) / 2.0;
    let hit_center = f32::from(hit.origin.x) + f32::from(hit.size.width) / 2.0;
    assert!(
        (line_center - hit_center).abs() <= 1.0,
        "命中区必须与视觉线同心（line={line_center}, hit={hit_center}）"
    );
}

#[gpui::test]
fn split_divider_mouse_drag_previews_and_commits(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    draw_frame(&mut window);

    let content = window
        .debug_bounds("app-root-content")
        .expect("项目内容必须绘制");
    let first_before = window
        .debug_bounds(super::group_selector(super::GROUP_A))
        .expect("第一面板组必须绘制");
    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    let start = hit.center();
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    let target = point(start.x + px(100.0), start.y);
    window.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    let first_during = window
        .debug_bounds(super::group_selector(super::GROUP_A))
        .expect("拖动预览必须保持第一面板组绘制");
    assert!(
        first_during.size.width > first_before.size.width,
        "拖动期间必须以预览比例放大第一面板组（before={}, during={}）",
        first_before.size.width,
        first_during.size.width
    );
    assert_eq!(split_ratio(&root, cx), 0.5, "拖动期间不得提交比例");

    window.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    let width = f32::from(content.size.width);
    let raw = 0.5 + 100.0 / (width - DIVIDER_GAP);
    let expected =
        slterm_split::commit_ratio(slterm_split::preview_ratio(raw), width, DIVIDER_GAP, 1.0);
    let ratio = split_ratio(&root, cx);
    assert!(
        (ratio - expected).abs() <= 0.000_001,
        "松手必须提交吸附后的比例（expected={expected}, actual={ratio}）"
    );
}

#[gpui::test]
fn split_divider_double_click_resets_ratio(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    draw_frame(&mut window);

    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    let start = hit.center();
    let target = point(start.x + px(120.0), start.y);
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    assert!(
        (split_ratio(&root, cx) - 0.5).abs() > 0.01,
        "前置拖动必须改变比例"
    );

    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    double_click(&mut window, hit.center());
    draw_frame(&mut window);
    assert_eq!(split_ratio(&root, cx), 0.5, "双击必须复位为默认比例");
}

#[gpui::test]
fn split_divider_drag_keeps_ratio_when_geometry_cannot_fit(cx: &mut TestAppContext) {
    let (root, mut window, _) = super::open_root_with_persistence_and_size(
        cx,
        super::AppRootPersistence::empty(None),
        Some(gpui::size(px(600.0), px(500.0))),
    );
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    split_terminal(&root, &mut window);
    draw_frame(&mut window);

    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    let start = hit.center();
    let target = point(start.x - px(200.0), start.y);
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    assert_eq!(
        split_ratio(&root, cx),
        0.5,
        "几何无法容纳最小组尺寸时保持原比例"
    );
}

#[gpui::test]
fn split_drag_uses_content_height_not_window_height(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, super::GROUP_A, TERMINAL_A);
    super::split_terminal_in_direction(&root, &mut window, SplitDirection::TopBottom);
    draw_frame(&mut window);

    let content = window
        .debug_bounds("app-root-content")
        .expect("项目内容必须绘制");
    let hit = window
        .debug_bounds("app-root-divider-hit-[]")
        .expect("主区分隔栏命中区必须绘制");
    let start = hit.center();
    let target = point(start.x, start.y + px(f32::from(content.size.height) * 0.1));
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    window.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);

    let height = f32::from(content.size.height);
    let raw = 0.5 + (height * 0.1) / (height - DIVIDER_GAP);
    let expected =
        slterm_split::commit_ratio(slterm_split::preview_ratio(raw), height, DIVIDER_GAP, 1.0);
    assert!(
        (split_ratio(&root, cx) - expected).abs() <= 0.000_001,
        "纵向拖动必须按内容区高度换算比例（expected={expected}, actual={}）",
        split_ratio(&root, cx)
    );
}
