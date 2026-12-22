//! 导航视图渲染：项目行、agent 子行与过滤后的可见列表。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::Input;
use slterm_workspace::ProjectRootStatus;

use super::nav_header::{
    nav_add_button, nav_empty_state, nav_filter_empty_state, nav_refresh_button,
};
use super::side_view::SideView;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

pub(super) fn render_nav(
    view: &mut SideView,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> gpui::AnyElement {
    if view.nav.is_none() {
        return div().size_full().into_any_element();
    }
    view.ensure_nav_filter_input(window, cx);
    // 视口已有真实高度后应用一次持久滚动，避免首帧被空布局夹到 0。
    if let Some(runtime) = &mut view.nav
        && let Some(scroll) = runtime.restoring_scroll
        && scroll > 0.0
    {
        let target = gpui::px(-(scroll as f32));
        if runtime.scroll.max_offset().y >= -target {
            runtime.restoring_scroll = None;
            runtime
                .scroll
                .set_offset(gpui::point(gpui::px(0.0), target));
        }
    }
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let (
        adding,
        rename,
        filter_input,
        scroll,
        scroll_active,
        focused,
        projects_empty,
        visible,
        active_index,
    ) = {
        let Some(runtime) = view.nav.as_ref() else {
            return div().size_full().into_any_element();
        };
        let query = runtime.filter_query.trim().to_lowercase();
        let visible = super::nav_agents::visible_projects(&runtime.projects, &query, language);
        let active_index = visible
            .iter()
            .position(|(project_index, _)| runtime.projects[*project_index].active);
        (
            runtime.adding,
            runtime
                .rename
                .as_ref()
                .map(|rename| (rename.project_id, rename.input.clone())),
            runtime.filter.as_ref().map(|filter| filter.input.clone()),
            runtime.scroll.clone(),
            runtime.scroll_active,
            runtime.focus,
            runtime.projects.is_empty(),
            visible,
            active_index,
        )
    };
    let mut panel = div()
        .id("nav-panel")
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .debug_selector(|| "nav-panel".to_owned());
    let title = language.text(Message::SidebarNavProjectsTitle).to_owned();
    panel = panel.child(
        div()
            .debug_selector(|| "nav-header".to_owned())
            .h(ui::px(super::sidebar_ui::SIDEBAR_HEADER_HEIGHT))
            .px(ui::px(super::sidebar_ui::SIDEBAR_HEADER_PADDING_X))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(nav_refresh_button(
                        language.text(Message::NavRefresh).to_owned(),
                        cx,
                    ))
                    .child(nav_add_button(
                        language.text(Message::SidebarNavAddProject).to_owned(),
                        adding,
                        window,
                        cx,
                    )),
            ),
    );
    if let Some(input) = filter_input {
        panel = panel.child(
            div()
                .debug_selector(|| "nav-filter".to_owned())
                .px_2()
                .pb_1()
                .flex_shrink_0()
                .child(Input::new(&input).w_full()),
        );
    }
    if visible.is_empty() {
        panel = panel.child(if projects_empty {
            nav_empty_state(language, adding, window, cx)
        } else {
            nav_filter_empty_state(language, cx)
        });
        return panel.into_any_element();
    }
    if scroll_active {
        if let Some(index) = active_index {
            scroll.scroll_to_item(index);
        }
        if let Some(runtime) = view.nav.as_mut() {
            runtime.scroll_active = false;
        }
    }
    let Some(runtime) = view.nav.as_ref() else {
        return panel.into_any_element();
    };
    let mut list = div()
        .id("nav-list")
        .debug_selector(|| "nav-list".to_owned())
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .text_sm();
    for (index, (project_index, agent_indices)) in visible.into_iter().enumerate() {
        let project = &runtime.projects[project_index];
        let id = project.id;
        let active = project.active;
        let root_status = project.root_status;
        let editing = rename
            .as_ref()
            .filter(|(project_id, _)| *project_id == id)
            .map(|(_, input)| input.clone());
        let mut row = div()
            .id(("nav-project", index))
            .debug_selector(move || format!("nav-project-{index}"))
            .h(ui::px(24.0))
            .px_2()
            .flex()
            .items_center()
            .rounded_sm()
            .when(active, |element| {
                element
                    .bg(cx.theme().sidebar_selected_bg())
                    .text_color(cx.theme().foreground)
            })
            .when(!active, |element| {
                element
                    .text_color(cx.theme().muted_foreground)
                    .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
            })
            // 键盘焦点与活跃项目是不同事实：焦点用强调色描边，
            // 非活跃焦点行用 hover 底色，避免与活跃行同色混淆。
            .when(
                focused == Some(super::nav::NavFocusRow::Project(id)),
                |element| {
                    element
                        .border_1()
                        .border_color(cx.theme().accent)
                        .when(!active, |element| element.bg(cx.theme().sidebar_hover_bg()))
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.nav_activate(id, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    view.nav_open_project_menu(id, Some(event.position), window, cx);
                }),
            );
        if let Some(input) = editing {
            row = row.child(Input::new(&input).w_full());
        } else {
            row = row.child(super::sidebar_ui::truncated_label(
                format!("nav-label-{index}"),
                project.display_name.clone(),
                Some(format!(
                    "{} · {}",
                    project.display_name, project.root_display
                )),
            ));
            if root_status != ProjectRootStatus::Ready {
                // 状态徽标与直接重定位入口：不把处理方式只藏在右键菜单。
                let (status_text, status_color) = match root_status {
                    ProjectRootStatus::RelocationRequired => (
                        language.text(Message::NavRootRelocationRequired),
                        cx.theme().warning,
                    ),
                    ProjectRootStatus::Inaccessible => (
                        language.text(Message::NavRootInaccessible),
                        cx.theme().danger,
                    ),
                    ProjectRootStatus::Ready => unreachable!(),
                };
                row = row
                    .child(
                        div()
                            .debug_selector(move || format!("nav-root-status-{index}"))
                            .px_1()
                            .text_xs()
                            .text_color(status_color)
                            .child(status_text),
                    )
                    .child(
                        div()
                            .id(("nav-relocate", index))
                            .px_1()
                            .cursor_pointer()
                            .text_xs()
                            .aria_label(language.text(Message::NavRootRelocate))
                            .debug_selector(move || format!("nav-relocate-{index}"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, window, cx| {
                                    // 重定位按钮独占命中：不得把同一点击升级为项目激活。
                                    cx.stop_propagation();
                                    view.nav_relocate(id, window, cx);
                                }),
                            )
                            .child(language.text(Message::NavRootRelocate)),
                    );
            }
            row = row.child(
                div()
                    .id(("nav-remove", index))
                    .px_1()
                    .cursor_pointer()
                    .aria_label(language.text(Message::SidebarNavRemoveProject))
                    .tooltip({
                        let text = language.text(Message::SidebarNavRemoveProject).to_owned();
                        move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                        }
                    })
                    .debug_selector(move || format!("nav-remove-{index}"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, window, cx| {
                            // 移除按钮独占命中：不得把同一点击升级为项目激活。
                            cx.stop_propagation();
                            view.nav_remove(id, window, cx);
                        }),
                    )
                    .child("×"),
            );
        }
        list = list.child(row);
        for agent_index in agent_indices {
            let agent = &project.agents[agent_index];
            list = list.child(super::nav_agents::render_agent_row(
                project_index,
                agent_index,
                agent,
                focused
                    == Some(super::nav::NavFocusRow::Agent {
                        project: id,
                        terminal: agent.terminal_id,
                    }),
                cx,
            ));
        }
    }
    panel.child(list).into_any_element()
}
