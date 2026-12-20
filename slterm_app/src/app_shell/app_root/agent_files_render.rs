//! Agent 文件树渲染：根行、可见行、「未发现」组与重扫按钮。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::Input;
use slterm_sidebar::{DirectoryStatus, FileTreeEntryKind};

use super::agent_files::AgentFilesInputKind;
use super::file_tree_row::{
    TREE_ROW_HEIGHT_PX, TreeRowPalette, indent_guide, label_area, row_content_left, tree_chevron,
    tree_icon, tree_inline_create_row, tree_label, tree_logo_slot, tree_row,
};
use super::side_view::SideView;
use crate::app_shell::file_icons::{file_icon_path, folder_icon_path};
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

/// Agent 品牌 Logo：登记资产优先，缺失或自定义根回退通用机器人图标。
pub(super) fn agent_logo(path: Option<&'static str>, color: gpui::Hsla) -> gpui::AnyElement {
    if let Some(path) = path {
        return gpui::svg()
            .path(path)
            .size(ui::px(16.0))
            .text_color(color)
            .into_any_element();
    }
    gpui_component::Icon::new(gpui_component::IconName::Bot)
        .size(ui::px(16.0))
        .text_color(color)
        .into_any_element()
}

/// 渲染：根标题行 + 展开根的可见行，共享一个滚动区。
/// 行元素 id 由根索引与根内行索引唯一组合，禁止进位编码碰撞。
pub(super) fn agent_files_row_id_key(root_index: usize, row_index: usize) -> String {
    format!("agent-files-row-{root_index}-{row_index}")
}

