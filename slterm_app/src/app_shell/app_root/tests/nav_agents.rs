//! 导航树项目下的 agent 页签行：运行状态、过滤与命令边界实时更新。

use super::*;
use crate::ai_agents::AgentStatus;
use crate::gpui_terminal::PaneId;
use slterm_workspace::SideViewId;

fn nav_agent_rows(root: &Entity<AppRoot>, cx: &TestAppContext) -> Vec<Vec<(String, AgentStatus)>> {
    let view = root.read_with(cx, |root, _| {
        root.side_views.instance(SideViewId::Nav).cloned().unwrap()
    });
    view.read_with(cx, |view, _| {
        view.nav
            .as_ref()
            .unwrap()
            .projects
            .iter()
            .map(|project| {
                project
                    .agents
                    .iter()
                    .map(|agent| (agent.title.clone(), agent.status))
                    .collect()
            })
            .collect()
    })
}

#[gpui::test]
fn nav_lists_running_agents_and_updates_on_command_boundaries(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.agents.command_started(pane, Some("claude"));
        root.sync_nav_rows(cx);
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);

    assert_eq!(
        nav_agent_rows(&root, cx),
        vec![vec![("Claude Code".to_owned(), AgentStatus::Working)]],
        "运行中的 agent 必须出现在所属项目下"
    );
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_some(),
        "agent 子行必须绘制"
    );
    assert!(
        window.debug_bounds("nav-agent-status-0-0").is_some(),
        "运行状态点必须绘制"
    );

    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code · plan".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| root.sync_nav_rows(cx));
    draw_frame(&mut window);
    assert_eq!(
        nav_agent_rows(&root, cx)[0][0].0,
        "Claude Code · plan",
        "标题变化必须实时同步到导航"
    );

    root.update(cx, |root, cx| {
        root.agents.command_finished(pane);
        root.sync_nav_rows(cx);
    });
    draw_frame(&mut window);
    assert!(
        nav_agent_rows(&root, cx)[0].is_empty(),
        "命令结束后不得继续显示 agent 行"
    );
    assert!(window.debug_bounds("nav-agent-0-0").is_none());
}

/// 打开导航时按当前 Agent 状态重投影，不依赖历史同步事件。
#[gpui::test]
fn nav_refresh_on_open_uses_current_agent_state(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, _| {
        root.agents.command_started(pane, Some("claude"));
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        !nav_agent_rows(&root, cx)[0].is_empty(),
        "打开导航必须读取当前 Agent 状态"
    );
}

/// 首个命令边界（无屏幕横幅、无标题协议）也必须建立运行中行。
#[gpui::test]
fn nav_shows_agent_after_first_prompt_without_screen_banner(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, _| {
        root.agents.observe_process_identity(pane, Some("claude"));
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.on_terminal_event(panel, &TerminalViewEvent::CommandStarted, window, cx);
        });
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        !nav_agent_rows(&root, cx)[0].is_empty(),
        "首个命令边界必须让 Agent 出现在导航"
    );
}

/// 注入恢复的会话在进程确认后才成行，不依赖 hook 事件。
#[gpui::test]
fn nav_shows_injected_resume_agent_without_hook(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, _| {
        root.agents.seed_session(
            pane,
            crate::session::AgentSession {
                source: "claude".to_owned(),
                session_id: Some("resume".to_owned()),
                session_file: None,
            },
        );
        assert!(root.agents.observe_process_identity(pane, Some("claude")));
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        !nav_agent_rows(&root, cx)[0].is_empty(),
        "进程确认的恢复会话必须成行"
    );
}

/// 成功进程扫描确认无 Agent 后才移除行；失败扫描由既有用例保持。
#[gpui::test]
fn nav_removes_agent_only_after_successful_process_scan(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        assert!(root.agents.observe_process_identity(pane, Some("claude")));
        root.sync_nav_rows(cx);
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    assert!(!nav_agent_rows(&root, cx)[0].is_empty());
    root.update(cx, |root, cx| {
        assert!(root.agents.observe_process_identity(pane, None));
        root.sync_nav_rows(cx);
    });
    draw_frame(&mut window);
    assert!(
        nav_agent_rows(&root, cx)[0].is_empty(),
        "成功确认无 Agent 后必须移除行"
    );
}

/// 隐藏项目的 Agent 行点击后激活其项目与页签（懒恢复不重建）。
#[gpui::test]
fn hidden_project_agent_row_activates_lazily(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("a");
    let project_b = temp.path().join("b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, _| {
        root.agents.command_started(pane, Some("claude"));
    });
    // 后加入的项目成为活跃项目，A 转为隐藏但继续保活。
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        Some(project_id(PROJECT_B))
    );
    let _view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let bounds = window
        .debug_bounds("nav-agent-0-0")
        .expect("agent 行必须渲染");
    window.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
    draw_frame(&mut window);
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().active()),
        Some(project_id(PROJECT_A)),
        "点击隐藏项目 Agent 行必须激活所属项目"
    );
    let active = root.read_with(cx, |root, _| {
        root.snapshot()
            .registry()
            .project(project_id(PROJECT_A))
            .unwrap()
            .layout()
            .group(group_id(GROUP_A))
            .unwrap()
            .active()
            .clone()
    });
    assert_eq!(
        active,
        ViewKey::Terminal {
            project_id: project_id(PROJECT_A),
            terminal_id: terminal_id(TERMINAL_A),
        },
        "点击后页签必须成为组内 active"
    );
}

