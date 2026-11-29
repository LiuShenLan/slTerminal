//! 侧栏统一空态与头部度量：所有侧栏共用同一居中容器与层级。

use gpui::{AnyElement, Context, IntoElement, ParentElement as _, Styled as _, div, px};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName, Sizable as _};

use super::side_view::SideView;
use crate::i18n::Message;

/// 侧栏头部统一高度与水平内边距。
pub(super) const SIDEBAR_HEADER_HEIGHT: f32 = 32.0;
pub(super) const SIDEBAR_HEADER_PADDING_X: f32 = 8.0;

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
        .px(px(SIDEBAR_HEADER_PADDING_X))
        .text_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
}

/// 无操作的统一空态：弱化图标 + 主文案 + 可选次文案。
pub(super) fn empty_state(
    title: Message,
    detail: Option<Message>,
    cx: &Context<'_, SideView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let mut content = empty_state_container(cx).child(
        Icon::new(IconName::FolderOpen)
            .small()
            .text_color(cx.theme().muted_foreground),
    );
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
    /// 侧栏渲染器必须共用头部度量与空态容器，禁止各自重建。
    #[test]
    fn sidebar_renderers_share_header_and_empty_state_helpers() {
        let renderers: [(&str, &str); 5] = [
            ("nav.rs", include_str!("nav.rs")),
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
