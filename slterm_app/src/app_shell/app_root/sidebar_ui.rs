//! 侧栏统一空态与头部度量：所有侧栏共用同一居中容器与层级。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;
use slterm_workspace::SideViewId;

use super::side_view::SideView;
use crate::i18n::Message;

/// 侧栏头部统一高度与水平内边距。
pub(super) const SIDEBAR_HEADER_HEIGHT: f32 = 32.0;
pub(super) const SIDEBAR_HEADER_PADDING_X: f32 = 8.0;

/// 固定行高侧栏的统一单行文本：截断、可选 tooltip 与测试锚点。
pub(super) fn truncated_label(
    selector: String,
    text: String,
    tooltip: Option<String>,
) -> AnyElement {
    let id = selector.clone();
    let mut label = div()
        .id(id)
        .flex_grow(1.0)
        .min_w_0()
        .truncate()
        .debug_selector(move || selector.clone());
    if let Some(tooltip) = tooltip {
        label = label.tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        });
    }
    label.child(text).into_any_element()
}

/// 空态容器：填满可用内容区并水平、垂直居中；位于非滚动父容器。
pub(super) fn empty_state_container(cx: &Context<'_, SideView>) -> gpui::Div {
    div()
        .flex_grow(1.0)
        .w_full()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px(ui::px(SIDEBAR_HEADER_PADDING_X))
        .text_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
}

/// 空态图标跟随视图描述符，避免所有视图共用文件夹图标。
fn empty_state_icon(view: SideViewId) -> super::sidebar::SideViewIcon {
    super::sidebar::side_view_descriptor(view).icon.clone()
}

/// 空态语义图标：与活动栏入口共用同一描述符与文字色。
pub(super) fn empty_state_icon_element(view: SideViewId, cx: &Context<'_, SideView>) -> AnyElement {
    super::sidebar::side_view_icon(&empty_state_icon(view), cx.theme().muted_foreground)
}

/// 无操作的统一空态：视图语义图标 + 主文案 + 可选次文案。
pub(super) fn empty_state(
    view: SideViewId,
    title: Message,
    detail: Option<Message>,
    cx: &Context<'_, SideView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let mut content = empty_state_container(cx).child(empty_state_icon_element(view, cx));
    content = content.child(language.text(title));
    if let Some(detail) = detail {
        content = content.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(detail)),
        );
    }
    content.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::sidebar::SideViewIcon;
    use super::*;

    /// 空态图标必须与活动栏描述符同源，不再统一使用文件夹。
    #[test]
    fn empty_state_icons_match_activity_bar_descriptors() {
        for (view, expected_asset, expected_component) in [
            (SideViewId::Nav, Some("icons/side-view-nav.svg"), None),
            (
                SideViewId::AgentHistory,
                Some("icons/side-view-agent-history.svg"),
                None,
            ),
            (
                SideViewId::Explorer,
                None,
                Some(gpui_component::IconName::FolderOpen),
            ),
            (SideViewId::Commit, Some("icons/side-view-commit.svg"), None),
            (
                SideViewId::AgentFiles,
                None,
                Some(gpui_component::IconName::Bot),
            ),
        ] {
            let from_descriptor = super::super::sidebar::side_view_descriptor(view)
                .icon
                .clone();
            let from_empty = super::empty_state_icon(view);
            match (&from_descriptor, &from_empty) {
                (SideViewIcon::Asset(left), SideViewIcon::Asset(right)) => {
                    assert_eq!(left, right, "{view:?} 空态与入口资产不一致");
                    assert_eq!(Some(*left), expected_asset, "{view:?} 资产语义错误");
                }
                (SideViewIcon::Component(left), SideViewIcon::Component(right)) => {
                    assert_eq!(
                        std::mem::discriminant(left),
                        std::mem::discriminant(right),
                        "{view:?} 空态与入口组件图标不一致"
                    );
                    let expected = expected_component.expect("组件视图必须登记组件图标");
                    assert_eq!(
                        std::mem::discriminant(right),
                        std::mem::discriminant(&expected),
                        "{view:?} 组件图标语义错误"
                    );
                }
                _ => panic!("{view:?} 空态与入口图标来源类型不一致"),
            }
        }
    }

    /// 侧栏渲染器必须共用头部度量与空态容器，禁止各自重建。
    #[test]
    fn sidebar_renderers_share_header_and_empty_state_helpers() {
        let renderers: [(&str, &str); 5] = [
            ("nav_render.rs", include_str!("nav_render.rs")),
            ("agent_history.rs", include_str!("agent_history.rs")),
            (
                "agent_files_render.rs",
                include_str!("agent_files_render.rs"),
            ),
            ("explorer/render.rs", include_str!("explorer/render.rs")),
            ("commit/render.rs", include_str!("commit/render.rs")),
        ];
        for (name, source) in renderers {
            assert!(
                source.contains("SIDEBAR_HEADER_HEIGHT"),
                "{name} 未使用统一侧栏头部高度"
            );
            assert!(
                source.contains("empty_state") || source.contains("empty_state_container"),
                "{name} 未使用统一空态"
            );
        }
    }
}
