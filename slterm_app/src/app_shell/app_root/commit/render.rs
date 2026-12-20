//! Commit 侧栏渲染：分组标题、行选中态与只读投影。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;

use super::super::file_tree_row::{
    TREE_ROW_HEIGHT_PX, TreeRowPalette, tree_chevron, tree_icon, tree_label,
};
use super::{CommitGroup, CommitRuntime};
use crate::app_shell::app_root::side_view::SideView;
use crate::app_shell::file_icons::{file_icon_path, folder_icon_path};
use crate::app_shell::theme::SidebarColors as _;

/// Commit 状态字母语义档位，与 Explorer 行尾状态字母同源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommitStatusTone {
    Danger,
    Success,
    Warning,
    Muted,
}

fn commit_status_tone(status_label: &str, conflict: bool) -> CommitStatusTone {
    if conflict || status_label.contains(['U', 'D', '?']) {
        CommitStatusTone::Danger
    } else if status_label.contains('A') {
        CommitStatusTone::Success
    } else if status_label.contains(['M', 'R']) {
        CommitStatusTone::Warning
    } else {
        CommitStatusTone::Muted
    }
}

/// 分组标题与行列表；折叠标题可点击切换。
pub(in crate::app_shell::app_root) fn render_commit(
    view: &mut SideView,
    _window: &mut gpui::Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let scroll_handle = view.commit_scroll_handle().cloned();
    let Some(runtime) = &view.commit else {
        return super::super::explorer::no_ready_root_element(
            slterm_workspace::SideViewId::Commit,
            cx,
        );
    };
    let Some(scroll_handle) = scroll_handle else {
        return super::super::explorer::no_ready_root_element(
            slterm_workspace::SideViewId::Commit,
            cx,
        );
    };
    let visible = runtime
        .visible_rows()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let collapsed = runtime.collapsed;
    let counts = CommitGroup::ALL.map(|group| {
        runtime
            .rows
            .iter()
            .filter(|row| {
                row.group == group && (group != CommitGroup::Ignored || runtime.show_ignored)
            })
            .filter(|row| runtime.matches_filter(row))
            .count()
    });
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let show_ignored = runtime.show_ignored;
    let filter_input = runtime.filter_input.clone();
    let loading = runtime.loading;
    let stale = runtime.stale;
    let status_error = runtime.status_error;
    let not_repository = runtime.not_repository;
    let filter_active = !runtime.filter.trim().is_empty();
    let visible_empty = visible.is_empty();
    let failed_without_rows = status_error && runtime.rows.is_empty();

    let mut list = div()
        .id("commit-list")
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .text_sm();

    if loading && runtime.rows.is_empty() {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "commit-loading".to_owned())
                .child(language.text(crate::i18n::Message::SidebarCommitLoading)),
        );
    }
    if failed_without_rows {
        list = list.child(
            div()
                .px_2()
                .py_2()
                .flex()
                .items_center()
                .gap_2()
                .debug_selector(|| "commit-status-error".to_owned())
                .child(
                    div()
                        .flex_grow(1.0)
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(language.text(crate::i18n::Message::CommitStatusError)),
                )
                .child(
                    div()
                        .id("commit-status-retry")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(cx.theme().accent)
                        .aria_label(language.text(crate::i18n::Message::CommitStatusRetry))
                        .debug_selector(|| "commit-status-retry".to_owned())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.commit_retry_status(window, cx);
                            }),
                        )
                        .child(language.text(crate::i18n::Message::CommitStatusRetry)),
                ),
        );
    } else if stale {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .debug_selector(|| "commit-stale".to_owned())
                .child(
                    div()
                        .flex_grow(1.0)
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(language.text(crate::i18n::Message::SidebarCommitStale)),
                )
                .child(
                    div()
                        .id("commit-stale-retry")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(cx.theme().accent)
                        .aria_label(language.text(crate::i18n::Message::CommitStatusRetry))
                        .debug_selector(|| "commit-stale-retry".to_owned())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, _, window, cx| {
                                view.commit_retry_status(window, cx);
                            }),
                        )
                        .child(language.text(crate::i18n::Message::CommitStatusRetry)),
                ),
        );
    }

    if visible_empty && !loading && !stale && !failed_without_rows {
        if filter_active {
            list = list.child(
                super::super::sidebar_ui::empty_state_container(cx)
                    .id("commit-filter-empty")
                    .debug_selector(|| "commit-filter-empty".to_owned())
                    .child(super::super::sidebar_ui::empty_state_icon_element(
                        slterm_workspace::SideViewId::Commit,
                        cx,
                    ))
                    .child(language.text(crate::i18n::Message::CommitFilterEmpty))
                    .child(
                        div()
                            .id("commit-filter-clear")
                            .debug_selector(|| "commit-filter-clear".to_owned())
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_color(cx.theme().foreground)
                            .aria_label(language.text(crate::i18n::Message::CommitFilterClear))
                            .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, _, window, cx| {
                                    view.commit_clear_filter(window, cx);
                                }),
                            )
                            .child(language.text(crate::i18n::Message::CommitFilterClear)),
                    ),
            );
        } else if not_repository {
            list = list.child(div().debug_selector(|| "commit-empty".to_owned()).child(
                super::super::sidebar_ui::empty_state(
                    slterm_workspace::SideViewId::Commit,
                    crate::i18n::Message::SidebarCommitEmpty,
                    None,
                    cx,
                ),
            ));
        } else if runtime.rows.is_empty() {
            list = list.child(div().debug_selector(|| "commit-empty".to_owned()).child(
                super::super::sidebar_ui::empty_state(
                    slterm_workspace::SideViewId::Commit,
                    crate::i18n::Message::SidebarCommitNoChanges,
                    None,
                    cx,
                ),
            ));
        }
    }
    let palette = TreeRowPalette::from_theme(cx.theme());
    for group in CommitGroup::ALL {
        if group == CommitGroup::Ignored && !show_ignored {
            continue;
        }
        let index = CommitRuntime::group_index(group);
        if filter_active && counts[index] == 0 {
            continue;
        }
        let is_collapsed = collapsed[index];
        let selector = format!("commit-group-{}", index);
        let hover_bg = palette.hover_bg;
        list = list.child(
            div()
                .id(("commit-group", index))
                .h(ui::px(TREE_ROW_HEIGHT_PX))
                .pl(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                .pr(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                .flex()
                .items_center()
                .min_w_0()
                .text_color(palette.text)
                .cursor_pointer()
                .hover(move |element| element.bg(hover_bg))
                .debug_selector(move || selector.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _, cx| {
                        view.commit_toggle_group(group, cx);
                    }),
                )
                .child(tree_chevron(
                    true,
                    !is_collapsed,
                    palette.muted,
                    format!("commit-chevron-{index}"),
                ))
                .child(tree_label(
                    format!("commit-group-label-{index}"),
                    format!("{} ({})", language.text(group.message()), counts[index]),
                    None,
                )),
        );
        if is_collapsed {
            continue;
        }
        for (row_index, row) in visible.iter().filter(|row| row.group == group).enumerate() {
            let path = row.path.clone();
            let menu_path = row.path.clone();
            let relative = row.repo_relative.clone();
            let selector = format!("commit-row-{relative}");
            let selected = runtime.selected.as_ref() == Some(&row.path);
            let state_selector = format!(
                "commit-row-{}-{relative}",
                if selected { "selected" } else { "idle" }
            );
            let mut label = row.name.clone();
            let mut tooltip = format!("{} {} — {}", row.status_label, row.name, relative);
            if runtime.pending_permanent.as_ref() == Some(&row.path) {
                let hint = language.text(crate::i18n::Message::SidebarCommitPermanentHint);
                label.push_str(hint);
                tooltip.push_str(hint);
            }
            let icon_path = if row.is_dir {
                folder_icon_path(&row.name, false)
            } else {
                file_icon_path(&row.name)
            };
            let status_color = match commit_status_tone(&row.status_label, row.conflict) {
                CommitStatusTone::Danger => cx.theme().danger,
                CommitStatusTone::Success => cx.theme().success,
                CommitStatusTone::Warning => cx.theme().warning,
                CommitStatusTone::Muted => cx.theme().muted_foreground,
            };
            let hover_bg = palette.hover_bg;
            list = list.child(
                div()
                    .id(("commit-row", index * 1024 + row_index))
                    .h(ui::px(TREE_ROW_HEIGHT_PX))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_color(palette.text)
                    .when(selected, |element| element.bg(palette.selected_bg))
                    .when(!selected, move |element| {
                        element.hover(move |hovered| hovered.bg(hover_bg))
                    })
                    .cursor_pointer()
                    .debug_selector(move || selector.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            if event.click_count >= 2 {
                                view.commit_activate_row(&path, window, cx);
                            } else {
                                view.commit_select_at(&path, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            view.commit_open_menu(&menu_path, event.position, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .flex_grow(1.0)
                            .min_w_0()
                            .pl(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                            .pr(ui::px(super::super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
                            .child(tree_icon(icon_path, format!("commit-icon-{relative}")))
                            .child(tree_label(state_selector, label, None))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(status_color)
                                    .debug_selector(move || format!("commit-status-{relative}"))
                                    .child(row.status_label.clone()),
                            ),
                    ),
            );
        }
    }

    let mut header = div()
        .id("commit-header")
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
                .child(gpui_component::input::Input::new(&input)),
        );
    }
    header = header.child(
        div()
            .id("commit-show-ignored")
            .flex_none()
            .cursor_pointer()
            .debug_selector(|| "commit-show-ignored".to_owned())
            .text_color(cx.theme().muted_foreground)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    let next = view
                        .commit
                        .as_ref()
                        .is_some_and(|runtime| !runtime.show_ignored);
                    view.commit_set_show_ignored(next, cx);
                }),
            )
            .child(language.text(if show_ignored {
                crate::i18n::Message::CommitIgnoredOn
            } else {
                crate::i18n::Message::CommitIgnoredOff
            })),
    );

    div()
        .id("commit-panel")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .child(header)
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod commit_status_tone_tests {
    use super::*;

    /// 状态字母语义档位与 Explorer 状态色一致：冲突/未跟踪/删除危险，新增成功，修改/重命名警告。
    #[test]
    fn commit_status_letters_use_explorer_semantic_tones() {
        assert_eq!(
            commit_status_tone("UU", true),
            CommitStatusTone::Danger,
            "冲突优先危险色"
        );
        for label in ["U", "D", "?", "??"] {
            assert_eq!(commit_status_tone(label, false), CommitStatusTone::Danger);
        }
        assert_eq!(commit_status_tone("A", false), CommitStatusTone::Success);
        for label in ["M", "MM", "R"] {
            assert_eq!(commit_status_tone(label, false), CommitStatusTone::Warning);
        }
        assert_eq!(commit_status_tone("!!", false), CommitStatusTone::Muted);
    }
}