/// 投影跳过按原因计数：仅有 seed 身份的终端不得静默消失而不留诊断。
#[gpui::test]
fn nav_gate_diagnostics_count_skips(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        root.agents.seed_session(
            pane,
            crate::session::AgentSession {
                source: "claude".to_owned(),
                session_id: None,
                session_file: None,
            },
        );
        root.sync_nav_rows(cx);
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    root.update(cx, |root, cx| root.sync_nav_rows(cx));

    assert!(
        nav_agent_rows(&root, cx)[0].is_empty(),
        "seed 身份不得单独成行"
    );
    let skips = root.read_with(cx, |root, _| root.nav_gate_skips_for_test());
    assert!(
        skips.invisible_identity >= 1,
        "seed 跳过必须计入诊断: {skips:?}"
    );
}

#[gpui::test]
fn nav_agent_rows_filter_by_agent_title(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.agents.command_started(pane, Some("claude"));
        root.sync_nav_rows(cx);
    });
    let view = super::nav::open_nav(&root, &mut window, cx);

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter("claude".to_owned(), cx));
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("nav-agent-0-0").is_some());

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter("zzz".to_owned(), cx));
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("nav-agent-0-0").is_none());
    assert!(window.debug_bounds("nav-filter-empty").is_some());
}

#[gpui::test]
fn nav_lists_agents_of_hidden_projects(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    add_project(&root, &mut window, PROJECT_B, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.agents.command_started(pane, Some("claude"));
        root.sync_nav_rows(cx);
    });
    super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_some(),
        "隐藏项目中的运行 agent 仍须可见"
    );
}

#[gpui::test]
fn nav_agent_row_click_activates_project_tab(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.agents.command_started(pane, Some("claude"));
        root.sync_nav_rows(cx);
    });
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_B);
    super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let target = ViewKey::Terminal {
        project_id: project_id(PROJECT_A),
        terminal_id: terminal_id(TERMINAL_A),
    };
    let active_view = |root: &Entity<AppRoot>, cx: &TestAppContext| -> Option<ViewKey> {
        root.read_with(cx, |root, _| {
            Some(
                root.snapshot()
                    .registry()
                    .project(project_id(PROJECT_A))
                    .unwrap()
                    .layout()
                    .group(group_id(GROUP_A))
                    .unwrap()
                    .active()
                    .clone(),
            )
        })
    };
    assert_ne!(active_view(&root, cx), Some(target.clone()));

    let bounds = window.debug_bounds("nav-agent-0-0").unwrap();
    window.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
    window.run_until_parked();
    draw_frame(&mut window);
    assert_eq!(
        active_view(&root, cx),
        Some(target),
        "点击 agent 子行必须激活对应页签"
    );
}

/// 方向键跨项目与 agent 子行移动焦点；Enter 激活当前行。
#[gpui::test]
fn nav_keyboard_navigation_spans_projects_and_agents(cx: &mut TestAppContext) {
    let temp_a = tempfile::tempdir().unwrap();
    let temp_b = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        temp_a.path().to_str().unwrap(),
    );
    add_project(
        &root,
        &mut window,
        PROJECT_B,
        temp_b.path().to_str().unwrap(),
    );
    activate_project(&root, &mut window, PROJECT_A);
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.agents.command_started(pane, Some("claude"));
        root.sync_nav_rows(cx);
    });
    let view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);

    let focused = |view: &Entity<super::super::side_view::SideView>, cx: &TestAppContext| {
        view.read_with(cx, |view, _| view.nav.as_ref().unwrap().focus)
    };
    let project_a = super::super::nav::NavFocusRow::Project(project_id(PROJECT_A));
    let agent_a = super::super::nav::NavFocusRow::Agent {
        project: project_id(PROJECT_A),
        terminal: terminal_id(TERMINAL_A),
    };

    window.simulate_keystrokes("down");
    window.run_until_parked();
    assert_eq!(
        focused(&view, cx),
        Some(project_a),
        "Down 必须聚焦首个项目行"
    );

    window.simulate_keystrokes("right");
    window.run_until_parked();
    assert_eq!(
        focused(&view, cx),
        Some(agent_a),
        "Right 必须进入首个 agent 子行"
    );

    window.simulate_keystrokes("left");
    window.run_until_parked();
    assert_eq!(focused(&view, cx), Some(project_a), "Left 必须回到父项目");

    window.simulate_keystrokes("end");
    window.run_until_parked();
    assert_eq!(
        focused(&view, cx),
        Some(super::super::nav::NavFocusRow::Project(project_id(
            PROJECT_B
        ))),
        "End 必须到末行"
    );

    window.simulate_keystrokes("home");
    window.simulate_keystrokes("right");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    let active_view = root.read_with(cx, |root, _| {
        let active = root.snapshot().registry().active().unwrap();
        root.snapshot()
            .registry()
            .project(active)
            .unwrap()
            .layout()
            .group(group_id(GROUP_A))
            .map(|group| group.active().clone())
    });
    assert_eq!(
        active_view,
        Some(ViewKey::Terminal {
            project_id: project_id(PROJECT_A),
            terminal_id: terminal_id(TERMINAL_A),
        }),
        "Enter 必须激活焦点 agent 子行"
    );
}

