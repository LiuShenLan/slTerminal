// Explorer 侧栏、右键菜单与粘贴冲突决定面的 GPUI 渲染。

use crate::app_shell::ui_scale as ui;
use gpui::{AnyElement, Context, IntoElement as _, MouseButton, ParentElement as _, Window};
use gpui_component::ActiveTheme as _;

use super::super::file_tree_row::{
    TreeRowPalette, git_status_tone_char, label_area, tree_chevron, tree_entry_icon_path,
    tree_entry_marker, tree_icon, tree_inline_input_row, tree_label, tree_row, tree_row_marker,
    tree_row_note, tree_row_tooltip,
};
use super::super::modal_actions::ActionKey;
use super::super::side_view::SideView;
use super::*;
use crate::app_shell::paste_service::PasteConflictDecision;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

pub(crate) fn render_explorer(
    view: &mut SideView,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    view.ensure_explorer_filter_input(window, cx);
    let inline_input = view.explorer_inline_edit_input();
    let scroll_handle = view.explorer_scroll_handle().cloned();
    let multi_selection = view.explorer_multi_selection().cloned().unwrap_or_default();
    let multi_active = super::super::file_tree_actions::is_multi_selection(&multi_selection);
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    // 行内输入每帧确保持有焦点；焦点丢失由订阅收合草稿。
    if let Some(input) = view.explorer_inline_edit_input() {
        let handle = input.read(cx).focus_handle(cx);
        if !handle.is_focused(window) {
            window.focus(&handle, cx);
        }
    }
    let Some(runtime) = &view.explorer else {
        return no_ready_root_element(slterm_workspace::SideViewId::Explorer, cx);
    };
    let Some(scroll_handle) = scroll_handle else {
        return no_ready_root_element(slterm_workspace::SideViewId::Explorer, cx);
    };
    let root = runtime.tree.root_path().clone();
    let status = runtime.status.clone();
    let filter_active = runtime.filter_active();
    let index_building = runtime.filter_index_building();
    let index_failed = runtime.filter_index_failed();
    let index_truncated = runtime.filter_index_truncated();
    let filter_input = runtime.filter_input.clone();
    let rows = runtime.ui_rows();
    let error = runtime.error;
    let notice = runtime.notice;
    let inline_target = runtime
        .inline_edit
        .as_ref()
        .and_then(|edit| edit.target.clone());
    let create_directory = runtime
        .inline_edit
        .as_ref()
        .and_then(super::InlineEdit::create_target);
    let create_is_folder = runtime
        .inline_edit
        .as_ref()
        .is_some_and(|edit| edit.kind == super::ExplorerInputKind::NewFolder);
    let create_index = create_directory.as_ref().map(|directory| {
        if directory == &root {
            0
        } else {
            rows.iter()
                .position(|row| &row.path == directory)
                .map(|index| index + 1)
                .unwrap_or(0)
        }
    });
    let create_depth = create_directory
        .as_ref()
        .map(|directory| {
            if directory == &root {
                0
            } else {
                rows.iter()
                    .find(|row| &row.path == directory)
                    .map(|row| row.depth + 1)
                    .unwrap_or(0)
            }
        })
        .unwrap_or(0);
    let status_label = runtime.repo_root.as_ref().map(|_| {
        language.format(
            Message::SidebarExplorerChanges,
            &[("count", &runtime.status_entries.to_string())],
        )
    });
    let truncated = runtime.truncated;
    let expanded = rows
        .iter()
        .filter(|row| runtime.tree.is_expanded(&row.path))
        .map(|row| row.path.clone())
        .collect::<BTreeSet<_>>();
    // 大目录只渲染可见区间，两端用等高占位维持完整滚动范围。
    let scroll_top = -f32::from(scroll_handle.offset().y);
    let viewport = f32::from(scroll_handle.bounds().size.height);
    let visible_rows = explorer_render_window(rows.len(), scroll_top, viewport);
    let mut list = div()
        .id("explorer-tree")
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .text_sm();
    if let Some(error) = error {
        match error {
            ExplorerError::RootUnavailable => {
                // 根不可用必须给出 typed 说明与真实动作，不只一行文本。
                list = list.child(no_ready_root_element(
                    slterm_workspace::SideViewId::Explorer,
                    cx,
                ));
            }
            ExplorerError::DirectoryRead => {
                list = list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(cx.theme().muted_foreground)
                        .debug_selector(|| "explorer-error".to_owned())
                        .child(language.text(Message::ExplorerErrorDirectoryRead)),
                );
            }
        }
    }
    if index_building {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "explorer-index-loading".to_owned())
                .child(language.text(Message::SidebarLoading)),
        );
    }
    if index_truncated {
        let count = super::index::EXPLORER_FILTER_ENTRY_LIMIT.to_string();
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "explorer-index-truncated".to_owned())
                .child(language.format(Message::ExplorerTruncated, &[("count", &count)])),
        );
    }
    if rows.is_empty() && error.is_none() && runtime.reading && !index_building {
        // 读取中显示行内占位，不留无说明空白，也不冒充空目录。
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "explorer-loading".to_owned())
                .child(language.text(Message::SidebarLoading)),
        );
    }
    if index_failed {
        list = list.child(super::index::explorer_index_failed(cx));
    } else if filter_active
        && rows.is_empty()
        && error.is_none()
        && !runtime.reading
        && !index_building
    {
        list = list.child(super::index::explorer_filter_empty(cx));
    } else if rows.is_empty() && error.is_none() && !runtime.reading && !index_building {
        list = list.child(
            div()
                .debug_selector(|| "explorer-empty".to_owned())
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(super::super::sidebar_ui::empty_state(
                    slterm_workspace::SideViewId::Explorer,
                    Message::ExplorerEmpty,
                    None,
                    cx,
                ))
                .child(
                    div()
                        .id("explorer-empty-new-file")
                        .debug_selector(|| "explorer-empty-new-file".to_owned())
                        .px_2()
                        .py_1()
                        .rounded(ui::px(4.0))
                        .cursor_pointer()
                        .text_xs()
                        .text_color(cx.theme().accent)
                        .aria_label(language.text(Message::ExplorerMenuNewFile))
                        .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                let directory = view
                                    .explorer
                                    .as_ref()
                                    .map(|runtime| runtime.tree.root_path().clone());
                                if let Some(directory) = directory {
                                    view.explorer_begin_inline_create(directory, false, window, cx);
                                }
                            }),
                        )
                        .child(language.text(Message::ExplorerMenuNewFile)),
                ),
        );
    }
    if visible_rows.start > 0 {
        list = list.child(
            div()
                .flex_none()
                .h(ui::px(visible_rows.start as f32 * EXPLORER_ROW_HEIGHT_PX)),
        );
    }
    if create_index == Some(0)
        && let Some(input) = inline_input.as_ref()
    {
        list = list.child(tree_inline_input_row(
            TreeRowPalette::from_theme(cx.theme()),
            create_depth,
            "explorer-inline-create",
            "explorer-inline-create",
            create_is_folder,
            input,
        ));
    }
    let palette = TreeRowPalette::from_theme(cx.theme());
    for (offset, row) in rows[visible_rows.clone()].iter().enumerate() {
        let index = visible_rows.start + offset;
        let selected = row.selected;
        let is_directory = row.kind.is_directory();
        let open = expanded.contains(&row.path);
        let relative = relative_text(&root, &row.path).unwrap_or_default();
        let cyclic = row.directory_status == Some(DirectoryStatus::Cycle);
        let marker = tree_entry_marker(row.kind, cyclic);
        let ignored = path_is_ignored(&status, &row.path);
        let status_char = status
            .get(&row.path)
            .map(|(label, _)| *label)
            .filter(|label| *label != 'I');
        let selector = format!("explorer-row-{relative}");
        let editing = inline_target.as_ref() == Some(&row.path);
        let multi = multi_active
            && super::super::file_tree_actions::row_is_multi(&multi_selection, &row.path);
        let path = row.path.clone();
        let menu_path = path.clone();
        let editing_input = editing.then(|| inline_input.clone()).flatten();
        let icon_path = tree_entry_icon_path(row.kind, &row.name, open);
        let chevron = tree_chevron(
            is_directory,
            open,
            palette.muted,
            format!("explorer-chevron-{relative}"),
        );
        let icon = tree_icon(icon_path, format!("explorer-icon-{relative}"));
        let label_element = match editing_input {
            Some(input) => label_area()
                .debug_selector(|| "explorer-rename-input".to_owned())
                .child(gpui_component::input::Input::new(&input))
                .into_any_element(),
            None => {
                let tooltip = tree_row_tooltip(
                    &path,
                    row.link_target.as_deref(),
                    cyclic,
                    language.text(Message::SidebarExplorerLinkCycle),
                );
                tree_label(
                    format!("explorer-label-{relative}"),
                    row.name.clone(),
                    Some(tooltip),
                )
            }
        };
        let marker_element = tree_row_marker(marker, palette.muted);
        let unreadable_element = (row.kind.is_directory() && row.unreadable > 0).then(|| {
            let text = language.format(
                Message::SidebarExplorerUnreadable,
                &[("count", &row.unreadable.to_string())],
            );
            tree_row_note(
                text,
                cx.theme().warning,
                Some(format!("explorer-unreadable-{relative}")),
            )
        });
        let loading_element = (row.kind.is_directory()
            && row.directory_status.is_none()
            && runtime.tree.directory_status(&row.path) == DirectoryStatus::Loading)
            .then(|| {
                tree_row_note(
                    language.text(Message::SidebarLoading).to_owned(),
                    cx.theme().muted_foreground,
                    Some(format!("explorer-loading-{relative}")),
                )
            });
        let status_element = status_char.map(|label| {
            let message = match label {
                'U' => Some(Message::SidebarExplorerStatusUntracked),
                'D' => Some(Message::SidebarExplorerStatusDeleted),
                'A' => Some(Message::SidebarExplorerStatusAdded),
                'M' => Some(Message::SidebarExplorerStatusModified),
                'R' => Some(Message::SidebarExplorerStatusRenamed),
                _ => None,
            };
            let color = git_status_tone_char(label, false).color(cx.theme());
            let status_text = message.map(|message| language.text(message).to_owned());
            let mut badge = div()
                .id(("explorer-status", index))
                .flex_none()
                .ml_auto()
                .pr_2()
                .text_color(color)
                .debug_selector(move || format!("explorer-status-{label}"))
                .child(label.to_string());
            if let Some(status_text) = status_text {
                badge = badge
                    .aria_label(status_text.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(status_text.clone()).build(window, cx)
                    });
            }
            badge.into_any_element()
        });
        let guide_base = format!("explorer-guide-{relative}");
        let row_element = tree_row(
            row.depth,
            selected,
            multi,
            ignored,
            &guide_base,
            palette,
            move |content| {
                let mut content = content.child(chevron).child(icon).child(label_element);
                if let Some(element) = marker_element {
                    content = content.child(element);
                }
                if let Some(element) = unreadable_element {
                    content = content.child(element);
                }
                if let Some(element) = loading_element {
                    content = content.child(element);
                }
                if let Some(element) = status_element {
                    content = content.child(element);
                }
                content
            },
        )
        .id(("explorer-row", index))
        .debug_selector(move || selector.clone())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                if event.click_count >= 2 {
                    // 目录的展开已由首击完成；双击只对文件执行打开。
                    if !is_directory {
                        view.explorer_double_click_at(&path, window, cx);
                    }
                } else if event.modifiers.control {
                    view.explorer_toggle_multi_selection(&path, cx);
                } else {
                    view.explorer_select_at(&path, cx);
                    if is_directory {
                        view.explorer_toggle_directory_at(&path, cx);
                    }
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                view.explorer_open_menu_at(&menu_path, Some(event.position), window, cx);
            }),
        );
        list = list.child(row_element);
        if create_index == Some(index + 1)
            && let Some(input) = inline_input.as_ref()
        {
            list = list.child(tree_inline_input_row(
                palette,
                create_depth,
                "explorer-inline-create",
                "explorer-inline-create",
                create_is_folder,
                input,
            ));
        }
    }
    if visible_rows.end < rows.len() {
        list = list.child(div().flex_none().h(ui::px(
            (rows.len() - visible_rows.end) as f32 * EXPLORER_ROW_HEIGHT_PX,
        )));
    }

    let mut header = div()
        .id("explorer-header")
        .flex()
        .items_center()
        .gap(ui::px(4.0))
        .h(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_HEIGHT))
        .px(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_PADDING_X));
    if let Some(input) = filter_input {
        header = header.child(
            div()
                .flex_grow(1.0)
                .min_w_0()
                .debug_selector(|| "explorer-filter-input".to_owned())
                .child(gpui_component::input::Input::new(&input)),
        );
    } else if let Some(label) = status_label {
        header = header.child(
            div()
                .flex_grow(1.0)
                .min_w_0()
                .truncate()
                .debug_selector(|| "explorer-status".to_owned())
                .text_color(cx.theme().muted_foreground)
                .child(label),
        );
    } else {
        header = header.child(div().flex_grow(1.0));
    }
    if truncated {
        let count = EXPLORER_DIRECTORY_ENTRY_LIMIT.to_string();
        header = header.child(
            div()
                .flex_none()
                .debug_selector(|| "explorer-truncated".to_owned())
                .text_color(cx.theme().muted_foreground)
                .child(language.format(Message::ExplorerTruncated, &[("count", &count)])),
        );
    }
    if runtime.status_error {
        header = header.child(
            div()
                .flex_none()
                .debug_selector(|| "explorer-status-stale".to_owned())
                .text_color(cx.theme().warning)
                .child(language.text(Message::ExplorerStatusStale)),
        );
        header = header.child(
            div()
                .id("explorer-status-retry")
                .flex_none()
                .cursor_pointer()
                .debug_selector(|| "explorer-status-retry".to_owned())
                .text_color(cx.theme().accent)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.explorer_retry_status(window, cx);
                    }),
                )
                .child(language.text(Message::ExplorerStatusRetry)),
        );
    }
    header = header.child(
        div()
            .id("explorer-header-new")
            .flex_none()
            .cursor_pointer()
            .debug_selector(|| "explorer-header-new".to_owned())
            .text_color(cx.theme().muted_foreground)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.explorer_open_blank_menu(Some(event.position), window, cx);
                }),
            )
            .child("+"),
    );
    let mut panel = div()
        .id("explorer-panel")
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|view, event: &MouseDownEvent, window, cx| {
                view.explorer_open_blank_menu(Some(event.position), window, cx);
            }),
        )
        .child(header);
    if let Some(notice) = notice {
        panel = panel.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "explorer-notice".to_owned())
                .child(language.text(notice)),
        );
    }
    panel = panel.child(list);
    panel.into_any_element()
}

