//! 单实例移交事件与完成回执测试。

use std::{
    cell::Cell,
    io,
    rc::Rc,
    sync::{Arc, mpsc},
};

use crate::single_instance::{HandoverFailure, HandoverIntent};

use super::*;

fn dispatch_handover(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    intent: HandoverIntent,
) -> Result<(), HandoverFailure> {
    let response = queue_handover(root, window, intent);
    window.run_until_parked();
    response.try_recv().expect("AppRoot 必须返回 handover 回执")
}

fn queue_handover(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    intent: HandoverIntent,
) -> mpsc::Receiver<Result<(), HandoverFailure>> {
    let (completion, response) = mpsc::sync_channel(1);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(
                SltermShellEvent::Handover { intent, completion },
                window,
                cx,
            );
        });
    });
    response
}
fn assert_window_active(window: &mut VisualTestContext, expected: bool) {
    window.update(|window, _| assert_eq!(window.is_window_active(), expected));
}
#[gpui::test]
fn handover_focus_returns_accepted(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    window.deactivate_window();
    assert_window_active(&mut window, false);

    dispatch_handover(&root, &mut window, HandoverIntent::Focus).unwrap();

    window.run_until_parked();
    assert_window_active(&mut window, true);
    assert_eq!(state.borrow().attempts, 0);
}

#[gpui::test]
fn handover_intents_are_rejected_while_close_is_in_progress(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    root.update(cx, |root, _| root.close_in_progress = true);
    window.deactivate_window();
    assert_window_active(&mut window, false);
    let intents = [
        HandoverIntent::Focus,
        HandoverIntent::OpenProject {
            project_root: "D:/work/b".to_owned(),
        },
    ];

    for intent in intents {
        let error = dispatch_handover(&root, &mut window, intent).unwrap_err();
        assert_eq!(error, HandoverFailure::Closing);
    }

    assert_window_active(&mut window, false);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
    });
    assert_eq!(state.borrow().attempts, 1);
}

#[gpui::test]
fn handover_intents_are_rejected_after_close_completes(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    root.update(cx, |root, _| root.close_completed = true);
    window.deactivate_window();
    assert_window_active(&mut window, false);
    let intents = [
        HandoverIntent::Focus,
        HandoverIntent::OpenProject {
            project_root: "D:/work/b".to_owned(),
        },
    ];

    for intent in intents {
        let error = dispatch_handover(&root, &mut window, intent).unwrap_err();
        assert_eq!(error, HandoverFailure::Closing);
    }

    assert_window_active(&mut window, false);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
    });
    assert_eq!(state.borrow().attempts, 1);
}

#[gpui::test]
fn handover_open_project_opens_root_without_terminal(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    window.deactivate_window();
    assert_window_active(&mut window, false);

    dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/handover".to_owned(),
        },
    )
    .unwrap();

    window.run_until_parked();
    assert_window_active(&mut window, true);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.projects.len(), 1);
        assert_eq!(root.snapshot().registry().projects().len(), 1);
        assert_eq!(root.snapshot().terminals().count(), 0);
        let active = root.snapshot().registry().active().unwrap();
        assert_eq!(root.panel_count(active, cx), 0);
        assert_eq!(
            root.snapshot()
                .registry()
                .project(active)
                .map(|project| project.root()),
            Some(&path("D:/work/handover"))
        );
    });
    assert_eq!(state.borrow().attempts, 0);
}

#[gpui::test]
fn project_realpath_resolution_preserves_request_order(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let first = queue_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/first".to_owned(),
        },
    );
    let second = queue_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/second".to_owned(),
        },
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.tasks.project_open_task_count()),
        1,
        "后一个请求必须等待前一个解析完成"
    );

    window.run_until_parked();

    assert!(first.try_recv().unwrap().is_ok());
    assert!(second.try_recv().unwrap().is_ok());
    assert_eq!(
        root.read_with(cx, |root, _| root.tasks.project_open_task_count()),
        0
    );
    root.read_with(cx, |root, _| {
        let registry = root.snapshot().registry();
        assert_eq!(
            registry
                .projects()
                .iter()
                .map(|project| project.root().as_path())
                .collect::<Vec<_>>(),
            vec![
                path("D:/work/first").as_path(),
                path("D:/work/second").as_path()
            ]
        );
        assert_eq!(registry.projects()[1].id(), registry.active().unwrap());
    });
}

