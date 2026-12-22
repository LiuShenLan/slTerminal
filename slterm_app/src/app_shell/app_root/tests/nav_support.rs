//! 导航视图测试辅助。

use super::*;

pub(super) fn open_nav(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    let _ = root_update(window, root, |root, window, cx| {
        root.activate_side_view(SideViewId::Nav, window, cx)
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::Nav).cloned().unwrap()
    })
}
