//! 关闭链隐式不变量回归：快照引用、Hooks 丢弃时点、强制退出冻结与重试收敛。

use super::close::{application_markdown_fixture, flush_when_ready};
use super::documents::open_document;
use super::settings_overlay::{focus_workspace, open_settings};
use super::*;
use crate::ai_hook::draft_host::{HooksDraft, HooksDraftKey, HooksDraftLayer, HooksDraftOwner};
use crate::app_shell::app_root::CloseRejectReason;
use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
use crate::app_shell::app_root::close_failure::{CloseFailureMode, ForceExitPrompt};
use crate::gpui_terminal::view::TerminalViewEvent;
use slterm_agents::AgentKind;
use slterm_terminal::event::Event as TermEvent;

fn dirty_hooks_draft(text: &str) -> HooksDraft {
    let mut draft = HooksDraft::loaded(None, "{}".to_owned(), serde_json::json!({}));
    draft.set_text(text);
    draft
}

fn wait_until(
    window: &mut VisualTestContext,
    cx: &mut TestAppContext,
    mut done: impl FnMut(&mut VisualTestContext, &mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        cx.run_until_parked();
        if done(window, cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "等待条件超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn mark_agent_working(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
    project: &str,
    terminal: &str,
) {
    let (panel, _, _) = panel_entity(root, cx, project, terminal);
    let entity = root.read_with(cx, |root, cx| {
        root.terminal_panel(project_id(project), terminal_id(terminal), cx)
            .unwrap()
            .1
    });
    window.update(|_, cx| {
        entity.update(cx, |view, cx| {
            view.feed_event_for_test(TermEvent::Title("work-a".to_owned()), cx);
            view.feed_event_for_test(TermEvent::Title("Claude Code".to_owned()), cx);
        });
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.agents.observe_process_identity(
                crate::gpui_terminal::PaneId(panel.sequence()),
                Some("claude"),
            );
            root.on_terminal_event(panel, &TerminalViewEvent::CommandStarted, window, cx);
        });
    });
}

/// RC02：关闭一侧后仍被其他布局引用的共享文档快照必须保留；最后引用才删除。
#[gpui::test]
fn closed_document_snapshot_respects_remaining_layout_references(cx: &mut TestAppContext) {
    use crate::persistence::document_snapshot::writer::DocumentSnapshotWriter;

    let temp = tempfile::tempdir().unwrap();
    let project_a = temp.path().join("a");
    let project_b = project_a.join("b");
    std::fs::create_dir_all(&project_b).unwrap();
    let file = project_b.join("shared.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut writer = DocumentSnapshotWriter::start(&paths).unwrap();
    let client = writer.client();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.install_snapshot_client(Some(client.clone()), "run-shared-snapshot".to_owned());
    });
    add_project(&root, &mut window, PROJECT_A, project_a.to_str().unwrap());
    open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    add_project(&root, &mut window, PROJECT_B, project_b.to_str().unwrap());
    activate_project(&root, &mut window, PROJECT_B);
    open_document(&root, &mut window, PROJECT_B, GROUP_B, file.clone());
    let (document, editor) = root.read_with(cx, |root, cx| {
        let document = root
            .snapshot()
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == &file).then_some(id))
            .unwrap();
        let editor = root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.editor().cloned())
            .unwrap();
        (document, editor)
    });
    window.update(|window, cx| {
        editor.update(cx, |view, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, None, "draft ", window, cx);
        });
    });
    window.run_until_parked();
    let report = client
        .flush()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(report.failures().is_empty(), "{report:?}");
    let snapshot_path = paths
        .local_root()
        .join("snapshots")
        .join(format!("{document}.snap"));
    assert!(snapshot_path.exists());

    let persisted = root.read_with(cx, |root, _| {
        let revision = root.documents.session(document).unwrap().text_revision();
        let objects = vec![slterm_workspace::CloseObject {
            id: slterm_workspace::CloseTarget::Document(document),
            generation: revision,
            decision: slterm_workspace::CloseDecision::Discard,
        }];
        crate::persistence::close::PersistedCloseIntent {
            save_completed: false,
            close_id: "shared-snapshot-close".to_owned(),
            scope: slterm_workspace::CloseScope::Panels {
                project_id: project_id(PROJECT_A),
            },
            store_epoch: "epoch".to_owned(),
            intent: slterm_workspace::CloseIntent::new(objects, [0; 32]).unwrap(),
            commit_status: crate::persistence::close::CloseCommitStatus::StateCommitted,
        }
    });
    let remaining_b = root.read_with(cx, |root, _| {
        let candidate = root.snapshot.without_project(project_id(PROJECT_A)).unwrap().0;
        assert!(
            candidate
                .registry()
                .project(project_id(PROJECT_B))
                .unwrap()
                .layout()
                .view_keys()
                .iter()
                .any(|view| matches!(view, ViewKey::Editor { document_id, .. } | ViewKey::Markdown { document_id, .. } if *document_id == document)),
            "共享文档必须在项目 B 布局中保留引用: {:?}",
            candidate.registry().project(project_id(PROJECT_B)).unwrap().layout().view_keys()
        );
        candidate
    });
    root.read_with(cx, |root, _| {
        root.delete_closed_document_snapshots_after(&persisted, &remaining_b)
    });
    let report = client
        .flush()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(report.failures().is_empty(), "{report:?}");
    assert!(
        snapshot_path.exists(),
        "仍被其他项目布局引用的共享文档快照不得删除"
    );

    let empty = ProjectSnapshot::default();
    root.read_with(cx, |root, _| {
        root.delete_closed_document_snapshots_after(&persisted, &empty)
    });
    let report = client
        .flush()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(report.failures().is_empty(), "{report:?}");
    assert!(!snapshot_path.exists(), "失去全部布局引用后必须删除快照");
    drop(root);
    drop(window);
    cx.run_until_parked();
    writer.shutdown().unwrap();
}