#[gpui::test]
fn project_open_completion_reentry_does_not_duplicate_tasks(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let completions = Rc::new(Cell::new(0));
    let nested_completions = Rc::clone(&completions);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.open_project_with_completion(
                path("D:/work/outer"),
                window,
                cx,
                move |result, root, window, cx| {
                    assert!(result.is_ok());
                    nested_completions.set(nested_completions.get() + 1);
                    root.open_project_with_completion(
                        path("D:/work/nested"),
                        window.expect("重入时窗口必须存活"),
                        cx,
                        {
                            let completions = Rc::clone(&nested_completions);
                            move |result, _, _, _| {
                                assert!(result.is_ok());
                                completions.set(completions.get() + 1);
                            }
                        },
                    );
                },
            )
        })
    });

    window.run_until_parked();

    assert_eq!(completions.get(), 2);
    assert_eq!(
        root.read_with(cx, |root, _| root.tasks.project_open_task_count()),
        0
    );
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.snapshot()
                .registry()
                .projects()
                .iter()
                .map(|project| project.root().as_path())
                .collect::<Vec<_>>(),
            vec![
                path("D:/work/outer").as_path(),
                path("D:/work/nested").as_path()
            ]
        );
    });
}

#[gpui::test]
fn closing_drains_pending_project_open_handovers(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let responses = ["D:/work/first", "D:/work/second"].map(|root_path| {
        queue_handover(
            &root,
            &mut window,
            HandoverIntent::OpenProject {
                project_root: root_path.to_owned(),
            },
        )
    });

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            let _ = root.request_close(window, cx);
        })
    });

    for response in responses {
        let error = response.try_recv().unwrap().unwrap_err();
        assert_eq!(error, HandoverFailure::Closing);
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.tasks.project_open_task_count()),
        0
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.pending_project_opens.len()),
        0
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        0
    );
}

#[gpui::test]
fn destroyed_window_drains_pending_project_open_handovers(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let responses = ["D:/work/first", "D:/work/second"].map(|root_path| {
        queue_handover(
            &root,
            &mut window,
            HandoverIntent::OpenProject {
                project_root: root_path.to_owned(),
            },
        )
    });

    window.update(|window, _| window.remove_window());
    window.run_until_parked();

    for response in responses {
        let error = response.try_recv().unwrap().unwrap_err();
        assert_eq!(error, HandoverFailure::Closing);
    }
    assert_eq!(
        root.read_with(cx, |root, _| root.tasks.project_open_task_count()),
        0
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.pending_project_opens.len()),
        0
    );
    assert_eq!(
        root.read_with(cx, |root, _| root.snapshot().registry().projects().len()),
        0
    );
}

struct FailingProjectPaths;

impl crate::platform::project_paths::ProjectPathResolver for FailingProjectPaths {
    fn resolve(&self, _: &CanonicalPath) -> io::Result<CanonicalPath> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "测试拒绝真实路径解析",
        ))
    }
}

#[gpui::test]
fn project_realpath_dedupe_failure_preserves_relation(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let (_, terminal_entity, _) = panel_entity(&root, cx, PROJECT_A, TERMINAL_A);
    root.update(cx, |root, _| {
        root.project_paths = Arc::new(FailingProjectPaths)
    });
    window.deactivate_window();

    let error = dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/unresolved".to_owned(),
        },
    )
    .unwrap_err();

    assert_eq!(error, HandoverFailure::NotReady);
    assert_window_active(&mut window, false);
    root.read_with(cx, |root, _| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(
            root.snapshot().registry().active(),
            before.registry().active()
        );
        assert_eq!(root.projects.len(), 2);
    });
    assert_eq!(
        panel_entity(&root, cx, PROJECT_A, TERMINAL_A).1,
        terminal_entity
    );
    assert_eq!(state.borrow().attempts, 1);
}

#[gpui::test]
fn handover_open_project_duplicate_root_reactivates_same_project(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let (_, terminal_entity, _) = panel_entity(&root, cx, PROJECT_A, TERMINAL_A);
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    window.deactivate_window();

    dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/a".to_owned(),
        },
    )
    .unwrap();

    window.run_until_parked();
    assert_window_active(&mut window, true);
    root.read_with(cx, |root, cx| {
        assert_eq!(root.projects.len(), 2);
        assert_eq!(root.snapshot().registry().projects().len(), 2);
        assert_eq!(
            root.snapshot().registry().active(),
            Some(project_id(PROJECT_A))
        );
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
        assert_eq!(root.panel_count(project_id(PROJECT_B), cx), 0);
        assert_eq!(root.focused_panel(project_id(PROJECT_A), cx), Some(panel));
        assert_eq!(
            root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                .unwrap()
                .1
                .entity_id(),
            terminal_entity
        );
    });
    assert_eq!(state.borrow().attempts, 1);
}