pub(super) fn render_agent_files(
    view: &mut SideView,
    window: &mut gpui::Window,
    cx: &mut Context<'_, SideView>,
) -> gpui::AnyElement {
    let Some(runtime) = &view.agent_files else {
        return div().size_full().into_any_element();
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    // 行内输入每帧确保持有焦点；焦点丢失由订阅收合草稿。
    if let Some(input) = runtime.inline_input.as_ref() {
        let handle = input.input.read(cx).focus_handle(cx);
        if !handle.is_focused(window) {
            window.focus(&handle, cx);
        }
    }
    let scroll_handle = runtime.scroll_handle.clone();
    let filter_input = runtime.filter_input.clone();
    let missing_entries = runtime.missing_roots().cloned().collect::<Vec<_>>();
    let missing_visible = runtime.missing_group_visible();
    let missing_expanded = runtime.missing_group_expanded_for_render();
    let roots_error = runtime.roots_error.is_some();
    let scan_failed = runtime.scan_failed;
    let scanning = runtime.scanning;
    let filter_active = !runtime.filter.trim().is_empty();
    let roots = runtime
        .roots
        .iter()
        .enumerate()
        .filter(|(index, root)| {
            runtime.matches_root(root) && runtime.root_owns_path(*index, &root.path)
        })
        .map(|(root_index, root)| {
            let all_rows = root.tree.visible_rows();
            let top_level = |row: &&slterm_sidebar::FileTreeRow| {
                row.path.as_path().parent() == Some(root.path.as_path())
            };
            let raw_top_level = all_rows.iter().filter(top_level).count();
            let hidden_top_level = all_rows
                .iter()
                .filter(top_level)
                .filter(|row| !root.visibility.allows_entry(&row.name))
                .count();
            (
                root.root_id,
                root.display_name.clone(),
                root.path.clone(),
                root.expanded,
                hidden_top_level,
                raw_top_level,
                all_rows
                    .into_iter()
                    .filter(|row| {
                        root.path_visible(&row.path)
                            && runtime.root_owns_path(root_index, &row.path)
                    })
                    .map(|row| {
                        let expanded = root.tree.is_expanded(&row.path);
                        // 展开目录的在途读取：行内占位，不留无说明空白。
                        let loading = expanded
                            && row.kind.is_directory()
                            && root.tree.directory_status(&row.path) == DirectoryStatus::Loading;
                        (row, expanded, loading)
                    })
                    .collect::<Vec<_>>(),
                root.tree.directory_status(&root.path),
                runtime.root_has_error(root.root_id),
            )
        })
        .collect::<Vec<_>>();
    let selected = runtime.selected.clone();
    let multi_selection = runtime.multi_selection.clone();
    let multi_active = super::file_tree_actions::is_multi_selection(&multi_selection);
    let inline_input = runtime
        .inline_input
        .as_ref()
        .map(|input| input.input.clone());
    let inline_rename = runtime
        .inline_input
        .as_ref()
        .filter(|input| input.kind == AgentFilesInputKind::Rename)
        .and_then(|input| input.target.clone());
    let inline_create = runtime
        .inline_input
        .as_ref()
        .filter(|input| input.kind != AgentFilesInputKind::Rename)
        .map(|input| {
            (
                input.root_id,
                input.directory.clone(),
                input.kind == AgentFilesInputKind::NewFolder,
            )
        });
    let has_error = runtime.has_error();
    let notice = runtime.notice;
    let palette = TreeRowPalette::from_theme(cx.theme());
    let danger_color = cx.theme().danger;

    let mut panel = div()
        .id("agent-files-panel")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .debug_selector(|| "agent-files-panel".to_owned());

    // 树内搜索只过滤根名；显示过滤配置归设置中心，二者都不是授权边界。
    if let Some(input) = filter_input {
        panel = panel.child(
            div()
                .h(ui::px(super::sidebar_ui::SIDEBAR_HEADER_HEIGHT))
                .px(ui::px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                .flex()
                .items_center()
                .debug_selector(|| "agent-files-filter".to_owned())
                .child(Input::new(&input)),
        );
    }

    if runtime.truncated() {
        panel = panel.child(
            div()
                .px_2()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-files-truncated".to_owned())
                .child(language.text(Message::SidebarAgentTruncated)),
        );
    }

    if let Some(message) = notice {
        let root = view.root_handle.clone();
        panel = panel.child(
            div()
                .px_2()
                .text_xs()
                .text_color(cx.theme().danger)
                .debug_selector(|| "agent-files-notice".to_owned())
                .flex()
                .items_center()
                .gap_2()
                .child(language.text(message))
                .child(
                    div()
                        .id("agent-files-notice-dismiss")
                        .debug_selector(|| "agent-files-notice-dismiss".to_owned())
                        .cursor_pointer()
                        .text_color(cx.theme().muted_foreground)
                        .child("×")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                let _ = &root;
                                if let Some(runtime) = &mut view.agent_files {
                                    runtime.set_notice(None);
                                }
                                cx.notify();
                            }),
                        ),
                ),
        );
    }

    if roots_error {
        panel = panel.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().danger)
                .debug_selector(|| "agent-files-roots-error".to_owned())
                .child(language.text(Message::SidebarAgentRootsLoadFailed)),
        );
    }

    if scan_failed {
        panel = panel.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().danger)
                .debug_selector(|| "agent-files-rescan-failed".to_owned())
                .child(language.text(Message::SidebarAgentRescanFailed)),
        );
    }

    let mut list = div()
        .id("agent-files-list")
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .debug_selector(|| "agent-files-list".to_owned())
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                view.agent_files_open_blank_menu(event.position, window, cx);
            }),
        )
        .text_sm();

    if has_error {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-files-error".to_owned())
                .child(language.text(Message::SidebarAgentOpFailed)),
        );
    }

    let roots_empty = roots.is_empty() && !missing_visible;
    if roots_empty && scanning {
        // 首次扫描/导入尚未完成：显示加载占位，不冒充空根集合。
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-files-loading".to_owned())
                .child(language.text(Message::SidebarLoading)),
        );
    } else if roots_empty && filter_active {
        list = list.child(
            super::sidebar_ui::empty_state_container(cx)
                .id("agent-files-filter-empty")
                .debug_selector(|| "agent-files-filter-empty".to_owned())
                .child(super::sidebar_ui::empty_state_icon_element(
                    slterm_workspace::SideViewId::AgentFiles,
                    cx,
                ))
                .child(language.text(Message::SidebarAgentFilterEmpty))
                .child(
                    div()
                        .id("agent-files-filter-clear")
                        .debug_selector(|| "agent-files-filter-clear".to_owned())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_color(cx.theme().foreground)
                        .aria_label(language.text(Message::SidebarAgentFilterClear))
                        .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.agent_files_clear_filter(window, cx);
                            }),
                        )
                        .child(language.text(Message::SidebarAgentFilterClear)),
                ),
        );
    } else if roots_empty {
        list = list.child(
            div()
                .debug_selector(|| "agent-files-empty".to_owned())
                .child(super::sidebar_ui::empty_state(
                    slterm_workspace::SideViewId::AgentFiles,
                    Message::SidebarAgentEmpty,
                    None,
                    cx,
                )),
        );
    } else if roots.is_empty() && missing_visible && !filter_active {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-files-no-readable-roots".to_owned())
                .child(language.text(Message::SidebarAgentNoReadableRoots)),
        );
    }
    for (
        root_index,
        (
            root_id,
            display_name,
            root_path,
            expanded,
            hidden,
            raw_top_level,
            rows,
            status,
            root_failed,
        ),
    ) in roots.into_iter().enumerate()
    {
        let hidden_label = (hidden > 0).then(|| {
            let count = hidden.to_string();
            language.format(Message::SidebarAgentHiddenCount, &[("count", &count)])
        });
        let logo = crate::app_shell::assets::builtin_agent_kind(root_id)
            .and_then(crate::app_shell::assets::agent_logo_path);
        let root_menu_path = root_path.clone();
        let root_guide = format!("agent-files-guide-root-{root_index}");
        let root_chevron = tree_chevron(
            true,
            expanded,
            palette.muted,
            format!("agent-files-chevron-root-{root_index}"),
        );
        let root_icon = tree_logo_slot(
            agent_logo(logo, palette.text),
            format!("agent-files-icon-root-{root_index}"),
        );
        let root_label = tree_label(
            format!("agent-files-root-label-{root_index}"),
            display_name.clone(),
            Some(display_name.clone()),
        );
        let hidden_label = hidden_label.map(|label| {
            div()
                .flex_none()
                .pl(ui::px(8.0))
                .text_xs()
                .text_color(palette.muted)
                .child(label)
                .into_any_element()
        });
        let root_error_label =
            root_failed.then(|| language.text(Message::SidebarAgentOpFailed).to_owned());
        let root_row = tree_row(
            0,
            false,
            false,
            false,
            &root_guide,
            palette,
            move |content| {
                let mut content = content
                    .child(root_chevron)
                    .child(root_icon)
                    .child(root_label);
                if let Some(label) = hidden_label {
                    content = content.child(label);
                }
                if let Some(label) = root_error_label.clone() {
                    content = content.child(
                        div()
                            .flex_none()
                            .pl(ui::px(4.0))
                            .text_xs()
                            .text_color(danger_color)
                            .debug_selector(move || format!("agent-files-root-error-{root_index}"))
                            .child(label),
                    );
                }
                content
            },
        )
        .id(("agent-files-root", root_index))
        .debug_selector(move || format!("agent-files-root-{root_index}"))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, _, cx| {
                view.agent_files_toggle_root(root_id, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                view.agent_files_open_menu(
                    root_id,
                    root_menu_path.clone(),
                    FileTreeEntryKind::Directory,
                    event.position,
                    window,
                    cx,
                );
            }),
        );
        list = list.child(root_row);
        if !expanded {
            continue;
        }
        if let Some(input) = inline_input.as_ref()
            && let Some((create_root, directory, folder)) = inline_create.as_ref()
            && *create_root == root_id
            && *directory == root_path
        {
            list = list.child(agent_files_inline_row(input, *folder, 1, cx));
        }
        if rows.is_empty() && scanning {
            // 根扫描中显示行内占位，不留无说明空白，也不冒充空目录。
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(move || format!("agent-files-loading-{root_index}"))
                    .child(language.text(Message::SidebarLoading)),
            );
            continue;
        }
        let visible_empty = rows.is_empty() && matches!(status, DirectoryStatus::Loaded);
        if visible_empty {
            // 真实空目录不显示过滤文案；只有被过滤掉全部条目时才披露。
            if raw_top_level > 0 {
                list = list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .debug_selector(move || format!("agent-files-filter-empty-{root_index}"))
                        .child(language.text(Message::SidebarAgentFilterEmpty)),
                );
            }
            continue;
        }
        for (row_index, (row, is_expanded, row_loading)) in rows.into_iter().enumerate() {
            let path = row.path.clone();
            let left_path = path.clone();
            let right_path = path.clone();
            let create_path = path.clone();
            let path_for_editing = path.clone();
            let is_selected = selected.as_ref() == Some(&row.path);
            let in_multi =
                multi_active && super::file_tree_actions::row_is_multi(&multi_selection, &row.path);
            let kind = row.kind;
            let is_directory = kind.is_directory();
            let cyclic = row.directory_status == Some(DirectoryStatus::Cycle);
            let marker = if cyclic {
                "↻"
            } else {
                match kind {
                    FileTreeEntryKind::LinkDirectory | FileTreeEntryKind::LinkFile => "↗",
                    FileTreeEntryKind::BrokenLink => "⊘",
                    FileTreeEntryKind::Directory | FileTreeEntryKind::File => "",
                }
            };
            let mut tooltip = path.as_path().to_string_lossy().replace('\\', "/");
            if let Some(target) = &row.link_target {
                tooltip.push_str(&format!("  →  {target}"));
            }
            if cyclic {
                tooltip.push_str("  ·  ");
                tooltip.push_str(language.text(Message::SidebarExplorerLinkCycle));
            }
            let unreadable = (is_directory && row.unreadable > 0).then(|| {
                language.format(
                    Message::SidebarExplorerUnreadable,
                    &[("count", &row.unreadable.to_string())],
                )
            });
            let row_loading_text = row_loading.then(|| language.text(Message::SidebarLoading));
            let row_depth = row.depth + 1;
            let guide_base = format!("agent-files-guide-{root_index}-{row_index}");
            let arrow_selector = format!(
                "agent-files-arrow-{root_index}-{row_index}-{}",
                if is_expanded { "expanded" } else { "collapsed" }
            );
            let chevron = div()
                .flex_none()
                .flex()
                .items_center()
                .h_full()
                .debug_selector(move || arrow_selector.clone())
                .child(tree_chevron(
                    is_directory,
                    is_expanded,
                    palette.muted,
                    format!("agent-files-chevron-{root_index}-{row_index}"),
                ))
                .into_any_element();
            let icon_path = if kind == FileTreeEntryKind::BrokenLink {
                file_icon_path("")
            } else if is_directory {
                folder_icon_path(&row.name, is_expanded)
            } else {
                file_icon_path(&row.name)
            };
            let icon = tree_icon(
                icon_path,
                format!("agent-files-icon-{root_index}-{row_index}"),
            );
            let editing_input = (inline_rename.as_ref() == Some(&path_for_editing))
                .then(|| inline_input.clone())
                .flatten();
            let label_element = match editing_input {
                Some(input) => label_area()
                    .debug_selector(|| "agent-files-menu-input".to_owned())
                    .child(Input::new(&input))
                    .into_any_element(),
                None => tree_label(
                    format!("agent-files-label-{root_index}-{row_index}"),
                    row.name.clone(),
                    Some(tooltip),
                ),
            };
            let marker_element = (!marker.is_empty()).then(|| {
                div()
                    .flex_none()
                    .pl(ui::px(2.0))
                    .text_color(palette.muted)
                    .child(marker)
                    .into_any_element()
            });
            let unreadable_element = unreadable.map(|text| {
                div()
                    .flex_none()
                    .px_1()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(text)
                    .into_any_element()
            });
            let loading_element = row_loading_text.map(|text| {
                div()
                    .flex_none()
                    .px_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(move || format!("agent-files-loading-{root_index}-{row_index}"))
                    .child(text)
                    .into_any_element()
            });
            let row_name = row.name.clone();
            let row_element = tree_row(
                row_depth,
                is_selected,
                in_multi,
                false,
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
                    content
                },
            )
            .id(gpui::ElementId::Name(
                agent_files_row_id_key(root_index, row_index).into(),
            ))
            .debug_selector(move || format!("agent-files-row-{root_index}-{row_index}-{row_name}"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    if event.modifiers.control || event.modifiers.platform {
                        view.agent_files_toggle_multi(&left_path, cx);
                    } else if event.click_count >= 2 {
                        view.agent_files_double_click_at(&left_path, window, cx);
                    } else {
                        view.agent_files_activate_path(&left_path, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.agent_files_open_menu(
                        root_id,
                        right_path.clone(),
                        kind,
                        event.position,
                        window,
                        cx,
                    );
                }),
            );
            list = list.child(row_element);
            if let Some(input) = inline_input.as_ref()
                && let Some((create_root, directory, folder)) = inline_create.as_ref()
                && *create_root == root_id
                && *directory == create_path
            {
                list = list.child(agent_files_inline_row(input, *folder, row_depth + 1, cx));
            }
        }
    }

    if missing_visible {
        let count = missing_entries.len().to_string();
        let expanded = missing_expanded;
        let missing_chevron = tree_chevron(
            true,
            expanded,
            palette.muted,
            "agent-files-chevron-missing-group".to_owned(),
        );
        let missing_icon = tree_logo_slot(
            agent_logo(None, palette.muted),
            "agent-files-icon-missing-group".to_owned(),
        );
        let group_name = language.text(Message::SidebarAgentMissingGroup).to_owned();
        let missing_label = tree_label(
            "agent-files-missing-group-label".to_owned(),
            group_name.clone(),
            Some(group_name),
        );
        let group_row = tree_row(
            0,
            false,
            false,
            false,
            "agent-files-missing-guide",
            palette,
            move |content| {
                content
                    .child(missing_chevron)
                    .child(missing_icon)
                    .child(missing_label)
                    .child(
                        div()
                            .flex_none()
                            .pl(ui::px(8.0))
                            .text_xs()
                            .text_color(palette.muted)
                            .child(count),
                    )
            },
        )
        .id("agent-files-missing-group")
        .debug_selector(|| "agent-files-missing-group".to_owned())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, _, cx| {
                view.agent_files_toggle_missing(cx);
            }),
        );
        list = list.child(group_row);
        if expanded {
            for (index, missing) in missing_entries.iter().enumerate() {
                let name = if missing.display_name.is_empty() {
                    language
                        .text(Message::SidebarAgentMissingUnresolved)
                        .to_owned()
                } else {
                    missing.display_name.clone()
                };
                let selector_name = name.clone();
                let logo = if missing.custom {
                    None
                } else {
                    crate::app_shell::assets::agent_logo_for_display_name(&missing.display_name)
                };
                let guide_selector = format!("agent-files-missing-guide-{index}-0");
                let mut row = div()
                    .id(("agent-files-missing-row", index))
                    .relative()
                    .h(ui::px(TREE_ROW_HEIGHT_PX))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(palette.muted)
                    .debug_selector(move || {
                        format!("agent-files-missing-row-{index}-{selector_name}")
                    })
                    .child(indent_guide(0, palette.guide, guide_selector))
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .flex_grow(1.0)
                            .min_w_0()
                            .pl(ui::px(row_content_left(1)))
                            .child(tree_chevron(
                                false,
                                false,
                                palette.muted,
                                format!("agent-files-chevron-missing-{index}"),
                            ))
                            .child(tree_logo_slot(
                                agent_logo(logo, palette.muted),
                                format!("agent-files-icon-missing-{index}"),
                            ))
                            .child(tree_label(
                                format!("agent-files-missing-label-{index}"),
                                name,
                                None,
                            )),
                    );
                if let Some(path) = &missing.expected_path {
                    let tooltip = path.clone();
                    row = row.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    });
                }
                if missing.custom {
                    row = row.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(language.text(Message::SidebarAgentMissingCustom)),
                    );
                }
                list = list.child(row);
            }
        }
    }

    let mut rescan = div()
        .id("agent-files-rescan")
        .h(ui::px(28.0))
        .px_2()
        .flex()
        .items_center()
        .justify_center()
        .border_t_1()
        .border_color(cx.theme().border)
        .text_xs()
        .debug_selector(|| "agent-files-rescan".to_owned());
    if scanning {
        rescan = rescan
            .text_color(cx.theme().muted_foreground)
            .child(language.text(Message::SidebarAgentRescanning));
    } else {
        rescan = rescan
            .cursor_pointer()
            .text_color(cx.theme().accent)
            .child(language.text(Message::SidebarAgentRescan))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.agent_files_rescan(cx);
                }),
            );
    }

    let panel = panel.child(list).child(rescan);
    panel.into_any_element()
}