/// RC03：Hooks 丢弃决定在运行中确认被接受前不得落地，取消必须零副作用。
#[gpui::test]
fn hooks_discard_waits_for_terminal_confirm_acceptance(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    mark_agent_working(&root, &mut window, cx, PROJECT_A, TERMINAL_A);
    let key = HooksDraftKey {
        owner: HooksDraftOwner::Panel(panel),
        agent: AgentKind::Claude,
        layer: HooksDraftLayer::User,
    };
    root.update(cx, |root, _| {
        root.hook_drafts
            .insert(key, dirty_hooks_draft(r#"{"Stop":[]}"#));
    });
    let view = ViewKey::Terminal {
        project_id: project_id(PROJECT_A),
        terminal_id: terminal_id(TERMINAL_A),
    };
    let request_close = |window: &mut VisualTestContext| {
        window
            .update(|window, cx| {
                root.update(cx, |root, cx| {
                    root.close_view_from_request(view.clone(), BTreeMap::new(), false, window, cx)
                })
            })
            .unwrap();
    };

    request_close(&mut window);
    assert!(root.read_with(cx, |root, _| root.close_decision.is_some()));
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    root.read_with(cx, |root, _| {
        assert!(root.terminal_close_confirm.is_some());
        assert!(
            root.hook_drafts.get(key).is_some(),
            "运行中确认接受前不得清除 Hooks 草稿"
        );
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.cancel_terminal_close_confirm(window, cx).unwrap();
        });
    });
    root.read_with(cx, |root, cx| {
        assert!(root.hook_drafts.get(key).is_some());
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 1);
    });

    request_close(&mut window);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.accept_terminal_close_confirm(window, cx).unwrap();
        });
    });
    wait_until(&mut window, cx, |_, cx| {
        root.read_with(cx, |root, _| root.hook_drafts.get(key).is_none())
    });
    root.read_with(cx, |root, cx| {
        assert_eq!(root.panel_count(project_id(PROJECT_A), cx), 0);
    });
}

