//! 运行中终端关闭确认：运行态聚合、取消零副作用与共用关闭链。

use super::close::flush_when_ready;
use super::close_invariants::mark_agent_working;
use super::*;
use std::rc::Rc;

fn close_view(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    view: ViewKey,
) -> Result<(), AppRootError> {
    root_update(window, root, |root, window, cx| {
        root.close_view_from_request(view.clone(), BTreeMap::new(), false, window, cx)
    })
}

#[gpui::test]
fn running_agent_close_asks_for_confirmation_before_touching_the_pty(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    mark_agent_working(&root, &mut window, cx, PROJECT_A, TERMINAL_A);

    let requested = close_view(&root, &mut window, terminal_view(PROJECT_A, TERMINAL_A));
    assert!(requested.is_ok());
    root.read_with(cx, |root, _| {
        let confirm = root
            .terminal_close_confirm
            .as_ref()
            .expect("运行中 Agent 必须打开关闭确认");
        assert_eq!(confirm.targets.len(), 1);
        assert_eq!(confirm.targets[0].title, "Claude Code");
        assert_eq!(
            confirm.targets[0].state,
            super::super::terminal_close_confirm::TerminalBusyState::AgentWorking
        );
    });
    assert!(
        matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "确认期间不得停止 PTY"
    );
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("terminal-close-confirm").is_some(),
        "确认面必须真实渲染"
    );
    assert!(
        window
            .debug_bounds("terminal-close-confirm-target-0")
            .is_some(),
        "确认面必须列出终端标题与运行态"
    );

    root_update(&mut window, &root, |root, window, cx| {
        root.cancel_terminal_close_confirm(window, cx)
    })
    .unwrap();
    root.read_with(cx, |root, cx| {
        assert!(root.terminal_close_confirm.is_none());
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
        assert!(root.snapshot().terminal(terminal_id(TERMINAL_A)).is_some());
    });
    assert!(
        matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ),
        "取消必须零副作用"
    );

    assert!(close_view(&root, &mut window, terminal_view(PROJECT_A, TERMINAL_A)).is_ok());
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_terminal_close_confirm(window, cx)
    })
    .unwrap();
    window.run_until_parked();
    assert!(
        matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Ok(Msg::Shutdown)
        ),
        "确认后必须复用既有关闭链停止 PTY"
    );
    root.read_with(cx, |root, cx| {
        assert!(root.terminal_close_confirm.is_none());
        assert!(root.snapshot().terminal(terminal_id(TERMINAL_A)).is_none());
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 0);
    });
}

#[gpui::test]
fn live_child_processes_ask_for_confirmation_but_idle_shells_close_directly(
    cx: &mut TestAppContext,
) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let first = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let second = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_B);

    // 空闲 shell：探针无后代，关闭不得弹确认。
    root.update(cx, |root, _| {
        root.set_terminal_busy_probe_for_test(Rc::new(|_| false));
    });
    assert!(close_view(&root, &mut window, terminal_view(PROJECT_A, TERMINAL_B)).is_ok());
    root.read_with(cx, |root, _| {
        assert!(
            root.terminal_close_confirm.is_none(),
            "空闲 shell 必须直接关闭"
        );
    });
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&second.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));

    // 存在子进程：同一关闭入口先确认。
    root.update(cx, |root, _| {
        root.set_terminal_busy_probe_for_test(Rc::new(|pid| pid == 1));
    });
    assert!(close_view(&root, &mut window, terminal_view(PROJECT_A, TERMINAL_A)).is_ok());
    root.read_with(cx, |root, _| {
        let confirm = root
            .terminal_close_confirm
            .as_ref()
            .expect("存在子进程必须打开关闭确认");
        assert_eq!(
            confirm.targets[0].state,
            super::super::terminal_close_confirm::TerminalBusyState::ChildProcesses
        );
    });
    assert!(matches!(
        state.borrow().sessions[&first.sequence()].try_recv(),
        Err(TryRecvError::Empty)
    ));
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_terminal_close_confirm(window, cx)
    })
    .unwrap();
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&first.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
}

