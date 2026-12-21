//! 侧栏文件树共享行布局：度量常量、缩进辅助线、chevron、图标列与行底色。

use gpui::{
    AnyElement, Div, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};
use gpui_component::{Icon, IconName, Theme};

use crate::app_shell::theme::SidebarColors as _;
use crate::app_shell::ui_scale as ui;

/// 树行高度、基础缩进、步长与列宽（逻辑像素）。
pub(super) const TREE_ROW_HEIGHT_PX: f32 = 22.0;
pub(super) const TREE_BASE_INSET_PX: f32 = 8.0;
pub(super) const TREE_INDENT_STEP_PX: f32 = 8.0;
pub(super) const TREE_CHEVRON_COLUMN_PX: f32 = 16.0;
pub(super) const TREE_ICON_COLUMN_PX: f32 = 16.0;
pub(super) const TREE_ICON_GAP_PX: f32 = 4.0;

/// 行内容起点 = 基础内边距 + 深度 × 缩进步长。
pub(super) fn row_content_left(depth: usize) -> f32 {
    TREE_BASE_INSET_PX + depth as f32 * TREE_INDENT_STEP_PX
}

/// 祖先 layer 层级的辅助线位置：对齐该层 chevron 列中心。
pub(super) fn indent_guide_left(level: usize) -> f32 {
    row_content_left(level) + TREE_CHEVRON_COLUMN_PX / 2.0
}

/// 树键盘移动目标：边界收敛到首末行；无选中时按方向落到首行或末行。
pub(super) fn tree_move_index(paths_len: usize, current: Option<usize>, delta: isize) -> usize {
    match current {
        Some(current) => (current as isize + delta).clamp(0, paths_len as isize - 1) as usize,
        None if delta >= 0 => 0,
        None => paths_len - 1,
    }
}

/// Home/End 目标行；空树没有目标。
pub(super) fn tree_edge_index(paths_len: usize, end: bool) -> Option<usize> {
    if end {
        paths_len.checked_sub(1)
    } else if paths_len == 0 {
        None
    } else {
        Some(0)
    }
}

/// 把目标行滚入视野；沿用同一行高与滚动句柄语义，失败不改选中。
pub(super) fn scroll_tree_row_into_view(
    scroll_handle: &gpui::ScrollHandle,
    row_height: f32,
    index: usize,
) {
    let viewport = f32::from(scroll_handle.bounds().size.height);
    if viewport <= 0.0 {
        return;
    }
    let offset = -f32::from(scroll_handle.offset().y);
    let top = index as f32 * row_height;
    let bottom = top + row_height;
    let target = if top < offset {
        top
    } else if bottom > offset + viewport {
        bottom - viewport
    } else {
        offset
    };
    if (target - offset).abs() > f32::EPSILON {
        scroll_handle.set_offset(gpui::point(gpui::px(0.0), gpui::px(-target)));
    }
}

/// 行语义色快照；渲染期只从当前主题读取一次，避免闭包借用上下文。
#[derive(Clone, Copy)]
pub(super) struct TreeRowPalette {
    pub(super) text: Hsla,
    pub(super) muted: Hsla,
    pub(super) selected_bg: Hsla,
    pub(super) hover_bg: Hsla,
    pub(super) multi_fill: Hsla,
    pub(super) guide: Hsla,
}

impl TreeRowPalette {
    pub(super) fn from_theme(theme: &Theme) -> Self {
        Self {
            text: theme.foreground,
            muted: theme.muted_foreground,
            selected_bg: theme.sidebar_selected_bg(),
            hover_bg: theme.sidebar_hover_bg(),
            multi_fill: theme.multi_select_fill(),
            guide: theme.sidebar_indent_guide(),
        }
    }
}

/// 行底色档位：多选优先于单选，普通行允许 hover。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeRowSurface {
    Default,
    Selected,
    Multi,
}

pub(super) fn row_surface(selected: bool, multi: bool) -> TreeRowSurface {
    if multi {
        TreeRowSurface::Multi
    } else if selected {
        TreeRowSurface::Selected
    } else {
        TreeRowSurface::Default
    }
}