/// 行内新建输入行：与树行同高，按目标目录子项层级缩进。
fn agent_files_inline_row(
    input: &gpui::Entity<gpui_component::input::InputState>,
    folder: bool,
    depth: usize,
    cx: &Context<'_, SideView>,
) -> gpui::AnyElement {
    let palette = TreeRowPalette::from_theme(cx.theme());
    let icon_path = if folder {
        folder_icon_path("", false)
    } else {
        file_icon_path("")
    };
    tree_inline_create_row(
        depth,
        "agent-files-inline",
        "agent-files-menu-input",
        icon_path,
        palette,
        Input::new(input).into_any_element(),
    )
}

/// Agent 文件删除确认面：逐项列出根名、名称、目录与目录回收站提示。
pub(crate) fn render_agent_files_delete_confirm(
    root: &super::AppRoot,
    window: &mut gpui::Window,
    cx: &mut Context<'_, super::AppRoot>,
) -> Option<gpui::AnyElement> {
    let confirm = root.agent_files_delete_confirm.as_ref()?;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let danger = cx.theme().danger;
    let focus = confirm.focus_handle.clone();
    if !focus.is_focused(window) {
        window.focus(&focus, cx);
    }
    let count = confirm.targets.len().to_string();
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|root, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.key == "escape" {
                    root.agent_files_delete_confirm_cancel(cx);
                }
            }))
            .bg(cx.theme().background.opacity(0.7))
            .debug_selector(|| "agent-files-delete-dialog".to_owned())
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
                                    .child(language.text(Message::SidebarAgentConfirmDeleteTitle)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(Message::SidebarAgentConfirmDeleteBody)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(count),
                            )
                            .children(confirm.targets.iter().enumerate().map(|(index, target)| {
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
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .debug_selector(move || {
                                                format!("agent-files-menu-delete-target-{index}")
                                            })
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!("{} · {}", target.root_name, label)),
                                    )
                                    .when(target.is_dir, |element| {
                                        element.child(
                                            div()
                                                .debug_selector(move || {
                                                    format!("agent-files-menu-delete-dir-{index}")
                                                })
                                                .text_xs()
                                                .text_color(danger)
                                                .child(language.text(
                                                    Message::SidebarAgentConfirmDeleteDirectory,
                                                )),
                                        )
                                    })
                            }))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_3()
                                    .child(
                                        div()
                                            .id("agent-files-menu-cancel")
                                            .debug_selector(|| "agent-files-menu-cancel".to_owned())
                                            .text_xs()
                                            .cursor_pointer()
                                            .text_color(cx.theme().foreground)
                                            .child(language.text(Message::SidebarAgentCancel))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|root, _, _, cx| {
                                                    root.agent_files_delete_confirm_cancel(cx);
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("agent-files-menu-confirm")
                                            .debug_selector(|| {
                                                "agent-files-menu-confirm".to_owned()
                                            })
                                            .text_xs()
                                            .cursor_pointer()
                                            .text_color(danger)
                                            .child(language.text(Message::SidebarAgentConfirm))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|root, _, window, cx| {
                                                    root.agent_files_delete_confirm_decision(
                                                        window, cx,
                                                    );
                                                }),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element(),
    )
}