/// RC04：Deferred 应用关闭保留 Hooks 丢弃决定，取消决定则保留草稿。
#[gpui::test]
fn deferred_application_close_keeps_hooks_discard_decision(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, false);
    let key = HooksDraftKey {
        owner: HooksDraftOwner::Overlay,
        agent: AgentKind::Claude,
        layer: HooksDraftLayer::User,
    };
    fixture.root.update(cx, |root, _| {
        root.hook_drafts
            .insert(key, dirty_hooks_draft(r#"{"Stop":[]}"#));
        root.pending_document_relocations.insert(
            fixture.document,
            CanonicalPath::new("D:/work/inflight-note.md").unwrap(),
        );
    });
    assert!(!fixture.window.simulate_close());
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.cancel_close_decision(window, cx))
            .unwrap();
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.hook_drafts.get(key).is_some(), "取消决定必须保留草稿");
    });

    assert!(!fixture.window.simulate_close());
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.pending_application_close.is_some());
        assert!(root.pending_application_close_hooks_discard);
        assert!(
            root.hook_drafts.get(key).is_some(),
            "Deferred 期间不得提前清除草稿"
        );
    });
    fixture.root.update(cx, |root, _| {
        root.pending_document_relocations.remove(&fixture.document);
    });
    fixture.window.update(|_, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.resume_pending_application_close(cx));
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture.root.read_with(cx, |root, _| root.close_completed)
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.hook_drafts.get(key).is_none());
    });
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// RC05：取消强制退出决定复位全部 force-exit 状态，下一次普通关闭走正常链。
#[gpui::test]
fn cancelling_force_exit_decision_resets_all_intent_state(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, false);
    fixture
        .window
        .update(|window, cx| {
            fixture.root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.force_exit_after_decisions);
        assert!(root.force_exit_window.is_some());
        assert!(root.close_decision.is_some());
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.cancel_close_decision(window, cx))
            .unwrap();
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(!root.force_exit_after_decisions);
        assert!(root.force_exit_window.is_none());
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
    });

    assert!(!fixture.window.simulate_close());
    fixture.root.read_with(cx, |root, _| {
        assert!(root.close_decision.is_some());
        assert!(!root.force_exit_after_decisions);
    });
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture.root.read_with(cx, |root, _| root.close_completed)
    });
    assert!(!fixture.paths.local_root().join("recovery-abandon").exists());
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// RC06：归档中取消必须中止退出卸载与 PTY 停止；窗口句柄缺失不得继续退出链。
#[gpui::test]
fn cancelling_force_exit_during_archiving_aborts_side_effects(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeExit {
        calls: Arc<AtomicUsize>,
    }
    impl crate::ai_hook::HookExitPort for FakeExit {
        fn shutdown_and_uninstall(&self) -> crate::ai_hook::HookExitReport {
            self.calls.fetch_add(1, Ordering::SeqCst);
            crate::ai_hook::HookExitReport::default()
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    flush_when_ready(&runtime.client());
    let calls = Arc::new(AtomicUsize::new(0));
    window
        .update(|window, cx| {
            root.update(cx, |root, cx| {
                root.hooks_exit = Some(Arc::new(FakeExit {
                    calls: Arc::clone(&calls),
                }));
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    root.update(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Archiving);
        assert!(
            root.tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExit)
        );
        root.cancel_force_exit();
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
        assert!(root.force_exit_window.is_none());
        assert!(!root.force_exit_after_hook_exit);
    });
    window.run_until_parked();
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Normal);
        assert!(
            !root
                .tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExit)
        );
        assert!(matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ));
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0, "取消后不得执行退出卸载");

    root.update(cx, |root, cx| {
        root.force_exit_prompt = ForceExitPrompt::Archiving;
        root.start_global_force_exit(cx);
    });
    root.read_with(cx, |root, _| {
        assert_eq!(root.force_exit_prompt, ForceExitPrompt::Archiving);
        assert!(matches!(
            state.borrow().sessions[&panel.sequence()].try_recv(),
            Err(TryRecvError::Empty)
        ));
    });
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// RC07：应用关闭失败事实存活时，强制退出的 Save 决定仍必须真实启动保存。
#[gpui::test]
fn force_exit_save_starts_real_save_despite_failed_application_close(cx: &mut TestAppContext) {
    let mut fixture = application_markdown_fixture(cx, false);
    let fault = rusqlite::Connection::open(fixture.paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    assert!(!fixture.window.simulate_close());
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture
            .root
            .read_with(cx, |root, _| root.close_failure_key().is_some())
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.close_failure.is_some());
        assert!(root.application_close.is_some());
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Save, window, cx)
                .unwrap();
        });
    });
    wait_until(&mut fixture.window, cx, |_, _| {
        std::fs::read_to_string(&fixture.source).unwrap() == "local old\n"
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(
            root.tasks.is_registered(
                crate::app_shell::app_root::task_service::TaskId::DocumentSave(fixture.document)
            ) || root.pending_document_saves.contains(&fixture.document)
                || root
                    .documents
                    .session(fixture.document)
                    .is_some_and(|session| !session.is_dirty())
                || root.force_exit_prompt != ForceExitPrompt::Saving
        );
    });
    fixture.root.update(cx, |root, _| root.cancel_force_exit());
    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// RC08：强制退出进行中冻结关闭、移交、命令与编辑，并显示进度遮罩。
