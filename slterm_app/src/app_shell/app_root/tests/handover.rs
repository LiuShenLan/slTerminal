//! 单实例移交事件与完成回执测试。

use std::{
    io,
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
    root_update(window, root, |root, window, cx| {
        root.handle_shell_event(
            SltermShellEvent::Handover { intent, completion },
            window,
            cx,
        );
    });
    response
}
fn assert_window_active(window: &mut VisualTestContext, expected: bool) {
    window.update(|window, _| assert_eq!(window.is_window_active(), expected));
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