/// 名称文字颜色：忽略行保持次要色，普通行使用前景色。
pub(super) fn row_text_color(palette: TreeRowPalette, ignored: bool) -> Hsla {
    if ignored { palette.muted } else { palette.text }
}

/// 共享树行外框：背景、hover、缩进辅助线与带左缩进的内容区。
pub(super) fn tree_row(
    depth: usize,
    selected: bool,
    multi: bool,
    ignored: bool,
    guide_selector_base: &str,
    palette: TreeRowPalette,
    build_content: impl FnOnce(Div) -> Div,
) -> Div {
    let hover_bg = palette.hover_bg;
    let mut row = div()
        .relative()
        .h(ui::px(TREE_ROW_HEIGHT_PX))
        .min_w_0()
        .flex()
        .items_center()
        .cursor_pointer()
        .text_color(row_text_color(palette, ignored));
    row = match row_surface(selected, multi) {
        TreeRowSurface::Multi => row.bg(palette.multi_fill),
        TreeRowSurface::Selected => row.bg(palette.selected_bg),
        TreeRowSurface::Default => row.hover(move |hovered| hovered.bg(hover_bg)),
    };
    for level in 0..depth {
        row = row.child(indent_guide(
            level,
            palette.guide,
            format!("{guide_selector_base}-guide-{level}"),
        ));
    }
    let content = div()
        .h_full()
        .flex()
        .items_center()
        .flex_grow(1.0)
        .min_w_0()
        .pl(ui::px(row_content_left(depth)));
    row.child(build_content(content))
}

/// 1px 竖向辅助线，贯穿整行高度。
pub(super) fn indent_guide(level: usize, color: Hsla, selector: String) -> AnyElement {
    div()
        .absolute()
        .left(ui::px(indent_guide_left(level)))
        .top(ui::px(0.0))
        .w(ui::px(1.0))
        .h(ui::px(TREE_ROW_HEIGHT_PX))
        .bg(color)
        .debug_selector(move || selector.clone())
        .into_any_element()
}

/// 16px chevron 列：目录显示折叠方向，文件保留空白占位保持对齐。
pub(super) fn tree_chevron(
    is_directory: bool,
    expanded: bool,
    color: Hsla,
    selector: String,
) -> AnyElement {
    let slot = div()
        .w(ui::px(TREE_CHEVRON_COLUMN_PX))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .debug_selector(move || selector.clone());
    if !is_directory {
        return slot.into_any_element();
    }
    let icon = if expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    slot.child(Icon::new(icon).size(ui::px(14.0)).text_color(color))
        .into_any_element()
}

/// 16px 图标列：彩色类型图标走异步嵌入资产图像管线。
pub(super) fn tree_icon(asset_path: &'static str, selector: String) -> AnyElement {
    div()
        .w(ui::px(TREE_ICON_COLUMN_PX))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .debug_selector(move || selector.clone())
        .child(
            gpui::img(asset_path)
                .w(ui::px(TREE_ICON_COLUMN_PX))
                .h(ui::px(TREE_ICON_COLUMN_PX))
                .flex_none(),
        )
        .into_any_element()
}

/// 16px 图标列槽：放置单色品牌 logo 等自定义内容。
pub(super) fn tree_logo_slot(child: AnyElement, selector: String) -> AnyElement {
    div()
        .w(ui::px(TREE_ICON_COLUMN_PX))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .debug_selector(move || selector.clone())
        .child(child)
        .into_any_element()
}

/// 名称区域：图标列后固定 4px 间距，单行截断并可弹性生长。
pub(super) fn label_area() -> Div {
    div().flex_grow(1.0).min_w_0().pl(ui::px(TREE_ICON_GAP_PX))
}

/// 树行名称：截断、tooltip 与既有调试锚点。
pub(super) fn tree_label(selector: String, text: String, tooltip: Option<String>) -> AnyElement {
    label_area()
        .child(super::sidebar_ui::truncated_label(selector, text, tooltip))
        .into_any_element()
}