#[gpui::test]
fn force_exit_freezes_commands_handover_close_and_edits(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("note.md");
    std::fs::write(&file, "old\n").unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    let canonical_file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    open_document(
        &root,
        &mut window,
        PROJECT_A,
        GROUP_A,
        canonical_file.clone(),
    );
    let (document, markdown) = root.read_with(cx, |root, cx| {
        let document = root
            .snapshot()
            .documents()
            .find_map(|(id, location)| (location.canonical_path() == &canonical_file).then_some(id))
            .unwrap();
        let view = root.projects[&project_id(PROJECT_A)]
            .read(cx)
            .panels
            .values()
            .find_map(|panel| panel.markdown().cloned())
            .unwrap();
        (document, view)
    });
    let before = markdown.read_with(cx, |view, cx| view.input_text_for_test(cx));
    window.update(|window, cx| {
        root.update(cx, |root, _cx| {
            root.force_exit_prompt = ForceExitPrompt::Saving;
            root.force_exit_window = Some(window.window_handle());
        });
    });
    draw_frame(&mut window);
    assert!(window.debug_bounds("close-progress").is_some());

    let close_result =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    assert!(matches!(
        close_result,
        CloseRequestResult::Rejected(CloseRejectReason::InProgress)
    ));
    let command = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::FocusNextPanel,
                CommandSource::Keyboard,
                CommandTarget::Focused,
                None,
                window,
                cx,
            )
        })
    });
    assert!(matches!(command, Err(AppRootError::Closing)));
    let (completion, response) = std::sync::mpsc::sync_channel(1);
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_shell_event(
                SltermShellEvent::Handover {
                    intent: crate::single_instance::HandoverIntent::Focus,
                    completion,
                },
                window,
                cx,
            );
        });
    });
    assert_eq!(
        response.try_recv().unwrap().unwrap_err(),
        crate::single_instance::HandoverFailure::Closing
    );
    window.update(|window, cx| {
        markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "blocked ",
                    window,
                    cx,
                );
            });
    });
    let after = markdown.read_with(cx, |view, cx| view.input_text_for_test(cx));
    assert_eq!(after, before, "强制退出期间普通编辑必须冻结");
    let text = root.read_with(cx, |root, _| {
        root.documents
            .session(document)
            .unwrap()
            .text()
            .map(|rope| rope.to_string())
    });
    assert!(
        text.as_deref()
            .is_some_and(|text| !text.contains("blocked"))
    );
    root.update(cx, |root, _| root.cancel_force_exit());
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// RC10/RC11：决定面重试全部事实成功后自动续退出，且清除任务栏关闭失败来源。
#[gpui::test]
fn retrying_close_failures_resumes_exit_and_clears_taskbar(cx: &mut TestAppContext) {
    use crate::taskbar::TaskProgress;

    crate::notify::reset_windows_integration_for_test();
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _state) = open_root_with_persistence(cx, persistence);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    add_project(&root, &mut window, PROJECT_B, "D:/work/b");
    new_terminal(&root, &mut window, PROJECT_B, GROUP_B, TERMINAL_B);
    flush_when_ready(&runtime.client());
    let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(&format!(
            "CREATE TRIGGER reject_project_cleanup BEFORE DELETE ON projects \
             WHEN OLD.project_id = '{PROJECT_B}' \
             BEGIN SELECT RAISE(ABORT, 'injected project cleanup failure'); END;"
        ))
        .unwrap();
    assert!(super::project_close::remove_project(&root, &mut window, PROJECT_B).is_ok());
    wait_until(&mut window, cx, |_, cx| {
        root.read_with(cx, |root, _| root.close_failure_key().is_some())
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.poll_close_failure(window, cx));
    });
    let closed =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    assert_eq!(
        closed,
        CloseRequestResult::Rejected(CloseRejectReason::UnfinishedCloseFacts)
    );
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.close_failure.as_ref().map(|modal| modal.mode),
            Some(CloseFailureMode::Application),
            "应用关窗被未完成事实拒绝后必须进入应用模式失败面"
        );
        assert!(root.close_failure_resume_exit);
    });
    assert!(matches!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::Error(_)
    ));
    fault
        .execute_batch("DROP TRIGGER reject_project_cleanup")
        .unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| root.retry_close_failures(window, cx));
    });
    wait_until(&mut window, cx, |win, cx| {
        if root.read_with(cx, |root, _| root.close_completed) {
            return true;
        }
        win.update(|window, cx| {
            root.update(cx, |root, cx| root.poll_close_failure(window, cx));
        });
        root.read_with(cx, |root, _| root.close_completed)
    });
    assert!(
        !matches!(
            crate::notify::taskbar_progress_for_test(),
            TaskProgress::Error(_)
        ),
        "事实解决后任务栏关闭失败来源必须清除"
    );
    let _ = runtime.shutdown(SingleInstanceCleanup::Succeeded);
}