/// 未装 hook、无命令边界时，屏幕看门狗采样必须建立 Agent 身份并点亮导航行。
#[gpui::test]
fn nav_lists_screen_identified_agents_after_watchdog_samples(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let _view = super::nav::open_nav(&root, &mut window, cx);

    let screen = "╭─── Claude Code v2.0.10 ───╮\nWelcome to Claude Code!\n────────────\n❯ \n────────────\n? for shortcuts";
    root.update(cx, |root, cx| {
        root.poll_agent_screen_with_samples(vec![(pane, screen.to_owned())], cx);
    });
    let rows = nav_agent_rows(&root, cx);
    assert_eq!(rows[0].len(), 1, "屏幕识别建立身份后必须出现 agent 行");
    assert_eq!(rows[0][0].1, AgentStatus::Unknown, "首次采样只建立身份");

    root.update(cx, |root, cx| {
        root.poll_agent_screen_with_samples(vec![(pane, screen.to_owned())], cx);
    });
    assert_eq!(
        nav_agent_rows(&root, cx)[0][0].1,
        AgentStatus::Idle,
        "连续空闲证据必须把状态推进到 Idle"
    );
}

#[gpui::test]
fn nav_shows_process_identified_agent_without_hook_or_screen(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(
            vec![(pane, Some(Some("claude".to_owned())))],
            cx,
        );
    });
    super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_some(),
        "进程树身份必须在没有 hook/屏幕身份时显示导航行"
    );
}

#[gpui::test]
fn nav_keeps_process_identity_when_scan_fails(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(
            vec![(pane, Some(Some("claude".to_owned())))],
            cx,
        );
        root.apply_agent_identity_samples_for_test(vec![(pane, None)], cx);
    });
    let _view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_some(),
        "扫描失败不得移除已确认的 Agent 行"
    );
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(vec![(pane, Some(None))], cx);
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_none(),
        "成功扫描证明无 Agent 才移除行"
    );
}

#[gpui::test]
fn nav_preserves_scroll_when_agent_status_changes(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(
            vec![(pane, Some(Some("claude".to_owned())))],
            cx,
        );
    });
    let view = super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    view.update(cx, |view, cx| {
        let runtime = view.nav.as_mut().unwrap();
        runtime.scroll_active = false;
        runtime
            .scroll
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(-12.0)));
        cx.notify();
    });
    root.update(cx, |root, cx| root.sync_nav_rows(cx));
    draw_frame(&mut window);
    view.update(cx, |view, _| {
        assert!(
            !view.nav.as_ref().unwrap().scroll_active,
            "状态刷新不得重新请求滚入活动项目"
        );
    });
}

#[gpui::test]
fn nav_fallback_title_and_logo_follow_agent_kind(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(
            vec![(pane, Some(Some("claude".to_owned())))],
            cx,
        );
    });
    super::nav::open_nav(&root, &mut window, cx);
    draw_frame(&mut window);
    assert_eq!(
        nav_agent_rows(&root, cx)[0][0].0,
        "Claude Code",
        "无自定义/OSC 标题时回退 CLI 显示名"
    );
    assert!(
        window.debug_bounds("nav-agent-logo-0-0").is_some(),
        "导航行必须显示 CLI 品牌图标"
    );
}

#[gpui::test]
fn nav_agent_rows_filter_by_agent_kind_and_alias(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, temp.path().to_str().unwrap());
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let pane = PaneId(panel.sequence());
    let terminal = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        terminal.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("worker".to_owned()), cx);
        });
    });
    root.update(cx, |root, cx| {
        root.apply_agent_identity_samples_for_test(
            vec![(pane, Some(Some("claude".to_owned())))],
            cx,
        );
    });
    let view = super::nav::open_nav(&root, &mut window, cx);

    window.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.nav_set_filter("claude-code".to_owned(), cx)
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_some(),
        "CLI 别名必须参与导航过滤"
    );

    window.update(|_, cx| {
        view.update(cx, |view, cx| view.nav_set_filter("codex".to_owned(), cx));
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("nav-agent-0-0").is_none(),
        "非匹配的 CLI 不得显示"
    );
}
