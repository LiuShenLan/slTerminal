//! 导航树的项目下 agent 页签行：过滤、状态徽标与点击激活。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_workspace::{ProjectId, ProjectRootStatus, TerminalId};

use super::nav::NavProjectRow;
use super::side_view::SideView;
use crate::app_shell::theme::SidebarColors as _;
use crate::i18n::Message;

#[derive(Clone)]
pub(super) struct NavAgentRow {
    pub(super) terminal_id: TerminalId,
    pub(super) title: String,
    pub(super) status: crate::ai_agents::AgentStatus,
    pub(super) kind: Option<crate::ai_agents::AgentKind>,
}

pub(super) struct NavProjectSync {
    pub(super) id: ProjectId,
    pub(super) display_name: String,
    pub(super) active: bool,
    pub(super) root_status: ProjectRootStatus,
    pub(super) root_display: String,
    pub(super) agents: Vec<NavAgentRow>,
}

/// 过滤后的项目与可见 agent 序号：项目名命中显示全部子行，否则只保留命中子行。
///
/// agent 子行同时匹配标题、英文状态词与当前语言的状态标签。
pub(super) fn visible_projects(
    projects: &[NavProjectRow],
    query: &str,
    language: crate::i18n::UiLanguage,
) -> Vec<(usize, Vec<usize>)> {
    let mut rows = Vec::new();
    for (project_index, project) in projects.iter().enumerate() {
        let project_matches = super::nav_header::nav_row_matches(&project.display_name, query);
        let matching_agents: Vec<usize> = project
            .agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| {
                query.is_empty()
                    || super::nav_header::nav_row_matches(&agent.title, query)
                    || agent.kind.is_some_and(|kind| kind_matches(kind, query))
                    || status_matches(agent.status, query, language)
            })
            .map(|(index, _)| index)
            .collect();
        if !project_matches && matching_agents.is_empty() {
            continue;
        }
        let agents = if project_matches {
            (0..project.agents.len()).collect()
        } else {
            matching_agents
        };
        rows.push((project_index, agents));
    }
    rows
}

/// CLI 身份过滤：显示名、slug 与别名等价。
fn kind_matches(kind: crate::ai_agents::AgentKind, query: &str) -> bool {
    super::nav_header::nav_row_matches(kind.display_name(), query)
        || super::nav_header::nav_row_matches(kind.slug(), query)
        || kind
            .aliases()
            .iter()
            .any(|alias| super::nav_header::nav_row_matches(alias, query))
}

/// 状态词过滤：英文 slug 与当前语言的状态标签等价。
fn status_matches(
    status: crate::ai_agents::AgentStatus,
    query: &str,
    language: crate::i18n::UiLanguage,
) -> bool {
    use crate::ai_agents::AgentStatus;
    let slug = match status {
        AgentStatus::Working => "working",
        AgentStatus::Blocked => "blocked",
        AgentStatus::Done => "done",
        AgentStatus::Idle => "idle",
        AgentStatus::Unknown => "unknown",
    };
    super::nav_header::nav_row_matches(slug, query)
        || status_message(status).is_some_and(|message| {
            super::nav_header::nav_row_matches(language.text(message), query)
        })
}