#[gpui::test]
fn batch_close_aggregates_all_running_members_into_one_confirmation(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let first = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let second = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_B);
    root.update(cx, |root, _| {
        root.set_terminal_busy_probe_for_test(Rc::new(|pid| pid == 1));
    });

    let close_all = |root: &Entity<AppRoot>, window: &mut VisualTestContext| {
        root_update(window, root, |root, window, cx| {
            root.execute_command(
                CommandId::CloseAllViews,
                CommandSource::Menu,
                CommandTarget::Focused,
                Some(CommandParameters::CloseGroup {
                    group_id: group_id(GROUP_A),
                    document_decisions: BTreeMap::new(),
                }),
                window,
                cx,
            )
        })
    };

    assert!(close_all(&root, &mut window).is_ok());
    root.read_with(cx, |root, cx| {
        let confirm = root
            .terminal_close_confirm
            .as_ref()
            .expect("批量关闭必须聚合一次确认");
        assert_eq!(confirm.targets.len(), 2);
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 2);
    });
    for panel in [&first, &second] {
        assert!(matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ));
    }

    root_update(&mut window, &root, |root, window, cx| {
        root.cancel_terminal_close_confirm(window, cx)
    })
    .unwrap();
    root.read_with(cx, |root, cx| {
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 2);
    });

    assert!(close_all(&root, &mut window).is_ok());
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_terminal_close_confirm(window, cx)
    })
    .unwrap();
    window.run_until_parked();
    for panel in [&first, &second] {
        assert!(matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Ok(Msg::Shutdown)
        ));
    }
    root.read_with(cx, |root, cx| {
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 0);
    });
}

#[gpui::test]
fn focused_close_command_asks_for_confirmation_without_changing_command_semantics(
    cx: &mut TestAppContext,
) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    mark_agent_working(&root, &mut window, cx, PROJECT_A, TERMINAL_A);

    let outcome = root_update(&mut window, &root, |root, window, cx| {
        root.execute_command(
            CommandId::CloseActiveTerminal,
            CommandSource::Keyboard,
            CommandTarget::Focused,
            None,
            window,
            cx,
        )
    });
    assert!(matches!(outcome, Ok(CommandOutcome::Completed)));
    root.read_with(cx, |root, _| {
        assert!(root.terminal_close_confirm.is_some());
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Err(TryRecvError::Empty)
    ));
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_terminal_close_confirm(window, cx)
    })
    .unwrap();
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
}

#[gpui::test]
fn project_removal_aggregates_running_members_after_the_removal_confirmation(
    cx: &mut TestAppContext,
) {
    let (temp, paths) = temp_paths();
    let (root, mut window, state, runtime) = load_persistent_root(cx, &paths);
    let project_dir = temp.path().join("running-project");
    std::fs::create_dir(&project_dir).unwrap();
    add_project(&root, &mut window, PROJECT_A, &project_dir);
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    root.update(cx, |root, _| {
        root.set_terminal_busy_probe_for_test(Rc::new(|pid| pid == 1));
    });

    root_update(&mut window, &root, |root, window, cx| {
        root.remove_project(project_id(PROJECT_A), window, cx)
    })
    .unwrap();
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_nav_remove_confirm(window, cx).unwrap();
    });
    root.read_with(cx, |root, _| {
        let confirm = root
            .terminal_close_confirm
            .as_ref()
            .expect("项目内运行中终端必须聚合确认");
        assert_eq!(confirm.targets.len(), 1);
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Err(TryRecvError::Empty)
    ));
    root_update(&mut window, &root, |root, window, cx| {
        root.cancel_terminal_close_confirm(window, cx)
    })
    .unwrap();
    root.read_with(cx, |root, _| {
        assert!(
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .is_some(),
            "取消确认不得移除项目"
        );
    });

    root_update(&mut window, &root, |root, window, cx| {
        root.remove_project(project_id(PROJECT_A), window, cx)
    })
    .unwrap();
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_nav_remove_confirm(window, cx).unwrap();
    });
    root_update(&mut window, &root, |root, window, cx| {
        root.accept_terminal_close_confirm(window, cx)
    })
    .unwrap();
    flush_when_ready(&runtime.client());
    window.run_until_parked();
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
    root.read_with(cx, |root, _| {
        assert!(
            root.snapshot()
                .registry()
                .project(project_id(PROJECT_A))
                .is_none()
        );
    });
}
