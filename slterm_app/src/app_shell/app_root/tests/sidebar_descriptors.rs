//! 侧栏描述表单点：身份、图标语义与标签覆盖全部封闭视图。

use super::*;

/// 视图描述表覆盖全部封闭 SideViewId，图标与标签只登记一次。
#[test]
fn side_view_descriptors_cover_all_registered_views() {
    let descriptors = super::super::sidebar::SIDE_VIEW_DESCRIPTORS;
    let ids = descriptors
        .iter()
        .map(|descriptor| descriptor.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, SideViewId::ALL);
    for descriptor in descriptors {
        assert_eq!(
            super::super::sidebar::side_view_descriptor(descriptor.id).label,
            descriptor.label
        );
    }
    // 图标语义：Nav／历史／提交使用自有资产，Explorer／Agent 文件用组件库语义图标。
    use super::super::sidebar::SideViewIcon;
    for (view, expected) in [
        (SideViewId::Nav, "icons/side-view-nav.svg"),
        (
            SideViewId::AgentHistory,
            "icons/side-view-agent-history.svg",
        ),
        (SideViewId::Commit, "icons/side-view-commit.svg"),
    ] {
        assert!(
            matches!(
                &super::super::sidebar::side_view_descriptor(view).icon,
                SideViewIcon::Asset(path) if *path == expected
            ),
            "{view:?} 必须使用语义自有图标"
        );
    }
    assert!(matches!(
        super::super::sidebar::side_view_descriptor(SideViewId::Explorer).icon,
        SideViewIcon::Component(gpui_component::IconName::FolderOpen)
    ));
    assert!(matches!(
        super::super::sidebar::side_view_descriptor(SideViewId::AgentFiles).icon,
        SideViewIcon::Component(gpui_component::IconName::Bot)
    ));
}