/// 行内新建输入行：按目标目录子项层级缩进，空 chevron 占位 + 类型图标 + 输入框。
pub(super) fn tree_inline_create_row(
    depth: usize,
    guide_selector_base: &str,
    content_selector: &'static str,
    icon_path: &'static str,
    palette: TreeRowPalette,
    input: AnyElement,
) -> AnyElement {
    let mut row = div()
        .relative()
        .h(ui::px(TREE_ROW_HEIGHT_PX))
        .min_w_0()
        .flex()
        .items_center()
        .text_color(palette.text);
    for level in 0..depth {
        row = row.child(indent_guide(
            level,
            palette.guide,
            format!("{guide_selector_base}-guide-{level}"),
        ));
    }
    let content = div()
        .h_full()
        .flex()
        .items_center()
        .flex_grow(1.0)
        .min_w_0()
        .pl(ui::px(row_content_left(depth)))
        .child(
            div()
                .debug_selector(move || content_selector.to_owned())
                .flex()
                .items_center()
                .flex_grow(1.0)
                .min_w_0()
                .h_full()
                .child(tree_chevron(
                    false,
                    false,
                    palette.muted,
                    format!("{guide_selector_base}-chevron"),
                ))
                .child(tree_icon(icon_path, format!("{guide_selector_base}-icon")))
                .child(label_area().child(input)),
        );
    row.child(content).into_any_element()
}

#[cfg(test)]
mod file_tree_row_tests {
    use super::*;

    /// 基础内边距、8px 步长、16px 列宽与 4px 间距形成共享度量。
    #[test]
    fn layout_offsets_follow_base_indent_columns_and_gap() {
        assert_eq!(row_content_left(0), 8.0);
        assert_eq!(row_content_left(1), 16.0);
        assert_eq!(row_content_left(3), 32.0);
        assert_eq!(indent_guide_left(0), 16.0);
        assert_eq!(indent_guide_left(2), 32.0);
        assert_eq!(TREE_CHEVRON_COLUMN_PX, 16.0);
        assert_eq!(TREE_ICON_COLUMN_PX, 16.0);
        assert_eq!(TREE_ICON_GAP_PX, 4.0);
        assert_eq!(TREE_ROW_HEIGHT_PX, 22.0);
    }

    /// 多选优先于单选，普通行进入悬停候选态。
    #[test]
    fn row_surface_prefers_multi_then_selected_then_default() {
        assert_eq!(row_surface(false, false), TreeRowSurface::Default);
        assert_eq!(row_surface(true, false), TreeRowSurface::Selected);
        assert_eq!(row_surface(false, true), TreeRowSurface::Multi);
        assert_eq!(row_surface(true, true), TreeRowSurface::Multi);
    }

    /// 树导航目标索引在首末行收敛，并保持无选中时的方向落点。
    #[test]
    fn tree_navigation_indices_clamp_and_preserve_edge_semantics() {
        assert_eq!(tree_move_index(3, Some(0), -1), 0);
        assert_eq!(tree_move_index(3, Some(2), 1), 2);
        assert_eq!(tree_move_index(3, None, 1), 0);
        assert_eq!(tree_move_index(3, None, -1), 2);
        assert_eq!(tree_edge_index(3, false), Some(0));
        assert_eq!(tree_edge_index(3, true), Some(2));
        assert_eq!(tree_edge_index(0, false), None);
        assert_eq!(tree_edge_index(0, true), None);
    }

    /// 忽略行使用次要色，普通行使用前景色，选中不改变该选择。
    #[test]
    fn row_text_color_uses_muted_only_for_ignored_rows() {
        let text = gpui::hsla(0.0, 0.0, 0.9, 1.0);
        let muted = gpui::hsla(0.0, 0.0, 0.5, 1.0);
        let palette = TreeRowPalette {
            text,
            muted,
            selected_bg: text,
            hover_bg: muted,
            multi_fill: muted,
            guide: muted,
        };
        assert_eq!(row_text_color(palette, false), text);
        assert_eq!(row_text_color(palette, true), muted);
    }
}
