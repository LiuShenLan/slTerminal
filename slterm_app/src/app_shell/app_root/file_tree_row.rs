//! 侧栏文件树共享行布局：度量常量、缩进辅助线、chevron、图标列与行底色。

use gpui::{
    AnyElement, Div, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};
use gpui_component::{Icon, IconName, Theme};
use slterm_path::CanonicalPath;
use slterm_sidebar::FileTreeEntryKind;

use crate::app_shell::file_icons::{file_icon_path, folder_icon_path};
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

/// 行高按界面缩放后的逻辑像素值；滚动、渲染窗口与分页共用同一来源。
pub(super) fn tree_row_height_px() -> f32 {
    ui::px(TREE_ROW_HEIGHT_PX).as_f32()
}

/// 把指定索引行滚入视野；沿用同一行高与滚动句柄语义，失败不改选中。
pub(super) fn scroll_tree_row_index_into_view(scroll_handle: &gpui::ScrollHandle, index: usize) {
    scroll_tree_row_into_view(scroll_handle, tree_row_height_px(), index);
}

/// 在可见路径序列中定位当前行并按方向计算目标索引。
pub(super) fn tree_move_target(
    paths: &[CanonicalPath],
    current: Option<&CanonicalPath>,
    delta: isize,
) -> Option<usize> {
    if paths.is_empty() {
        return None;
    }
    let current = current.and_then(|selected| paths.iter().position(|path| path == selected));
    Some(tree_move_index(paths.len(), current, delta))
}

/// Home/End 目标索引；空路径序列没有目标。
pub(super) fn tree_edge_target(paths: &[CanonicalPath], end: bool) -> Option<usize> {
    tree_edge_index(paths.len(), end)
}

/// 可见父级行索引；根路径或父级不可见返回 None。
pub(super) fn tree_parent_row_index(
    paths: &[CanonicalPath],
    selected: &CanonicalPath,
) -> Option<usize> {
    let parent = selected.as_path().parent()?;
    paths.iter().position(|path| path.as_path() == parent)
}

/// 已展开目录后的首个可见子行索引。
pub(super) fn tree_first_child_row_index(
    paths: &[CanonicalPath],
    selected: &CanonicalPath,
) -> Option<usize> {
    let position = paths.iter().position(|path| path == selected)?;
    let next = paths.get(position + 1)?;
    (next.as_path().parent() == Some(selected.as_path())).then_some(position + 1)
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

/// 行尾链接/循环标记：循环优先，其次链接方向，普通条目为空。
pub(super) fn tree_entry_marker(kind: FileTreeEntryKind, cyclic: bool) -> &'static str {
    if cyclic {
        "↻"
    } else {
        match kind {
            FileTreeEntryKind::LinkDirectory | FileTreeEntryKind::LinkFile => "↗",
            FileTreeEntryKind::BrokenLink => "⊘",
            FileTreeEntryKind::Directory | FileTreeEntryKind::File => "",
        }
    }
}

/// 条目类型图标：损坏链接回退默认文件图标，目录按展开态取文件夹图标。
pub(super) fn tree_entry_icon_path(
    kind: FileTreeEntryKind,
    name: &str,
    expanded: bool,
) -> &'static str {
    if kind == FileTreeEntryKind::BrokenLink {
        file_icon_path("")
    } else if kind.is_directory() {
        folder_icon_path(name, expanded)
    } else {
        file_icon_path(name)
    }
}

/// 树行 tooltip：规范路径 + 链接目标 + 循环说明。
pub(super) fn tree_row_tooltip(
    path: &CanonicalPath,
    link_target: Option<&str>,
    cyclic: bool,
    cycle_hint: &str,
) -> String {
    let mut tooltip = path.as_path().to_string_lossy().replace('\\', "/");
    if let Some(target) = link_target {
        tooltip.push_str(&format!("  →  {target}"));
    }
    if cyclic {
        tooltip.push_str("  ·  ");
        tooltip.push_str(cycle_hint);
    }
    tooltip
}

/// 行尾链接/循环标记元素；空标记不渲染。
pub(super) fn tree_row_marker(marker: &'static str, color: Hsla) -> Option<AnyElement> {
    (!marker.is_empty()).then(|| {
        div()
            .flex_none()
            .pl(ui::px(2.0))
            .text_color(color)
            .child(marker)
            .into_any_element()
    })
}

/// 行尾次要状态文字（不可读计数、加载中）；可选调试选择器。
pub(super) fn tree_row_note(
    text: impl Into<String>,
    color: Hsla,
    selector: Option<String>,
) -> AnyElement {
    let mut note = div()
        .flex_none()
        .px_1()
        .text_xs()
        .text_color(color)
        .child(text.into());
    if let Some(selector) = selector {
        note = note.debug_selector(move || selector);
    }
    note.into_any_element()
}