#[gpui::test]
fn handover_open_project_rejects_invalid_paths_without_side_effects(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let (_, terminal_entity, _) = panel_entity(&root, cx, PROJECT_A, TERMINAL_A);
    let project_entity = root.read_with(cx, |root, _| {
        root.projects[&project_id(PROJECT_A)].entity_id()
    });
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let attempts = state.borrow().attempts;
    window.deactivate_window();
    let focused_before = window.update(|window, cx| window.focused(cx));
    let invalid_roots = [
        "relative/sk-test/project",
        "C:relative/sk-test/project",
        "D:/private/sk-test/../project",
        r"\\?\D:\private\sk-test\project",
    ];

    for project_root in invalid_roots {
        let error = dispatch_handover(
            &root,
            &mut window,
            HandoverIntent::OpenProject {
                project_root: project_root.to_owned(),
            },
        )
        .unwrap_err();

        assert_eq!(error, HandoverFailure::InvalidRequest);
        assert_window_active(&mut window, false);
        assert_eq!(
            window.update(|window, cx| window.focused(cx)),
            focused_before
        );
        root.read_with(cx, |root, cx| {
            assert_eq!(root.snapshot(), &before);
            assert_eq!(root.projects.len(), 1);
            assert_eq!(
                root.projects[&project_id(PROJECT_A)].entity_id(),
                project_entity
            );
            assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
            assert_eq!(root.focused_panel(project_id(PROJECT_A), cx), Some(panel));
            assert_eq!(
                root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                    .unwrap()
                    .1
                    .entity_id(),
                terminal_entity
            );
        });
        assert_eq!(state.borrow().attempts, attempts);
    }
}

#[gpui::test]
fn handover_open_project_rejects_modal_activation_without_side_effects(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let (_, terminal_entity, _) = panel_entity(&root, cx, PROJECT_A, TERMINAL_A);
    let project_entity = root.read_with(cx, |root, _| {
        root.projects[&project_id(PROJECT_A)].entity_id()
    });
    open_side_menu_for_test(&mut window);
    window.deactivate_window();
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let focused_before = window.update(|window, cx| window.focused(cx));
    let attempts = state.borrow().attempts;

    let error = dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/private/sk-test/project".to_owned(),
        },
    )
    .unwrap_err();

    assert_eq!(error, HandoverFailure::Unauthorized);
    assert_window_active(&mut window, false);
    assert_eq!(
        window.update(|window, cx| window.focused(cx)),
        focused_before
    );
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(root.projects.len(), 1);
        assert_eq!(
            root.projects[&project_id(PROJECT_A)].entity_id(),
            project_entity
        );
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
        assert_eq!(root.focused_panel(project_id(PROJECT_A), cx), Some(panel));
        assert_eq!(
            root.terminal_panel(project_id(PROJECT_A), terminal_id(TERMINAL_A), cx)
                .unwrap()
                .1
                .entity_id(),
            terminal_entity
        );
        assert!(root.side_button_menu.is_some(), "失败不得关闭既有模态");
    });
    assert_eq!(state.borrow().attempts, attempts);
}

#[gpui::test]
fn handover_open_project_restores_hidden_launch_and_focuses_active_terminal(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    save_terminal_recovery_snapshot(&paths, &terminal_recovery_snapshot());
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    assert_eq!(
        root.read_with(cx, |root, cx| root.panel_count(project_id(PROJECT_B), cx)),
        0
    );
    let attempts = state.borrow().attempts;
    window.deactivate_window();

    dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/b".to_owned(),
        },
    )
    .unwrap();

    window.run_until_parked();
    assert_window_active(&mut window, true);
    assert_eq!(state.borrow().attempts, attempts + 1);
    let (_, terminal_entity, _) = panel_entity(&root, cx, PROJECT_B, TERMINAL_B);
    let (terminal_focus, project_focus) = root.read_with(cx, |root, cx| {
        assert_eq!(root.panel_count(project_id(PROJECT_B), cx), 1);
        let terminal = root
            .terminal_panel(project_id(PROJECT_B), terminal_id(TERMINAL_B), cx)
            .unwrap()
            .1;
        (
            terminal.read(cx).focus_handle.clone(),
            root.projects[&project_id(PROJECT_B)]
                .read(cx)
                .focus_handle
                .clone(),
        )
    });
    window.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(terminal_focus.clone()));
        assert_ne!(window.focused(cx), Some(project_focus));
    });

    dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/b".to_owned(),
        },
    )
    .unwrap();

    window.run_until_parked();
    assert_eq!(state.borrow().attempts, attempts + 1);
    assert_eq!(
        panel_entity(&root, cx, PROJECT_B, TERMINAL_B).1,
        terminal_entity
    );
    window.update(|window, cx| assert_eq!(window.focused(cx), Some(terminal_focus)));
}

