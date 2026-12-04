//! 导航树的项目下 agent 页签行：过滤、状态徽标与点击激活。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Styled as _, div,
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
pub(super) fn visible_projects(
    projects: &[NavProjectRow],
    query: &str,
) -> Vec<(usize, Vec<usize>)> {
    let mut rows = Vec::new();
    for (project_index, project) in projects.iter().enumerate() {
        let project_matches = super::nav_header::nav_row_matches(&project.display_name, query);
        let matching_agents: Vec<usize> = project
            .agents
            .iter()
            .enumerate()
            .filter(|(_, agent)| {
                query.is_empty() || super::nav_header::nav_row_matches(&agent.title, query)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn agent(title: &str) -> NavAgentRow {
        NavAgentRow {
            terminal_id: TerminalId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap(),
            title: title.to_owned(),
            status: crate::ai_agents::AgentStatus::Working,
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
        assert_eq!(visible_projects(&projects, "alpha"), vec![(0, vec![0, 1])]);
        assert_eq!(visible_projects(&projects, "codex"), vec![(0, vec![1])]);
        assert_eq!(visible_projects(&projects, "gemini"), vec![(1, vec![0])]);
        assert!(visible_projects(&projects, "missing").is_empty());
    }
}
