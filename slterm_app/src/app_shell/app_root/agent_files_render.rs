//! Agent 文件树渲染：根行、可见行、「未发现」组与重扫按钮。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, anchored, deferred, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::Input;
use slterm_path::CanonicalPath;
use slterm_settings::AgentRootCapabilities;
use slterm_sidebar::{DirectoryStatus, FileTreeEntryKind};

use super::agent_files::{AgentFilesInputKind, AgentFilesMenu};
use super::side_view::SideView;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

/// Agent 品牌 Logo：登记资产优先，缺失或自定义根回退通用机器人图标。
fn agent_logo(path: Option<&'static str>, color: gpui::Hsla) -> gpui::AnyElement {
    if let Some(path) = path {
        return gpui::svg()
            .path(path)
            .size(ui::px(14.0))
            .text_color(color)
            .into_any_element();
    }
    gpui_component::Icon::new(gpui_component::IconName::Bot)
        .size(ui::px(14.0))
        .text_color(color)
        .into_any_element()
}

/// 渲染：根标题行 + 展开根的可见行，共享一个滚动区。
pub(super) fn render_agent_files(
    view: &mut SideView,
    window: &mut gpui::Window,
    cx: &mut Context<'_, SideView>,
) -> gpui::AnyElement {
    let Some(runtime) = &view.agent_files else {
        return div().size_full().into_any_element();
    };
    let language = cx.global::<crate::app_shell::config::Settings>().language;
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
        .filter(|root| runtime.matches_root(root))
        .map(|root| {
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
                root.expanded,
                hidden_top_level,
                raw_top_level,
                all_rows
                    .into_iter()
                    .filter(|row| root.path_visible(&row.path))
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
            )
        })
        .collect::<Vec<_>>();
    let selected = runtime.selected.clone();
    let multi_selection = runtime.multi_selection.clone();
    let has_error = runtime.error.is_some();
    let notice = runtime.notice;
    let clipboard_available = view
        .root_handle
        .as_ref()
        .and_then(|root| root.upgrade())
        .is_some_and(|root| root.read(cx).file_clipboard.is_some());
    let busy = view
        .root_handle
        .as_ref()
        .and_then(|root| root.upgrade())
        .is_some_and(|root| root.read(cx).file_operations_busy());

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

    if runtime.truncated {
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

    if runtime.menu.is_some() {
        // 右键默认焦点可能落回行元素；菜单每帧确保自己持有键盘焦点。
        if let Some(handle) = &runtime.menu_focus
            && !handle.is_focused(window)
        {
            window.focus(handle, cx);
        }
        let mut menu_panel = div()
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .border_1()
            .border_color(cx.theme().border)
            .debug_selector(|| "agent-files-menu".to_owned())
            // 菜单内点击不冒泡到侧栏根，避免按钮刚打开输入态就被关闭。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        match runtime.menu.as_ref() {
            Some(AgentFilesMenu::Actions {
                root_id,
                path,
                kind,
            }) => {
                let root_id = *root_id;
                let path = path.clone();
                let kind = *kind;
                let capabilities = runtime
                    .root_for_id(root_id)
                    .map(|root| root.capabilities)
                    .unwrap_or(AgentRootCapabilities::READ_ONLY);
                let name = path
                    .as_path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.as_path().to_string_lossy().into_owned());
                menu_panel = menu_panel.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().foreground)
                        .child(name),
                );
                if busy {
                    menu_panel = menu_panel.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .debug_selector(|| "agent-files-menu-busy".to_owned())
                            .child(language.text(Message::SidebarFileOperationBusy)),
                    );
                }
                let mut actions = div().flex().flex_wrap().gap_2();
                let button = |id: &'static str, label: Message| {
                    div()
                        .id(gpui::ElementId::Name(id.into()))
                        .debug_selector(move || id.to_owned())
                        .px_1()
                        .text_xs()
                        .cursor_pointer()
                        .text_color(cx.theme().accent)
                        .child(language.text(label))
                };
                if matches!(kind, FileTreeEntryKind::File | FileTreeEntryKind::LinkFile) {
                    let open_path = path.clone();
                    actions = actions.child(
                        button("agent-files-menu-open", Message::SidebarAgentMenuOpen)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    view.agent_files_open_at(&open_path, window, cx);
                                    view.agent_files_close_menu(cx);
                                }),
                            ),
                    );
                }
                let terminal_allowed = capabilities.allows_terminal();
                let terminal_cwd = if kind.is_broken() {
                    None
                } else if kind.is_directory() {
                    Some(path.clone())
                } else {
                    path.as_path()
                        .parent()
                        .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
                };
                if let Some(cwd) = terminal_cwd {
                    let mut item = button(
                        "agent-files-menu-open-terminal",
                        Message::SidebarAgentMenuOpenTerminal,
                    );
                    if terminal_allowed {
                        item = item.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, window, cx| {
                                view.agent_files_open_terminal(root_id, cwd.clone(), window, cx);
                            }),
                        );
                    } else {
                        item = item.text_color(cx.theme().muted_foreground);
                    }
                    actions = actions.child(item);
                }
                let write_allowed = capabilities.allows_write();
                if kind.is_directory() {
                    for (input_kind, id, label) in [
                        (
                            AgentFilesInputKind::NewFile,
                            "agent-files-menu-new-file",
                            Message::SidebarAgentMenuNewFile,
                        ),
                        (
                            AgentFilesInputKind::NewFolder,
                            "agent-files-menu-new-folder",
                            Message::SidebarAgentMenuNewFolder,
                        ),
                    ] {
                        let mut item = button(id, label);
                        if write_allowed && !busy {
                            let directory = path.clone();
                            item = item.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    view.agent_files_begin_input(
                                        input_kind,
                                        root_id,
                                        directory.clone(),
                                        None,
                                        window,
                                        cx,
                                    );
                                }),
                            );
                        } else {
                            item = item.text_color(cx.theme().muted_foreground);
                        }
                        actions = actions.child(item);
                    }
                }
                let mut rename = button("agent-files-menu-rename", Message::SidebarAgentMenuRename);
                if write_allowed && !busy {
                    let target = path.clone();
                    rename = rename.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            view.agent_files_begin_input(
                                AgentFilesInputKind::Rename,
                                root_id,
                                target
                                    .as_path()
                                    .parent()
                                    .and_then(|parent| {
                                        CanonicalPath::new(parent.to_path_buf()).ok()
                                    })
                                    .unwrap_or_else(|| target.clone()),
                                Some(target.clone()),
                                window,
                                cx,
                            );
                        }),
                    );
                } else {
                    rename = rename.text_color(cx.theme().muted_foreground);
                }
                actions = actions.child(rename);
                let create_targets = runtime.action_targets(&path);
                let delete_targets = create_targets.clone();
                let mut delete_item =
                    button("agent-files-menu-delete", Message::SidebarAgentMenuDelete);
                if write_allowed && !busy {
                    delete_item = delete_item.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            view.agent_files_confirm_delete(delete_targets.clone(), cx);
                        }),
                    );
                } else {
                    delete_item = delete_item.text_color(cx.theme().muted_foreground);
                }
                actions = actions.child(delete_item);
                // 复制/剪切属于剪贴板，只要求源可读。
                for (id, label, cut) in [
                    (
                        "agent-files-menu-copy",
                        Message::SidebarAgentMenuCopy,
                        false,
                    ),
                    ("agent-files-menu-cut", Message::SidebarAgentMenuCut, true),
                ] {
                    let targets = create_targets.clone();
                    let mut item = button(id, label);
                    if busy {
                        item = item.text_color(cx.theme().muted_foreground);
                    } else {
                        item = item.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _, _, cx| {
                                view.agent_files_copy_targets(targets.clone(), cut, cx);
                            }),
                        );
                    }
                    actions = actions.child(item);
                }
                if clipboard_available {
                    let paste_dir = if kind.is_directory() {
                        Some(path.clone())
                    } else {
                        path.as_path()
                            .parent()
                            .and_then(|parent| CanonicalPath::new(parent.to_path_buf()).ok())
                    };
                    if let Some(directory) = paste_dir {
                        let mut paste =
                            button("agent-files-menu-paste", Message::SidebarAgentMenuPaste);
                        if write_allowed && !busy {
                            paste = paste.on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    view.agent_files_paste(root_id, directory.clone(), window, cx);
                                }),
                            );
                        } else {
                            paste = paste.text_color(cx.theme().muted_foreground);
                        }
                        actions = actions.child(paste);
                    }
                }
                let copy_paths = path.clone();
                actions = actions.child(
                    button(
                        "agent-files-menu-copy-path",
                        Message::SidebarAgentMenuCopyPath,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            view.agent_files_copy_path(&copy_paths, cx);
                            view.agent_files_close_menu(cx);
                        }),
                    ),
                );
                menu_panel = menu_panel.child(actions);
                if !write_allowed {
                    menu_panel = menu_panel.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .debug_selector(|| "agent-files-menu-write-denied".to_owned())
                            .child(language.text(Message::SidebarAgentMenuWriteDenied)),
                    );
                }
                if !terminal_allowed {
                    menu_panel = menu_panel.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .debug_selector(|| "agent-files-menu-terminal-denied".to_owned())
                            .child(language.text(Message::SidebarAgentMenuTerminalDenied)),
                    );
                }
            }
            Some(AgentFilesMenu::Input(input)) => {
                let title = match input.kind {
                    AgentFilesInputKind::NewFile => Message::SidebarAgentMenuNewFile,
                    AgentFilesInputKind::NewFolder => Message::SidebarAgentMenuNewFolder,
                    AgentFilesInputKind::Rename => Message::SidebarAgentMenuRename,
                };
                let input_entity = input.input.clone();
                menu_panel = menu_panel
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child(language.text(title)),
                    )
                    .child(
                        div()
                            .w(ui::px(220.0))
                            .debug_selector(|| "agent-files-menu-input".to_owned())
                            .child(Input::new(&input_entity)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .id("agent-files-menu-save")
                                    .debug_selector(|| "agent-files-menu-save".to_owned())
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(cx.theme().accent)
                                    .child(language.text(Message::SidebarAgentConfirm))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |view, _, window, cx| {
                                            view.agent_files_commit_input(window, cx);
                                        }),
                                    ),
                            )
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
                                        cx.listener(move |view, _, _, cx| {
                                            view.agent_files_close_menu(cx);
                                        }),
                                    ),
                            ),
                    );
            }
            Some(AgentFilesMenu::ConfirmDelete { targets }) => {
                let count = targets.len().to_string();
                menu_panel = menu_panel
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().foreground)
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
                    .children(targets.iter().enumerate().map(|(index, target)| {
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
                                        .text_color(cx.theme().danger)
                                        .child(
                                            language
                                                .text(Message::SidebarAgentConfirmDeleteDirectory),
                                        ),
                                )
                            })
                    }))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .id("agent-files-menu-confirm")
                                    .debug_selector(|| "agent-files-menu-confirm".to_owned())
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(cx.theme().danger)
                                    .child(language.text(Message::SidebarAgentConfirm))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |view, _, window, cx| {
                                            view.agent_files_commit_delete(window, cx);
                                        }),
                                    ),
                            )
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
                                        cx.listener(move |view, _, _, cx| {
                                            view.agent_files_close_menu(cx);
                                        }),
                                    ),
                            ),
                    );
            }
            None => {}
        }
        // 菜单锚定右键位置并提升到窗口层；不再插入列表前的侧栏顶部。
        let anchor = runtime
            .menu_position
            .unwrap_or_else(|| gpui::point(ui::px(8.0), ui::px(22.0)));
        let focus_handle = runtime.menu_focus.clone();
        panel = panel.child(
            deferred(
                anchored()
                    .snap_to_window_with_margin(ui::px(8.0))
                    .position(anchor)
                    .child(menu_panel.when_some(focus_handle, |element, handle| {
                        element.track_focus(&handle).on_key_down(cx.listener(
                            |view, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "escape" {
                                    view.agent_files_close_menu(cx);
                                }
                            },
                        ))
                    })),
            )
            .with_priority(1),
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

    let empty_message = if !roots.is_empty() || missing_visible {
        None
    } else if filter_active {
        Some(Message::SidebarAgentFilterEmpty)
    } else {
        Some(Message::SidebarAgentEmpty)
    };
    if let Some(message) = empty_message {
        list = list.child(
            div()
                .debug_selector(|| "agent-files-empty".to_owned())
                .child(super::sidebar_ui::empty_state(
                    slterm_workspace::SideViewId::AgentFiles,
                    message,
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
    for (root_index, (root_id, display_name, expanded, hidden, raw_top_level, rows, status)) in
        roots.into_iter().enumerate()
    {
        let hidden_label = (hidden > 0).then(|| {
            let count = hidden.to_string();
            language.format(Message::SidebarAgentHiddenCount, &[("count", &count)])
        });
        let logo = crate::app_shell::assets::builtin_agent_kind(root_id)
            .and_then(crate::app_shell::assets::agent_logo_path);
        list = list.child(
            div()
                .id(("agent-files-root", root_index))
                .h(ui::px(22.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .text_color(cx.theme().foreground)
                .debug_selector(move || format!("agent-files-root-{root_index}"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _, cx| {
                        view.agent_files_toggle_root(root_id, cx);
                    }),
                )
                .child(agent_logo(logo, cx.theme().foreground))
                .child(super::sidebar_ui::truncated_label(
                    format!("agent-files-root-label-{root_index}"),
                    format!("{} {}", if expanded { "▾" } else { "▸" }, display_name),
                    Some(display_name.clone()),
                ))
                .when_some(hidden_label, |element, label| {
                    element.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                }),
        );
        if !expanded {
            continue;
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
            let is_selected = selected.as_ref() == Some(&row.path);
            let in_multi = multi_selection.contains(&row.path);
            let kind = row.kind;
            let cyclic = row.directory_status == Some(DirectoryStatus::Cycle);
            let marker = if cyclic {
                " ↻"
            } else {
                match kind {
                    FileTreeEntryKind::LinkDirectory | FileTreeEntryKind::LinkFile => " ↗",
                    FileTreeEntryKind::BrokenLink => " ⊘",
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
            let unreadable = (kind.is_directory() && row.unreadable > 0).then(|| {
                language.format(
                    Message::SidebarExplorerUnreadable,
                    &[("count", &row.unreadable.to_string())],
                )
            });
            let label = if kind.is_directory() {
                format!(
                    "{} {}{marker}",
                    if is_expanded { "▾" } else { "▸" },
                    row.name
                )
            } else {
                format!("  {}{marker}", row.name)
            };
            let arrow_selector = format!(
                "agent-files-arrow-{root_index}-{row_index}-{}",
                if is_expanded { "expanded" } else { "collapsed" }
            );
            let row_name = row.name.clone();
            list = list.child(
                div()
                    .id(("agent-files-row", root_index * 4096 + row_index))
                    .h(ui::px(22.0))
                    .pl(ui::px(16.0 + row.depth as f32 * 12.0))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .debug_selector(move || {
                        format!("agent-files-row-{root_index}-{row_index}-{row_name}")
                    })
                    .when(is_selected || in_multi, |element| {
                        element.text_color(cx.theme().foreground)
                    })
                    .when(!is_selected && !in_multi, |element| {
                        element.text_color(cx.theme().muted_foreground)
                    })
                    .when(is_selected && !in_multi, |element| {
                        element.bg(cx.theme().sidebar_selected_bg())
                    })
                    .when(in_multi, |element| {
                        element.bg(cx.theme().multi_select_fill())
                    })
                    .when(!is_selected && !in_multi, |element| {
                        element
                            .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                            .cursor_pointer()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            if event.modifiers.control || event.modifiers.platform {
                                view.agent_files_toggle_multi(&left_path, cx);
                            } else if event.click_count >= 2 {
                                view.agent_files_open_at(&left_path, window, cx);
                            } else {
                                view.agent_files_activate_path(&left_path, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.agent_files_open_menu(
                                root_id,
                                right_path.clone(),
                                kind,
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex_grow(1.0)
                            .min_w_0()
                            .flex()
                            .debug_selector(move || arrow_selector.clone())
                            .child(super::sidebar_ui::truncated_label(
                                format!("agent-files-label-{root_index}-{row_index}"),
                                label,
                                Some(tooltip),
                            )),
                    )
                    .when_some(unreadable, |element, text| {
                        element.child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(cx.theme().warning)
                                .child(text),
                        )
                    })
                    .when(row_loading, |element| {
                        element.child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .debug_selector(move || {
                                    format!("agent-files-loading-{root_index}-{row_index}")
                                })
                                .child(language.text(Message::SidebarLoading)),
                        )
                    }),
            );
        }
    }

    if missing_visible {
        let count = missing_entries.len().to_string();
        let expanded = missing_expanded;
        list = list.child(
            div()
                .id("agent-files-missing-group")
                .h(ui::px(22.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "agent-files-missing-group".to_owned())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.agent_files_toggle_missing(cx);
                    }),
                )
                .child(super::sidebar_ui::truncated_label(
                    "agent-files-missing-group-label".to_owned(),
                    format!(
                        "{} {}",
                        if expanded { "▾" } else { "▸" },
                        language.text(Message::SidebarAgentMissingGroup)
                    ),
                    Some(language.text(Message::SidebarAgentMissingGroup).to_owned()),
                ))
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(count),
                ),
        );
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
                let mut row = div()
                    .id(("agent-files-missing-row", index))
                    .h(ui::px(22.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .debug_selector(move || {
                        format!("agent-files-missing-row-{index}-{selector_name}")
                    })
                    .child(agent_logo(logo, cx.theme().muted_foreground))
                    .child(super::sidebar_ui::truncated_label(
                        format!("agent-files-missing-label-{index}"),
                        name,
                        None,
                    ));
                if let Some(path) = &missing.expected_path {
                    let tooltip = path.clone();
                    row = row.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    });
                }
                if missing.custom {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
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

    let menu_open = view
        .agent_files
        .as_ref()
        .is_some_and(|runtime| runtime.menu.is_some());
    let mut panel = panel.child(list).child(rescan);
    if menu_open {
        // 菜单打开时点击侧栏其它位置即收起；菜单内部已阻止冒泡。
        panel = panel.on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _: &gpui::MouseDownEvent, _, cx| {
                view.agent_files_close_menu(cx);
            }),
        );
    }
    panel.into_any_element()
}