/// 无就绪根：typed 说明与去导航／刷新两个真实入口。
pub(crate) fn no_ready_root_element(
    id: slterm_workspace::SideViewId,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let prefix = match id {
        slterm_workspace::SideViewId::Explorer => "explorer",
        slterm_workspace::SideViewId::Commit => "commit",
        _ => "side-view",
    };
    let nav_selector = format!("{prefix}-no-ready-root-nav");
    let refresh_selector = format!("{prefix}-no-ready-root-refresh");
    super::super::sidebar_ui::empty_state_container(cx)
        .id(format!("{prefix}-no-ready-root"))
        .debug_selector(move || format!("{prefix}-no-ready-root"))
        .child(super::super::sidebar_ui::empty_state_icon_element(id, cx))
        .child(language.text(Message::SidebarNoReadyRoot))
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .id(nav_selector.clone())
                        .debug_selector(move || nav_selector.clone())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .cursor_pointer()
                        .text_color(cx.theme().foreground)
                        .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| view.open_nav_view(window, cx)),
                        )
                        .child(language.text(Message::SidebarGoNav)),
                )
                .child(
                    div()
                        .id(refresh_selector.clone())
                        .debug_selector(move || refresh_selector.clone())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(cx.theme().border)
                        .cursor_pointer()
                        .text_color(cx.theme().foreground)
                        .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.refresh_root_availability(window, cx);
                            }),
                        )
                        .child(language.text(Message::SidebarRefresh)),
                ),
        )
        .into_any_element()
}