#[gpui::test]
fn handover_open_project_focus_precheck_failure_does_not_restore_hidden_panels(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    save_terminal_recovery_snapshot(&paths, &terminal_recovery_snapshot());
    let persistence = AppRootPersistence::load(&paths, None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    let stale_panel = window.update(|_, cx| {
        root.update(cx, |root, cx| {
            assert_eq!(root.panel_count(project_id(PROJECT_B), cx), 0);
            let stale_panel = root.panel_ids.allocate().unwrap();
            let stale_handle = cx.focus_handle();
            let parent = root.focus_manager.workspace_token();
            let registration = root
                .focus_manager
                .register(&stale_handle, parent, Some(project_id(PROJECT_B)), false)
                .unwrap();
            let token = registration.token();
            root.focus_manager.unregister(token).unwrap();
            root.panel_focus.insert(stale_panel, registration);
            root.projects[&project_id(PROJECT_B)].update(cx, |project, _| {
                project.focused_panel = Some(stale_panel);
            });
            stale_panel
        })
    });
    window.update(|window, cx| {
        let active_focus = root.read(cx).projects[&project_id(PROJECT_A)]
            .read(cx)
            .focus_handle
            .clone();
        active_focus.focus(window, cx);
    });
    window.deactivate_window();
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let focused_before = window.update(|window, cx| window.focused(cx));
    let attempts = state.borrow().attempts;

    let error = dispatch_handover(
        &root,
        &mut window,
        HandoverIntent::OpenProject {
            project_root: "D:/work/b".to_owned(),
        },
    )
    .unwrap_err();

    assert_eq!(
        state.borrow().attempts,
        attempts,
        "默认焦点预检失败不得先懒启动隐藏项目"
    );
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(
            root.snapshot().registry().active(),
            Some(project_id(PROJECT_A))
        );
        assert_eq!(root.panel_count(project_id(PROJECT_B), cx), 0);
        assert_eq!(
            root.focused_panel(project_id(PROJECT_B), cx),
            Some(stale_panel)
        );
    });
    assert_eq!(
        window.update(|window, cx| window.focused(cx)),
        focused_before
    );
    assert_window_active(&mut window, false);
    assert_eq!(error, HandoverFailure::NotReady);
}

#[gpui::test]
fn shell_event_pump_replies_closing_to_handovers_after_close(cx: &mut TestAppContext) {
    let (root, mut window, _) = open_root(cx);
    let (sender, receiver) = mpsc::sync_channel(64);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.start_shell_event_pump(receiver, window.window_handle(), cx)
        })
    });
    sender.try_send(SltermShellEvent::TrayQuit).unwrap();
    let first = crate::app_shell::try_send_handover(&sender, HandoverIntent::Focus).unwrap();
    let second = crate::app_shell::try_send_handover(
        &sender,
        HandoverIntent::OpenProject {
            project_root: "D:/work/after-close".to_owned(),
        },
    )
    .unwrap();

    window.executor().advance_clock(Duration::from_millis(121));
    window.run_until_parked();

    root.read_with(cx, |root, _| assert!(root.close_completed));
    for response in [first, second] {
        let reply = response
            .try_recv()
            .expect("关闭后的同批 handover 必须收到结构化回执而非断连");
        let error = reply.unwrap_err();
        assert_eq!(error, HandoverFailure::Closing);
    }
}

#[gpui::test]
fn handover_completion_receiver_may_be_dropped(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    let (completion, response) = mpsc::sync_channel(1);
    drop(response);

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(
                SltermShellEvent::Handover {
                    intent: HandoverIntent::Focus,
                    completion,
                },
                window,
                cx,
            );
        });
    });

    assert_eq!(state.borrow().attempts, 0);
}

/// 窗口激活观察必须写入通知漏斗的前台状态。
#[gpui::test]
fn window_activation_updates_notification_foreground(cx: &mut TestAppContext) {
    let (_root, mut window, _state) = open_root(cx);
    window.run_until_parked();

    // 进程级前台状态在测试间共享：先确保窗口确实处于激活态再验证翻转。
    window.update(|window, _| window.activate_window());
    window.run_until_parked();
    assert!(
        crate::notify::foreground_for_test(),
        "窗口激活必须写入前台状态"
    );

    window.deactivate_window();
    window.run_until_parked();
    assert!(
        !crate::notify::foreground_for_test(),
        "窗口失焦必须写入非前台状态"
    );
}