/// RC12：Running(StopServices) 且无在途 CloseFlush 时不得继续显示进度遮罩。
#[gpui::test]
fn stopped_without_task_hides_close_progress_overlay(cx: &mut TestAppContext) {
    use crate::persistence::close::CloseCommitStatus;
    use slterm_workspace::{CloseCoordinator, CloseIntent, ClosePhase, CloseScope, CloseStage};

    let (root, mut window, _state) = open_root(cx);
    let window_handle = window.update(|window, _| window.window_handle());
    root.update(cx, |root, _| {
        let mut coordinator = CloseCoordinator::new();
        coordinator.begin(CloseScope::ApplicationExit).unwrap();
        let intent = CloseIntent::new(Vec::new(), [7; 32]).unwrap();
        coordinator
            .collected(coordinator.current_attempt().unwrap(), intent.clone())
            .unwrap();
        coordinator
            .state_committed(coordinator.current_attempt().unwrap())
            .unwrap();
        coordinator
            .pty_stopped(coordinator.current_attempt().unwrap())
            .unwrap();
        coordinator
            .recovery_cleaned(coordinator.current_attempt().unwrap())
            .unwrap();
        assert_eq!(
            coordinator.phase(),
            ClosePhase::Running(CloseStage::StopServices)
        );
        root.application_close = Some(super::super::application_close::ApplicationClose {
            coordinator,
            persisted: crate::persistence::close::PersistedCloseIntent {
                save_completed: false,
                close_id: "stopped-without-task".to_owned(),
                scope: CloseScope::ApplicationExit,
                store_epoch: "test-epoch".to_owned(),
                intent,
                commit_status: CloseCommitStatus::CleanupCommitted,
            },
            stop_observation: Some(super::super::terminal_close::PtyStopObservation::Stopped),
            outcome_unknown: false,
            needs_recollect: false,
            window: window_handle,
            persist_intent: true,
            hooks_discard: false,
        });
        root.close_in_progress = false;
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("close-progress").is_none(),
        "无在途任务时不得停留在进度遮罩"
    );
}

/// RC13：启动自动推进无法执行时必须按 pending+auto+discard 总数提示。
#[gpui::test]
fn startup_close_notice_counts_pending_and_deferred_facts(cx: &mut TestAppContext) {
    use crate::i18n::Message;
    use crate::persistence::startup::CloseIntentReport;

    let (root, window, _state) = open_root(cx);
    let _ = crate::notify::drain_in_app_notices();
    let language = cx.update(|cx| cx.global::<crate::app_shell::config::Settings>().language);
    let expected = language.format(Message::NotifyStartupClosePending, &[("count", "6")]);
    root.update(cx, |root, cx| {
        root.startup_close_report = CloseIntentReport {
            discard_before_commit: 1,
            auto_advance: 2,
            pending: 3,
        };
        root.request_startup_close_advance(cx);
    });
    window.run_until_parked();
    let notices = crate::notify::drain_in_app_notices();
    assert!(
        notices.iter().any(|notice| notice.text == expected),
        "无 writer 时必须提示全部未处理数量: {notices:?}"
    );

    let _ = crate::notify::drain_in_app_notices();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    drop(sender);
    let expected_three = language.format(Message::NotifyStartupClosePending, &[("count", "3")]);
    root.update(cx, |root, cx| {
        root.startup_close_report = CloseIntentReport {
            discard_before_commit: 2,
            auto_advance: 1,
            pending: 0,
        };
        root.startup_close_advance = Some(receiver);
        root.poll_startup_close_advance(cx);
    });
    window.run_until_parked();
    let notices = crate::notify::drain_in_app_notices();
    assert!(
        notices.iter().any(|notice| notice.text == expected_three),
        "回执断连必须提示全部未处理数量: {notices:?}"
    );
}

/// RC14：关闭提交明确失败时更新安装预约必须写回撤销。
#[gpui::test]
fn update_install_guard_is_cancelled_when_close_commit_fails(cx: &mut TestAppContext) {
    use crate::update_check::{RELEASE_DOWNLOAD_PREFIX, UpdateAsset, UpdateCheckResult};
    use crate::update_download::handoff::UpdateInstallGuard;

    let mut fixture = application_markdown_fixture(cx, false);
    let updates = fixture._temp.path().join("updates");
    std::fs::create_dir_all(&updates).unwrap();
    let updates_root = fixture._temp.path().to_path_buf();
    fixture.root.update(cx, |root, _| {
        root.set_update_install_arm_for_test(std::sync::Arc::new(move |asset| {
            UpdateInstallGuard::arm_for_test(&updates_root, asset)
        }));
    });
    let version = "9.9.9".to_owned();
    let result = UpdateCheckResult {
        current: env!("CARGO_PKG_VERSION").to_owned(),
        latest: version.clone(),
        update_available: true,
        manual_reinstall: false,
        asset: Some(UpdateAsset {
            version: version.clone(),
            name: format!("slTerminal-{version}-x64.exe"),
            url: format!("{RELEASE_DOWNLOAD_PREFIX}v{version}/slTerminal-{version}-x64.exe"),
            size: Some(1024),
            digest: Some("a".repeat(64)),
        }),
    };
    let started = fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.begin_update_install(result, window, cx))
            .unwrap()
    });
    assert_eq!(
        started,
        crate::app_shell::app_root::update_install::UpdateInstallStart::NeedsDecision
    );
    assert!(updates.join("install-pending.json").exists());
    let fault = rusqlite::Connection::open(fixture.paths.workspace_db_path()).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER reject_close_insert BEFORE INSERT ON close_intents \
             BEGIN SELECT RAISE(ABORT, 'injected commit failure'); END;",
        )
        .unwrap();
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    wait_until(&mut fixture.window, cx, |_, cx| {
        fixture
            .root
            .read_with(cx, |root, _| root.close_failure_key().is_some())
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.update_install.is_none());
    });
    assert!(
        !updates.join("install-pending.json").exists(),
        "关闭失败必须撤销待定预约"
    );
    assert!(!updates.join("install-next.json").exists());
    fault
        .execute_batch("DROP TRIGGER reject_close_insert")
        .unwrap();
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// RC15：授权代次失配后设置浮层与项目重定位都必须重新取得决定。
#[gpui::test]
fn stale_close_decision_reissues_overlay_and_relocation_decisions(cx: &mut TestAppContext) {
    // 设置浮层：失配后若仍有脏草稿必须重开同一决定面。
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    let key = HooksDraftKey {
        owner: HooksDraftOwner::Overlay,
        agent: AgentKind::Claude,
        layer: HooksDraftLayer::User,
    };
    root.update(cx, |root, _| {
        root.hook_drafts
            .insert(key, dirty_hooks_draft(r#"{"Stop":[]}"#));
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.close_settings_overlay(false, window, cx).unwrap();
        });
    });
    assert!(root.read_with(cx, |root, _| root.close_decision.is_some()));
    crate::app_shell::authorization::advance_generation();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    root.read_with(cx, |root, _| {
        assert!(root.settings_overlay.is_some());
        assert!(root.close_decision.is_some(), "失配后必须重开浮层关闭决定");
        assert!(root.hook_drafts.get(key).is_some());
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.cancel_close_decision(window, cx).unwrap();
        });
    });
    assert!(root.read_with(cx, |root, _| root.hook_drafts.get(key).is_some()));

    // 项目重定位：失配时保留 pending 并重开决定；无草稿则重新提交。
    let (root2, mut window2, _state2) = open_root(cx);
    add_project(&root2, &mut window2, PROJECT_A, "D:/work/old");
    let project_key = HooksDraftKey {
        owner: HooksDraftOwner::Panel(PanelIdAllocator::new(41).allocate().unwrap()),
        agent: AgentKind::Claude,
        layer: HooksDraftLayer::Project(project_id(PROJECT_A)),
    };
    root2.update(cx, |root, _| {
        root.hook_drafts
            .insert(project_key, dirty_hooks_draft(r#"{"Stop":[]}"#));
        root.pending_project_relocation = Some((project_id(PROJECT_A), path("D:/work/new")));
    });
    window2.update(|window, cx| {
        root2.update(cx, |root, cx| {
            root.open_relocation_decision(project_id(PROJECT_A), window, cx)
                .unwrap();
        });
    });
    crate::app_shell::authorization::advance_generation();
    window2.update(|window, cx| {
        root2.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    root2.read_with(cx, |root, _| {
        assert!(root.pending_project_relocation.is_some());
        assert!(root.close_decision.is_some(), "失配后必须重开重定位决定");
        assert!(root.hook_drafts.get(project_key).is_some());
    });
    window2.update(|window, cx| {
        root2.update(cx, |root, cx| {
            root.cancel_close_decision(window, cx).unwrap();
        });
    });
    root2.update(cx, |root, _| {
        assert!(root.pending_project_relocation.is_none());
        root.hook_drafts
            .insert(project_key, dirty_hooks_draft(r#"{"Stop":[]}"#));
        root.pending_project_relocation = Some((project_id(PROJECT_A), path("D:/work/new")));
    });
    window2.update(|window, cx| {
        root2.update(cx, |root, cx| {
            root.open_relocation_decision(project_id(PROJECT_A), window, cx)
                .unwrap();
        });
    });
    root2.update(cx, |root, _| {
        root.hook_drafts.clear_project(project_id(PROJECT_A));
    });
    crate::app_shell::authorization::advance_generation();
    window2.update(|window, cx| {
        root2.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    root2.read_with(cx, |root, _| {
        assert!(root.pending_project_relocation.is_none());
        assert!(root.close_decision.is_none());
        assert_eq!(
            root.snapshot
                .registry()
                .project(project_id(PROJECT_A))
                .unwrap()
                .root(),
            &path("D:/work/new")
        );
    });
}

/// RC16：强制退出停止 PTY 必须经 TaskService 登记并可观测完成。
#[gpui::test]
fn force_exit_terminal_stop_is_task_owned_and_observable(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    root.update(cx, |root, cx| root.force_stop_terminals(cx));
    root.read_with(cx, |root, _| {
        assert!(
            root.tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExitStops)
        );
    });
    wait_until(&mut window, cx, |_, cx| {
        root.read_with(cx, |root, _| {
            !root
                .tasks
                .is_registered(crate::app_shell::app_root::task_service::TaskId::ForceExitStops)
                && root.force_exit_terminals_stopped
        })
    });
    assert!(matches!(
        state.borrow().sessions[&panel.sequence()].try_recv(),
        Ok(Msg::Shutdown)
    ));
}