/// 树模态对话框统一外框：遮罩、聚焦、Escape 处理与顶部居中面板。
fn tree_modal_frame(
    debug_selector: &'static str,
    focus: &gpui::FocusHandle,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
    stop_mouse: bool,
    on_key_down: impl Fn(&gpui::KeyDownEvent, &mut Window, &mut gpui::App) + 'static,
    panel: gpui::Div,
) -> AnyElement {
    if !focus.is_focused(window) {
        window.focus(focus, cx);
    }
    let mut overlay = div()
        .absolute()
        .inset_0()
        .occlude()
        .track_focus(focus)
        .on_key_down(on_key_down);
    if stop_mouse {
        overlay = overlay.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    overlay
        .bg(cx.theme().background.opacity(0.7))
        .debug_selector(move || debug_selector.to_owned())
        .child(
            div()
                .absolute()
                .top(ui::px(90.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(panel),
        )
        .into_any_element()
}

/// 树决定面共享面板外框：宽度、内边距、间距与主题语义色单点。
fn tree_dialog_panel(cx: &Context<'_, AppRoot>) -> gpui::Div {
    div()
        .w(ui::px(520.0))
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
}

/// 树决定面按钮：id、调试锚点、焦点配色与点击挂接统一构造。
struct TreeDialogButton {
    debug_id: &'static str,
    label: &'static str,
    color: gpui::Hsla,
    highlight: gpui::Hsla,
    focus_bg: Option<gpui::Hsla>,
    focused: bool,
    pad_x: bool,
}

impl TreeDialogButton {
    fn new(debug_id: &'static str, label: &'static str, color: gpui::Hsla) -> Self {
        Self {
            debug_id,
            label,
            color,
            highlight: color,
            focus_bg: None,
            focused: false,
            pad_x: false,
        }
    }

    fn highlight(mut self, color: gpui::Hsla) -> Self {
        self.highlight = color;
        self
    }

    fn focus_bg(mut self, color: gpui::Hsla) -> Self {
        self.focus_bg = Some(color);
        self
    }

    fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    fn padded(mut self) -> Self {
        self.pad_x = true;
        self
    }

    fn render(
        self,
        on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> AnyElement {
        let Self {
            debug_id,
            label,
            color,
            highlight,
            focus_bg,
            focused,
            pad_x,
        } = self;
        let mut button = div()
            .id(debug_id)
            .debug_selector(move || debug_id.to_owned())
            .text_xs()
            .cursor_pointer()
            .text_color(if focused { highlight } else { color });
        if pad_x {
            button = button.px_1();
        }
        if focused && let Some(focus_bg) = focus_bg {
            button = button.bg(focus_bg);
        }
        button
            .on_mouse_down(MouseButton::Left, on_click)
            .child(label)
            .into_any_element()
    }
}

/// 粘贴冲突逐项目标标签：真实文件名与所在目录，只用于确认面。
fn paste_conflict_labels(pending: &PastePending, language: crate::i18n::UiLanguage) -> Vec<String> {
    pending
        .prepared
        .conflicts()
        .into_iter()
        .map(|target| {
            let name = target
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| target.as_path().display().to_string());
            let dir = target
                .as_path()
                .parent()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default();
            language.format(
                Message::SidebarAgentPasteConflictItem,
                &[("name", &name), ("dir", &dir)],
            )
        })
        .collect()
}

/// 粘贴冲突决定面：Explorer 与 Agent Files 共用同一布局与键盘/指针动作链。
pub(super) fn render_paste_dialog(
    root: &AppRoot,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
    domain: FileTreeDomain,
) -> Option<AnyElement> {
    let pending = root.paste_pending(domain)?;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let conflicts = pending.prepared.conflicts().len().to_string();
    let focus = pending.focus_handle.clone();
    let action_index = pending.action_focus.index();
    let (title, body, cancel_label, skip_label, replace_label, debug_id) = match domain {
        FileTreeDomain::Explorer => (
            Message::ExplorerPasteConflictTitle,
            Message::ExplorerPasteConflictBody,
            Message::ExplorerPasteCancel,
            Message::ExplorerPasteSkip,
            Message::ExplorerPasteReplace,
            "explorer-paste-dialog",
        ),
        FileTreeDomain::AgentFiles => (
            Message::SidebarAgentPasteConflictTitle,
            Message::SidebarAgentPasteConflictBody,
            Message::SidebarAgentPasteCancel,
            Message::SidebarAgentPasteSkip,
            Message::SidebarAgentPasteReplace,
            "agent-files-paste-dialog",
        ),
    };
    let labels =
        (domain == FileTreeDomain::AgentFiles).then(|| paste_conflict_labels(pending, language));
    let muted = cx.theme().muted_foreground;
    let foreground = cx.theme().foreground;
    let accent = cx.theme().accent;
    let danger = cx.theme().danger;
    let focus_bg = match domain {
        FileTreeDomain::Explorer => cx.theme().sidebar_focus_fill(),
        FileTreeDomain::AgentFiles => accent.opacity(0.15),
    };
    let mut panel = tree_dialog_panel(cx)
        .child(div().text_sm().child(language.text(title)))
        .child(div().text_xs().text_color(muted).child(language.text(body)))
        .child(div().text_xs().text_color(muted).child(conflicts));
    if let Some(labels) = labels {
        panel = panel.child(
            div()
                .id("agent-files-paste-conflict-list")
                .flex()
                .flex_col()
                .gap_1()
                .max_h(ui::px(220.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(language.text(Message::SidebarAgentPasteConflictTargets)),
                )
                .children(labels.into_iter().enumerate().map(|(index, label)| {
                    div()
                        .debug_selector(move || format!("agent-files-paste-conflict-{index}"))
                        .text_xs()
                        .text_color(foreground)
                        .child(label)
                })),
        );
    }
    let (cancel_id, skip_id, replace_id) = match domain {
        FileTreeDomain::Explorer => (
            "explorer-paste-cancel",
            "explorer-paste-skip",
            "explorer-paste-replace",
        ),
        FileTreeDomain::AgentFiles => (
            "agent-files-paste-cancel",
            "agent-files-paste-skip",
            "agent-files-paste-replace",
        ),
    };
    let cancel = TreeDialogButton::new(cancel_id, language.text(cancel_label), foreground)
        .highlight(accent)
        .focus_bg(focus_bg)
        .focused(action_index == 0)
        .padded()
        .render(cx.listener(move |root, _, _, cx| {
            root.file_tree_paste_cancel(domain, cx);
        }));
    let skip = TreeDialogButton::new(skip_id, language.text(skip_label), accent)
        .highlight(accent)
        .focus_bg(focus_bg)
        .focused(action_index == 1)
        .padded()
        .render(cx.listener(move |root, _, _, cx| {
            root.file_tree_paste_decide(domain, PasteConflictDecision::Skip, cx);
        }));
    let replace = TreeDialogButton::new(replace_id, language.text(replace_label), danger)
        .highlight(accent)
        .focus_bg(focus_bg)
        .focused(action_index == 2)
        .padded()
        .render(cx.listener(move |root, _, _, cx| {
            root.file_tree_paste_decide(domain, PasteConflictDecision::Replace, cx);
        }));
    panel = panel.child(
        div()
            .flex()
            .justify_end()
            .gap_3()
            .child(cancel)
            .child(skip)
            .child(replace),
    );
    let on_key = cx.listener(move |root, event: &gpui::KeyDownEvent, _window, cx| {
        if event.keystroke.key == "escape" {
            root.file_tree_paste_cancel(domain, cx);
            return;
        }
        let key = root
            .paste_pending_mut(domain)
            .map(|pending| pending.action_focus.handle_key(event));
        match key {
            Some(ActionKey::Moved) => {
                cx.stop_propagation();
                cx.notify();
            }
            Some(ActionKey::Activate(0)) => root.file_tree_paste_cancel(domain, cx),
            Some(ActionKey::Activate(1)) => {
                root.file_tree_paste_decide(domain, PasteConflictDecision::Skip, cx);
            }
            Some(ActionKey::Activate(2)) => {
                root.file_tree_paste_decide(domain, PasteConflictDecision::Replace, cx);
            }
            _ => {}
        }
    });
    Some(tree_modal_frame(
        debug_id, &focus, window, cx, false, on_key, panel,
    ))
}

/// 删除确认面：Explorer 与 Agent Files 共用模态外框、面板与 Escape 取消语义。
pub(super) fn render_delete_dialog(
    root: &AppRoot,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
    domain: FileTreeDomain,
) -> Option<AnyElement> {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let muted = cx.theme().muted_foreground;
    let foreground = cx.theme().foreground;
    let accent = cx.theme().accent;
    let danger = cx.theme().danger;
    let (debug_id, focus, panel) = match domain {
        FileTreeDomain::Explorer => {
            let confirm = root.explorer_delete_confirm.as_ref()?;
            let focus = confirm.focus_handle.clone();
            let body_color = if confirm.permanent { danger } else { muted };
            let focus_bg = cx.theme().sidebar_focus_fill();
            let cancel = TreeDialogButton::new(
                "explorer-delete-cancel",
                language.text(Message::ExplorerMenuCancel),
                foreground,
            )
            .highlight(accent)
            .focus_bg(focus_bg)
            .padded()
            .render(cx.listener(move |root, _, _, cx| {
                root.file_tree_delete_cancel(domain, cx);
            }));
            let confirm_button = TreeDialogButton::new(
                "explorer-delete-confirm",
                language.text(Message::ExplorerConfirm),
                danger,
            )
            .highlight(danger)
            .focus_bg(focus_bg)
            .focused(true)
            .padded()
            .render(cx.listener(move |root, _, window, cx| {
                root.file_tree_delete_decide(domain, window, cx);
            }));
            let panel = tree_dialog_panel(cx)
                .child(
                    div()
                        .text_sm()
                        .child(language.text(Message::ExplorerConfirmDeleteTitle)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(body_color)
                        .child(language.text(Message::ExplorerConfirmDeleteBody)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_3()
                        .child(cancel)
                        .child(confirm_button),
                );
            ("explorer-delete-dialog", focus, panel)
        }
        FileTreeDomain::AgentFiles => {
            let confirm = root.agent_files_delete_confirm.as_ref()?;
            let focus = confirm.focus_handle.clone();
            let count = confirm.targets.len().to_string();
            let mut panel = tree_dialog_panel(cx)
                .child(
                    div()
                        .text_sm()
                        .child(language.text(Message::SidebarAgentConfirmDeleteTitle)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(language.text(Message::SidebarAgentConfirmDeleteBody)),
                )
                .child(div().text_xs().text_color(muted).child(count));
            for (index, target) in confirm.targets.iter().enumerate() {
                let name = target
                    .path
                    .as_path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target.path.as_path().display().to_string());
                let dir = target
                    .path
                    .as_path()
                    .parent()
                    .map(|dir| dir.display().to_string())
                    .unwrap_or_default();
                let label = language.format(
                    Message::SidebarAgentConfirmDeleteTarget,
                    &[("name", &name), ("dir", &dir)],
                );
                let mut entry = div().flex().flex_col().gap_1().child(
                    div()
                        .debug_selector(move || format!("agent-files-menu-delete-target-{index}"))
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{} · {}", target.root_name, label)),
                );
                if target.is_dir {
                    entry = entry.child(
                        div()
                            .debug_selector(move || format!("agent-files-menu-delete-dir-{index}"))
                            .text_xs()
                            .text_color(danger)
                            .child(language.text(Message::SidebarAgentConfirmDeleteDirectory)),
                    );
                }
                panel = panel.child(entry);
            }
            let cancel = TreeDialogButton::new(
                "agent-files-menu-cancel",
                language.text(Message::SidebarAgentCancel),
                foreground,
            )
            .render(cx.listener(move |root, _, _, cx| {
                root.file_tree_delete_cancel(domain, cx);
            }));
            let confirm_button = TreeDialogButton::new(
                "agent-files-menu-confirm",
                language.text(Message::SidebarAgentConfirm),
                danger,
            )
            .render(cx.listener(move |root, _, window, cx| {
                root.file_tree_delete_decide(domain, window, cx);
            }));
            panel = panel.child(
                div()
                    .flex()
                    .justify_end()
                    .gap_3()
                    .child(cancel)
                    .child(confirm_button),
            );
            ("agent-files-delete-dialog", focus, panel)
        }
    };
    let on_key = cx.listener(move |root, event: &gpui::KeyDownEvent, _window, cx| {
        if event.keystroke.key == "escape" {
            root.file_tree_delete_cancel(domain, cx);
        }
    });
    Some(tree_modal_frame(
        debug_id, &focus, window, cx, true, on_key, panel,
    ))
}

/// Explorer 删除确认面：目标集合、永久标记与焦点都来自 AppRoot 唯一状态。
pub(crate) fn render_explorer_delete_confirm(
    root: &AppRoot,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
) -> Option<AnyElement> {
    render_delete_dialog(root, window, cx, FileTreeDomain::Explorer)
}

/// Explorer 粘贴冲突决定面；只有存在冲突预检结果时出现。
pub(crate) fn render_explorer_paste_dialog(
    root: &AppRoot,
    window: &mut gpui::Window,
    cx: &mut Context<'_, AppRoot>,
) -> Option<AnyElement> {
    render_paste_dialog(root, window, cx, FileTreeDomain::Explorer)
}

#[cfg(test)]
mod explorer_status_tests {
    use super::*;

    fn create_junction(link: &std::path::Path, target: &std::path::Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "必须真实创建 NTFS junction");
    }

    #[test]
    fn directory_read_classifies_junctions_and_broken_links() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside.txt"), b"x").unwrap();
        let missing = temp.path().join("missing");
        std::fs::create_dir(&missing).unwrap();
        let link = temp.path().join("linked");
        let broken = temp.path().join("broken");
        create_junction(&link, &target);
        create_junction(&broken, &missing);
        std::fs::remove_dir(&missing).unwrap();
        std::fs::write(temp.path().join("plain.txt"), b"x").unwrap();

        let root = CanonicalPath::new(dunce::canonicalize(temp.path()).unwrap()).unwrap();
        let outcome = read_directory_limited(&root, 100).unwrap();
        assert_eq!(outcome.unreadable, 0);
        let by_name = |name: &str| {
            outcome
                .entries
                .iter()
                .find(|entry| {
                    entry
                        .path
                        .as_path()
                        .file_name()
                        .is_some_and(|value| value == name)
                })
                .unwrap_or_else(|| panic!("缺少条目 {name}: {:?}", outcome.entries))
        };
        let linked = by_name("linked");
        assert_eq!(linked.kind, FileTreeEntryKind::LinkDirectory);
        assert!(
            linked
                .link_target
                .as_deref()
                .is_some_and(|target| target.ends_with("target")),
            "目录链接必须携带目标展示文本: {linked:?}"
        );
        assert_eq!(by_name("broken").kind, FileTreeEntryKind::BrokenLink);
        assert_eq!(by_name("plain.txt").kind, FileTreeEntryKind::File);

        let link_path = CanonicalPath::new(link).unwrap();
        let children = read_directory_limited(&link_path, 100).unwrap();
        assert!(
            children
                .entries
                .iter()
                .any(|entry| entry.path.as_path().ends_with("inside.txt")),
            "目录链接必须可读取目标内容"
        );
    }

    /// 单目录读取有上限，超限必须显式报告截断而不是静默伪装成完整目录。
    #[test]
    fn directory_read_is_capped_and_reports_truncation() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..5 {
            std::fs::write(temp.path().join(format!("f{index}.txt")), b"x").unwrap();
        }
        let root = CanonicalPath::new(temp.path()).unwrap();
        let capped = read_directory_limited(&root, 3).unwrap();
        assert_eq!(capped.entries.len(), 3);
        assert!(capped.truncated, "超过上限必须报告截断");

        let complete = read_directory_limited(&root, 5).unwrap();
        assert_eq!(complete.entries.len(), 5);
        assert!(!complete.truncated, "恰好等于上限不算截断");
    }

    /// 渲染窗口有界并跟随滚动；首尾区间不得越过真实行数。
    #[test]
    fn explorer_render_window_is_bounded_and_follows_scroll() {
        let total = 10_000;
        let top = explorer_render_window(total, 0.0, 220.0);
        assert_eq!(top.start, 0);
        assert!(top.end - top.start <= 60, "首屏只渲染视口与 overscan");

        let scrolled = explorer_render_window(total, 2_200.0, 220.0);
        assert_eq!(scrolled.start, 100 - EXPLORER_RENDER_OVERSCAN);
        assert!(scrolled.end < total);

        let last = explorer_render_window(total, 1_000_000.0, 220.0);
        assert_eq!(last.end, total, "末尾区间必须夹紧到总行数");
    }
}