/// 行内新建输入行：与共享树行同高，按目标目录子项层级缩进。
pub(super) fn tree_inline_input_row(
    palette: TreeRowPalette,
    depth: usize,
    guide_selector_base: &str,
    content_selector: &'static str,
    folder: bool,
    input: &gpui::Entity<gpui_component::input::InputState>,
) -> AnyElement {
    let icon_path = if folder {
        folder_icon_path("", false)
    } else {
        file_icon_path("")
    };
    tree_inline_create_row(
        depth,
        guide_selector_base,
        content_selector,
        icon_path,
        palette,
        gpui_component::input::Input::new(input).into_any_element(),
    )
}

/// Commit 与 Explorer 行尾状态字母共用的语义档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GitStatusTone {
    Danger,
    Success,
    Warning,
    Muted,
}

impl GitStatusTone {
    pub(super) fn color(self, theme: &Theme) -> Hsla {
        match self {
            Self::Danger => theme.danger,
            Self::Success => theme.success,
            Self::Warning => theme.warning,
            Self::Muted => theme.muted_foreground,
        }
    }
}

/// 状态字母语义档位：冲突/未跟踪/删除危险，新增成功，修改/重命名警告。
pub(super) fn git_status_tone(status_label: &str, conflict: bool) -> GitStatusTone {
    if conflict || status_label.contains(['U', 'D', '?']) {
        GitStatusTone::Danger
    } else if status_label.contains('A') {
        GitStatusTone::Success
    } else if status_label.contains(['M', 'R']) {
        GitStatusTone::Warning
    } else {
        GitStatusTone::Muted
    }
}

/// 单字符状态字母的语义档位。
pub(super) fn git_status_tone_char(label: char, conflict: bool) -> GitStatusTone {
    let mut buffer = [0_u8; 4];
    let text: &str = label.encode_utf8(&mut buffer);
    git_status_tone(text, conflict)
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

    fn path(text: &str) -> CanonicalPath {
        CanonicalPath::new(text.to_owned()).unwrap()
    }

    /// 路径序列导航辅助与共享行高：移动、首末、父级与首个子行索引一致。
    #[test]
    fn tree_path_navigation_helpers_match_visible_order() {
        assert_eq!(tree_row_height_px(), ui::px(TREE_ROW_HEIGHT_PX).as_f32());
        let root = path("C:/tree/root");
        let dir = path("C:/tree/root/dir");
        let child = path("C:/tree/root/dir/child");
        let sibling = path("C:/tree/root/sibling");
        let paths = vec![dir.clone(), child.clone(), sibling.clone()];
        assert_eq!(tree_move_target(&[], None, 1), None);
        assert_eq!(tree_move_target(&paths, Some(&dir), 1), Some(1));
        assert_eq!(tree_move_target(&paths, None, -1), Some(2));
        assert_eq!(tree_edge_target(&paths, false), Some(0));
        assert_eq!(tree_edge_target(&paths, true), Some(2));
        assert_eq!(tree_edge_target(&[], true), None);
        assert_eq!(tree_parent_row_index(&paths, &child), Some(0));
        assert_eq!(tree_parent_row_index(&paths, &dir), None);
        assert_eq!(tree_first_child_row_index(&paths, &dir), Some(1));
        assert_eq!(tree_first_child_row_index(&paths, &child), None);
        assert_eq!(tree_first_child_row_index(&paths, &root), None);
    }

    /// 行尾标记、链接 tooltip 与状态语义档位保持既有映射。
    #[test]
    fn tree_row_marker_tooltip_and_tone_helpers_preserve_semantics() {
        assert_eq!(tree_entry_marker(FileTreeEntryKind::Directory, true), "↻");
        assert_eq!(
            tree_entry_marker(FileTreeEntryKind::LinkDirectory, false),
            "↗"
        );
        assert_eq!(tree_entry_marker(FileTreeEntryKind::LinkFile, false), "↗");
        assert_eq!(tree_entry_marker(FileTreeEntryKind::BrokenLink, false), "⊘");
        assert_eq!(tree_entry_marker(FileTreeEntryKind::File, false), "");

        let target = path("C:/tree/link");
        let plain = tree_row_tooltip(&target, None, false, "循环");
        assert!(plain.contains("tree/link"), "tooltip 使用正斜杠: {plain}");
        let linked = tree_row_tooltip(&target, Some("C:/real"), false, "循环");
        assert!(linked.contains("  →  C:/real"));
        let cyclic = tree_row_tooltip(&target, None, true, "循环链接");
        assert!(cyclic.contains("  ·  循环链接"));

        assert_eq!(git_status_tone_char('U', false), GitStatusTone::Danger);
        assert_eq!(git_status_tone("UU", true), GitStatusTone::Danger);
        assert_eq!(git_status_tone_char('A', false), GitStatusTone::Success);
        assert_eq!(git_status_tone_char('M', false), GitStatusTone::Warning);
        assert_eq!(git_status_tone_char('!', false), GitStatusTone::Muted);
    }
}