fn status_badge(
    status: crate::ai_agents::AgentStatus,
    project_index: usize,
    agent_index: usize,
    cx: &gpui::Context<'_, SideView>,
) -> Option<AnyElement> {
    match status {
        crate::ai_agents::AgentStatus::Working => Some(
            div()
                .w(ui::px(6.0))
                .h(ui::px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(cx.theme().accent)
                .debug_selector(move || format!("nav-agent-status-{project_index}-{agent_index}"))
                .into_any_element(),
        ),
        crate::ai_agents::AgentStatus::Blocked => Some(
            div()
                .w(ui::px(6.0))
                .h(ui::px(6.0))
                .flex_shrink_0()
                .rounded_sm()
                .bg(cx.theme().danger)
                .debug_selector(move || format!("nav-agent-status-{project_index}-{agent_index}"))
                .into_any_element(),
        ),
        crate::ai_agents::AgentStatus::Done => Some(
            div()
                .w(ui::px(6.0))
                .h(ui::px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(cx.theme().foreground)
                .debug_selector(move || format!("nav-agent-status-{project_index}-{agent_index}"))
                .into_any_element(),
        ),
        crate::ai_agents::AgentStatus::Idle | crate::ai_agents::AgentStatus::Unknown => None,
    }
}

fn status_message(status: crate::ai_agents::AgentStatus) -> Option<Message> {
    match status {
        crate::ai_agents::AgentStatus::Working => Some(Message::NavAgentStatusWorking),
        crate::ai_agents::AgentStatus::Blocked => Some(Message::NavAgentStatusBlocked),
        crate::ai_agents::AgentStatus::Done => Some(Message::NavAgentStatusDone),
        crate::ai_agents::AgentStatus::Idle => Some(Message::NavAgentStatusIdle),
        crate::ai_agents::AgentStatus::Unknown => None,
    }
}

pub(super) fn render_agent_row(
    project_index: usize,
    agent_index: usize,
    agent: &NavAgentRow,
    focused: bool,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let status_text = status_message(agent.status).map(|message| language.text(message));
    let tooltip = match status_text {
        Some(status) => format!("{} · {status}", agent.title),
        None => agent.title.clone(),
    };
    let terminal_id = agent.terminal_id;
    let mut row = div()
        .id(("nav-agent", project_index * 10_000 + agent_index))
        .debug_selector(move || format!("nav-agent-{project_index}-{agent_index}"))
        .h(ui::px(22.0))
        .pl(ui::px(20.0))
        .pr_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded_sm()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
        .when(focused, |element| {
            element.bg(cx.theme().sidebar_selected_bg())
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| {
                view.nav_activate_agent(terminal_id, window, cx);
            }),
        );
    let logo = agent
        .kind
        .and_then(crate::app_shell::assets::agent_logo_path);
    row = row.child(
        div()
            .id(("nav-agent-logo", project_index * 10_000 + agent_index))
            .debug_selector(move || format!("nav-agent-logo-{project_index}-{agent_index}"))
            .w(ui::px(14.0))
            .h(ui::px(14.0))
            .flex_shrink_0()
            .child(super::agent_files_render::agent_logo(
                logo,
                cx.theme().muted_foreground,
            )),
    );
    match status_badge(agent.status, project_index, agent_index, cx) {
        Some(badge) => row = row.child(badge),
        None => {
            row = row.child(div().w(ui::px(6.0)).h(ui::px(6.0)).flex_shrink_0());
        }
    }
    row.child(super::sidebar_ui::truncated_label(
        format!("nav-agent-label-{project_index}-{agent_index}"),
        agent.title.clone(),
        Some(tooltip),
    ))
    .into_any_element()
}

impl SideView {
    pub(super) fn nav_activate(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    let _ = root.handle_nav_activate(id, window, cx);
                });
            });
        });
    }

    pub(super) fn nav_activate_agent(
        &mut self,
        terminal_id: TerminalId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    let _ = root.handle_nav_activate_terminal(terminal_id, window, cx);
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn agent(title: &str) -> NavAgentRow {
        NavAgentRow {
            terminal_id: TerminalId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap(),
            title: title.to_owned(),
            status: crate::ai_agents::AgentStatus::Working,
            kind: None,
        }
    }

    fn project(name: &str, agents: Vec<NavAgentRow>) -> NavProjectRow {
        NavProjectRow {
            id: ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap(),
            display_name: name.to_owned(),
            active: false,
            root_status: ProjectRootStatus::Ready,
            root_display: "D:/work".to_owned(),
            agents,
        }
    }

    #[test]
    fn project_name_match_reveals_all_agents_and_agent_match_keeps_only_matches() {
        let projects = vec![
            project("alpha", vec![agent("Claude Code"), agent("Codex")]),
            project("beta", vec![agent("Gemini")]),
        ];
        let language = crate::i18n::UiLanguage::EnUs;
        assert_eq!(
            visible_projects(&projects, "alpha", language),
            vec![(0, vec![0, 1])]
        );
        assert_eq!(
            visible_projects(&projects, "codex", language),
            vec![(0, vec![1])]
        );
        assert_eq!(
            visible_projects(&projects, "gemini", language),
            vec![(1, vec![0])]
        );
        assert!(visible_projects(&projects, "missing", language).is_empty());
    }

    #[test]
    fn status_words_filter_agents_in_both_languages() {
        let projects = vec![project("alpha", vec![agent("Claude Code")])];
        let en = crate::i18n::UiLanguage::EnUs;
        let zh = crate::i18n::UiLanguage::ZhCn;
        assert_eq!(
            visible_projects(&projects, "working", en),
            vec![(0, vec![0])],
            "英文状态词必须命中"
        );
        assert_eq!(
            visible_projects(&projects, "工作中", zh),
            vec![(0, vec![0])],
            "当前语言的状态标签必须命中"
        );
        assert!(
            visible_projects(&projects, "已完成", zh).is_empty(),
            "不匹配的状态词不得命中"
        );
    }
}
