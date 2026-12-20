// Explorer 侧栏、右键菜单与粘贴冲突决定面的 GPUI 渲染。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, Context, IntoElement as _, MouseButton, ParentElement as _, Window};
use gpui_component::ActiveTheme as _;

use super::super::file_tree_row::{
    TreeRowPalette, label_area, tree_chevron, tree_icon, tree_inline_create_row, tree_label,
    tree_row,
};
use super::super::side_view::SideView;
use super::*;
use crate::app_shell::file_icons::{file_icon_path, folder_icon_path};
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
        list = list.child(explorer_inline_row(
            input,
            create_is_folder,
            create_depth,
            cx,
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
        let marker = if cyclic {
            "↻"
        } else {
            match row.kind {
                FileTreeEntryKind::LinkDirectory | FileTreeEntryKind::LinkFile => "↗",
                FileTreeEntryKind::BrokenLink => "⊘",
                FileTreeEntryKind::Directory | FileTreeEntryKind::File => "",
            }
        };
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
        let tooltip_path = path.as_path().to_string_lossy().replace('\\', "/");
        let editing_input = editing.then(|| inline_input.clone()).flatten();
        let icon_path = if row.kind == FileTreeEntryKind::BrokenLink {
            file_icon_path("")
        } else if is_directory {
            folder_icon_path(&row.name, open)
        } else {
            file_icon_path(&row.name)
        };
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
                let mut tooltip = tooltip_path.clone();
                if let Some(target) = &row.link_target {
                    tooltip.push_str(&format!("  →  {target}"));
                }
                if cyclic {
                    tooltip.push_str("  ·  ");
                    tooltip.push_str(language.text(Message::SidebarExplorerLinkCycle));
                }
                tree_label(
                    format!("explorer-label-{relative}"),
                    row.name.clone(),
                    Some(tooltip),
                )
            }
        };
        let marker_element = (!marker.is_empty()).then(|| {
            div()
                .flex_none()
                .pl(ui::px(2.0))
                .text_color(palette.muted)
                .child(marker)
                .into_any_element()
        });
        let unreadable_element = (row.kind.is_directory() && row.unreadable > 0).then(|| {
            let text = language.format(
                Message::SidebarExplorerUnreadable,
                &[("count", &row.unreadable.to_string())],
            );
            let unreadable_relative = relative.clone();
            div()
                .flex_none()
                .px_1()
                .text_xs()
                .text_color(cx.theme().warning)
                .debug_selector(move || format!("explorer-unreadable-{unreadable_relative}"))
                .child(text)
                .into_any_element()
        });
        let loading_element = (row.kind.is_directory()
            && row.directory_status.is_none()
            && runtime.tree.directory_status(&row.path) == DirectoryStatus::Loading)
            .then(|| {
                let loading_relative = relative.clone();
                div()
                    .flex_none()
                    .px_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(move || format!("explorer-loading-{loading_relative}"))
                    .child(language.text(Message::SidebarLoading))
                    .into_any_element()
            });
        let status_element = status_char.map(|label| {
            let (color, message) = match label {
                'U' => (
                    cx.theme().danger,
                    Some(Message::SidebarExplorerStatusUntracked),
                ),
                'D' => (
                    cx.theme().danger,
                    Some(Message::SidebarExplorerStatusDeleted),
                ),
                'A' => (
                    cx.theme().success,
                    Some(Message::SidebarExplorerStatusAdded),
                ),
                'M' => (
                    cx.theme().warning,
                    Some(Message::SidebarExplorerStatusModified),
                ),
                'R' => (
                    cx.theme().warning,
                    Some(Message::SidebarExplorerStatusRenamed),
                ),
                _ => (cx.theme().muted_foreground, None),
            };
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
            list = list.child(explorer_inline_row(
                input,
                create_is_folder,
                create_depth,
                cx,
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

/// 新建输入行：与树行同高，按目标目录子项层级缩进。
fn explorer_inline_row(
    input: &gpui::Entity<gpui_component::input::InputState>,
    folder: bool,
    depth: usize,
    cx: &Context<'_, SideView>,
) -> AnyElement {
    let palette = TreeRowPalette::from_theme(cx.theme());
    let icon_path = if folder {
        folder_icon_path("", false)
    } else {
        file_icon_path("")
    };
    tree_inline_create_row(
        depth,
        "explorer-inline-create",
        "explorer-inline-create",
        icon_path,
        palette,
        gpui_component::input::Input::new(input).into_any_element(),
    )
}

/// Explorer 删除确认面：目标集合、永久标记与焦点都来自 AppRoot 唯一状态。
pub(crate) fn render_explorer_delete_confirm(
    root: &AppRoot,
    window: &mut Window,
    cx: &mut Context<'_, AppRoot>,
) -> Option<AnyElement> {
    let confirm = root.explorer_delete_confirm.as_ref()?;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let danger = cx.theme().danger;
    let focus = confirm.focus_handle.clone();
    if !focus.is_focused(window) {
        window.focus(&focus, cx);
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(
                cx.listener(|root, event: &gpui::KeyDownEvent, _window, cx| {
                    if event.keystroke.key == "escape" {
                        root.explorer_delete_confirm_cancel(cx);
                    }
                }),
            )
            .bg(cx.theme().background.opacity(0.7))
            .debug_selector(|| "explorer-delete-dialog".to_owned())
            .child(
                div()
                    .absolute()
                    .top(ui::px(90.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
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
                            .child(
                                div()
                                    .text_sm()
                                    .child(language.text(Message::ExplorerConfirmDeleteTitle)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if confirm.permanent {
                                        danger
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .child(language.text(Message::ExplorerConfirmDeleteBody)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_3()
                                    .child(dialog_button(
                                        "explorer-delete-cancel",
                                        language.text(Message::ExplorerMenuCancel),
                                        cx.theme().foreground,
                                        cx.theme().accent,
                                        cx.theme().sidebar_focus_fill(),
                                        false,
                                        cx.listener(|root, _, _, cx| {
                                            root.explorer_delete_confirm_cancel(cx);
                                        }),
                                    ))
                                    .child(dialog_button(
                                        "explorer-delete-confirm",
                                        language.text(Message::ExplorerConfirm),
                                        danger,
                                        danger,
                                        cx.theme().sidebar_focus_fill(),
                                        true,
                                        cx.listener(|root, _, window, cx| {
                                            root.explorer_delete_confirm_decision(window, cx);
                                        }),
                                    )),
                            ),
                    ),
            )
            .into_any_element(),
    )
}

/// Explorer 粘贴冲突决定面；只有存在冲突预检结果时出现。
pub(crate) fn render_explorer_paste_dialog(
    root: &AppRoot,
    window: &mut gpui::Window,
    cx: &mut Context<'_, AppRoot>,
) -> Option<AnyElement> {
    let pending = root.explorer_paste.as_ref()?;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let conflicts = pending.prepared.conflicts().len().to_string();
    if !pending.focus_handle.is_focused(window) {
        window.focus(&pending.focus_handle, cx);
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&pending.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    root.explorer_paste_cancel(cx);
                    return;
                }
                let key = root
                    .explorer_paste
                    .as_mut()
                    .map(|pending| pending.action_focus.handle_key(event));
                match key {
                    Some(crate::app_shell::app_root::modal_actions::ActionKey::Moved) => {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    Some(crate::app_shell::app_root::modal_actions::ActionKey::Activate(0)) => {
                        root.explorer_paste_cancel(cx);
                    }
                    Some(crate::app_shell::app_root::modal_actions::ActionKey::Activate(1)) => {
                        root.explorer_paste_decide(
                            crate::app_shell::paste_service::PasteConflictDecision::Skip,
                            cx,
                        );
                    }
                    Some(crate::app_shell::app_root::modal_actions::ActionKey::Activate(2)) => {
                        root.explorer_paste_decide(
                            crate::app_shell::paste_service::PasteConflictDecision::Replace,
                            cx,
                        );
                    }
                    _ => {}
                }
            }))
            .bg(cx.theme().background.opacity(0.7))
            .debug_selector(|| "explorer-paste-dialog".to_owned())
            .child(
                div()
                    .absolute()
                    .top(ui::px(90.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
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
                            .child(
                                div()
                                    .text_sm()
                                    .child(language.text(Message::ExplorerPasteConflictTitle)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(Message::ExplorerPasteConflictBody)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(conflicts),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_3()
                                    .child(dialog_button(
                                        "explorer-paste-cancel",
                                        language.text(Message::ExplorerPasteCancel),
                                        cx.theme().foreground,
                                        cx.theme().accent,
                                        cx.theme().sidebar_focus_fill(),
                                        pending.action_focus.index() == 0,
                                        cx.listener(|root, _, _, cx| {
                                            root.explorer_paste_cancel(cx);
                                        }),
                                    ))
                                    .child(dialog_button(
                                        "explorer-paste-skip",
                                        language.text(Message::ExplorerPasteSkip),
                                        cx.theme().accent,
                                        cx.theme().accent,
                                        cx.theme().sidebar_focus_fill(),
                                        pending.action_focus.index() == 1,
                                        cx.listener(|root, _, _, cx| {
                                            root.explorer_paste_decide(
                                                crate::app_shell::paste_service::PasteConflictDecision::Skip,
                                                cx,
                                            );
                                        }),
                                    ))
                                    .child(dialog_button(
                                        "explorer-paste-replace",
                                        language.text(Message::ExplorerPasteReplace),
                                        cx.theme().danger,
                                        cx.theme().accent,
                                        cx.theme().sidebar_focus_fill(),
                                        pending.action_focus.index() == 2,
                                        cx.listener(|root, _, _, cx| {
                                            root.explorer_paste_decide(
                                                crate::app_shell::paste_service::PasteConflictDecision::Replace,
                                                cx,
                                            );
                                        }),
                                    )),
                            ),
                    ),
            )
            .into_any_element(),
    )
}

fn dialog_button(
    debug_id: &'static str,
    label: &'static str,
    color: gpui::Hsla,
    highlight: gpui::Hsla,
    focus_bg: gpui::Hsla,
    focused: bool,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(debug_id)
        .debug_selector(move || debug_id.to_owned())
        .px_1()
        .text_xs()
        .cursor_pointer()
        .text_color(if focused { highlight } else { color })
        .when(focused, |element| element.bg(focus_bg))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod explorer_status_tests {
    use super::*;
    use std::str::FromStr as _;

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

    /// 根切换推进代次并丢弃旧合并位；在途回执只结算当前代次。
    #[test]
    fn explorer_runtime_advances_generation_and_defers_status() {
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let root = CanonicalPath::new("C:/work/a").unwrap();
        let mut runtime = ExplorerRuntime::new(project, root.clone(), None);
        let first = runtime.generation;
        runtime.defer_status();
        assert!(runtime.take_deferred_status());

        runtime.reset(project, root, None);

        assert!(runtime.generation > first, "根切换必须推进代次");
        assert!(!runtime.take_deferred_status(), "新根不得继承旧合并位");
    }
}
