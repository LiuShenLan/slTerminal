//! 关闭与文档生命周期隐式不变量回归：快照对账、自动保存闸门、代次校验与重启绑定。

use std::time::{Duration, Instant};

use super::close::flush_when_ready;
use super::*;
use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
use crate::app_shell::text_view::DocumentTextView;
use crate::persistence::document_snapshot::writer::DocumentSnapshotWriter;
use slterm_workspace::{CloseDecision, ClosePhase, CloseStage};

struct EditorFixture {
    _temp: tempfile::TempDir,
    runtime: Option<WorkspaceWriterRuntime>,
    root: Entity<AppRoot>,
    window: VisualTestContext,
    file: CanonicalPath,
    document: slterm_document::DocumentId,
    editor: Entity<DocumentTextView>,
}

fn editor_fixture(cx: &mut TestAppContext, with_writer: bool) -> EditorFixture {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("note.txt");
    std::fs::write(&file, "old\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (root, mut window, runtime) = if with_writer {
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let persistence =
            AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
        let (root, window, _) = open_root_with_persistence(cx, persistence);
        (root, window, Some(runtime))
    } else {
        let (root, window, _) = open_root(cx);
        (root, window, None)
    };
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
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
            .find(|panel| {
                panel.view_key
                    == ViewKey::Editor {
                        project_id: project_id(PROJECT_A),
                        document_id: document,
                    }
            })
            .and_then(|panel| panel.editor().cloned())
            .unwrap();
        (document, editor)
    });
    EditorFixture {
        _temp: temp,
        runtime,
        root,
        window,
        file,
        document,
        editor,
    }
}

impl EditorFixture {
    fn edit(&mut self, text: &str) {
        let editor = self.editor.clone();
        self.window.update(|window, cx| {
            editor.update(cx, |view, cx| {
                gpui::EntityInputHandler::replace_text_in_range(view, Some(0..0), text, window, cx);
            });
        });
    }
}

fn cleanup_fixture(fixture: EditorFixture, cx: &mut TestAppContext) {
    let EditorFixture {
        _temp,
        mut runtime,
        root,
        window,
        file: _,
        document: _,
        editor: _,
    } = fixture;
    drop(root);
    drop(window);
    cx.run_until_parked();
    if let Some(runtime) = runtime.take() {
        runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
    }
    drop(_temp);
}

fn set_autosave(cx: &mut TestAppContext, enabled: bool) {
    cx.update(|cx| {
        cx.set_global(crate::app_shell::config::Settings {
            document_autosave: enabled,
            ..crate::app_shell::config::Settings::default()
        });
    });
}

fn snapshot_path(paths: &AppPaths, document: slterm_document::DocumentId) -> std::path::PathBuf {
    paths
        .local_root()
        .join("snapshots")
        .join(format!("{document}.snap"))
}

/// DL-13：冲突重载把正文变干净后必须排队删除崩溃快照，不得复活旧草稿。
#[gpui::test]
fn conflict_reload_deletes_crashed_draft_snapshot(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("draft.txt");
    std::fs::write(&file, "old").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let mut writer = DocumentSnapshotWriter::start(&paths).unwrap();
    let client = writer.client();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.install_snapshot_client(Some(client.clone()), "run-conflict-snapshot".to_owned());
    });
    add_project(&root, &mut window, PROJECT_A, project.to_str().unwrap());
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let (document, editor) = root.read_with(cx, |root, cx| {
        let document = root.snapshot().documents().next().unwrap().0;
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
            gpui::EntityInputHandler::replace_text_in_range(view, Some(0..0), "draft ", window, cx);
        });
    });
    window.run_until_parked();
    let report = client
        .flush()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(report.failures().is_empty(), "{report:?}");
    let snapshot = snapshot_path(&paths, document);
    assert!(snapshot.exists(), "脏草稿必须写出崩溃快照");

    std::fs::write(file.as_path(), "outside").unwrap();
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.save_document_explicit(document, window, cx);
        });
    });
    window.run_until_parked();
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.reload_conflicted_document(window, cx);
        });
    });
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert_eq!(session.text().unwrap().to_string(), "outside");
        assert!(!session.is_dirty());
        assert!(root.save_conflict.is_none());
    });
    let report = client
        .flush()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(report.failures().is_empty(), "{report:?}");
    assert!(
        !snapshot.exists(),
        "强制重载磁盘后旧草稿快照必须删除，重启不得复活已放弃草稿"
    );
    drop(root);
    drop(window);
    cx.run_until_parked();
    writer.shutdown().unwrap();
}

/// DL-15：行尾切换清除保存失败抑制并推进 mutation_generation。
#[gpui::test]
fn line_ending_toggle_clears_failed_suppression_and_advances_generation(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    set_autosave(cx, true);
    fixture.edit("x");
    let before = fixture.root.read_with(cx, |root, _| {
        root.documents
            .session(fixture.document)
            .unwrap()
            .mutation_generation()
    });
    fixture.root.update(cx, |root, cx| {
        root.sync_document_autosave_enabled(cx);
        root.document_autosave
            .save_failed(&root.documents, fixture.document, before);
    });
    let ready = fixture.root.read_with(cx, |root, _| {
        root.document_autosave
            .tick(&root.documents, Instant::now() + Duration::from_secs(2))
    });
    assert!(ready.is_empty(), "失败抑制期间不得自动保存");

    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    let after = fixture.root.read_with(cx, |root, _| {
        let session = root.documents.session(fixture.document).unwrap();
        assert!(session.is_dirty());
        session.mutation_generation()
    });
    assert!(
        after > before,
        "行尾切换必须推进正文/编码统一代次，{before} -> {after}"
    );
    let ready = fixture.root.read_with(cx, |root, _| {
        root.document_autosave
            .tick(&root.documents, Instant::now() + Duration::from_secs(2))
    });
    assert_eq!(
        ready,
        vec![fixture.document],
        "行尾切换必须清除失败抑制并重新取得自动保存资格"
    );
}

/// DL-15：仅行尾切换也必须驱动停止修改 1 秒后的自动保存落盘。
#[gpui::test]
fn line_ending_toggle_triggers_idle_autosave(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    set_autosave(cx, true);
    let (_sender, receiver) = std::sync::mpsc::sync_channel(64);
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.start_shell_event_pump(receiver, window.window_handle(), cx);
        });
    });
    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    assert_eq!(std::fs::read(fixture.file.as_path()).unwrap(), b"old\n");
    let window = fixture.window.clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }) {
        window.executor().advance_clock(Duration::from_millis(121));
        window.run_until_parked();
        assert!(Instant::now() < deadline, "行尾切换未触发自动保存");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read(fixture.file.as_path()).unwrap(), b"old\r\n");
}

/// DL-15：决定面打开期间切换行尾必须使旧决定失配并重新取得决定。
#[gpui::test]
fn line_ending_toggle_invalidates_open_close_decision(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    fixture.edit("draft ");
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(view.clone(), BTreeMap::new(), false, window, cx)
                .unwrap();
        });
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "行尾变化后旧决定必须失配并重新打开决定面"
    );
    assert!(fixture.root.read_with(cx, |root, _| {
        root.snapshot()
            .documents()
            .any(|(id, _)| id == fixture.document)
    }));
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.cancel_close_decision(window, cx).unwrap();
        });
    });
}

/// DL-15：关闭保存期间切换行尾必须使保存代次复核失配并保留正文重收集。
#[gpui::test]
fn line_ending_toggle_during_close_save_recollects(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    fixture.edit("draft ");
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(
                view,
                BTreeMap::from([(fixture.document, CloseDecision::Save)]),
                false,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    fixture.window.run_until_parked();
    fixture.root.read_with(cx, |root, _| {
        let close = root.terminal_close_batches.values().next().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Failed(CloseStage::Save),
            "保存期间行尾变化必须使关闭停在 Save 失败"
        );
        assert!(close.needs_recollect);
        assert!(
            root.snapshot()
                .documents()
                .any(|(id, _)| id == fixture.document),
            "失配关闭不得移除文档"
        );
    });
}

/// DL-14：决定面打开后经空闲阈值仍不得触发自动保存；取消后恢复。
#[gpui::test]
fn close_decision_blocks_autosave_until_cancelled(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    set_autosave(cx, true);
    fixture.edit("draft ");
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(view, BTreeMap::new(), false, window, cx)
                .unwrap();
        });
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    fixture.root.update(cx, |root, cx| {
        root.sync_document_autosave_enabled(cx);
        root.document_autosave
            .on_edit(fixture.document, Instant::now() - Duration::from_secs(2));
        root.poll_document_autosave(cx);
    });
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "old\n",
        "决定面打开期间自动保存不得写盘"
    );
    assert!(fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }));

    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.cancel_close_decision(window, cx).unwrap();
            root.document_autosave
                .on_edit(fixture.document, Instant::now() - Duration::from_secs(2));
            root.poll_document_autosave(cx);
        });
    });
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "draft old\n",
        "取消决定面后自动保存必须恢复"
    );
}

/// DL-14：已收集的 Discard 关闭意图等待提交期间自动保存不得覆盖丢弃决定。
#[gpui::test]
fn discard_close_intent_blocks_autosave_before_commit(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    set_autosave(cx, true);
    fixture.edit("draft ");
    fixture.root.update(cx, |root, _| {
        root.pending_document_relocations
            .insert(fixture.document, fixture.file.clone());
    });
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(
                view,
                BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                false,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        let (batch_id, close) = root.terminal_close_batches.iter().next().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Running(CloseStage::CommitState)
        );
        assert!(root.pending_batch_commits.contains(batch_id));
    });
    fixture.root.update(cx, |root, cx| {
        root.sync_document_autosave_enabled(cx);
        root.document_autosave
            .on_edit(fixture.document, Instant::now() - Duration::from_secs(2));
        root.poll_document_autosave(cx);
    });
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "old\n",
        "Discard 关闭意图未提交前自动保存不得写盘"
    );
    assert!(fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }));

    fixture.root.update(cx, |root, cx| {
        root.pending_document_relocations.remove(&fixture.document);
        root.resume_blocked_batch_saves(cx);
    });
    fixture.window.run_until_parked();
    fixture.root.read_with(cx, |root, _| {
        assert!(
            !root
                .snapshot()
                .documents()
                .any(|(id, _)| id == fixture.document),
            "Discard 关闭在去掉在途等待后必须完成"
        );
    });
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "old\n"
    );
}

/// DL-14：决定面期间文档变干净时，旧 Save/Discard 决定必须被过滤而不是 UnexpectedDecision。
#[gpui::test]
fn stale_decision_for_clean_document_is_filtered(cx: &mut TestAppContext) {
    let fixture = editor_fixture(cx, false);
    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    assert!(fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }));
    fixture.root.update(cx, |root, cx| {
        root.toggle_document_line_ending(fixture.document, cx)
    });
    assert!(!fixture.root.read_with(cx, |root, _| {
        root.documents.session(fixture.document).unwrap().is_dirty()
    }));
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.root.update(cx, |root, cx| {
        let objects = root
            .collect_document_close_with_autosave(
                &[view],
                &BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                cx,
            )
            .expect("干净文档的旧决定不得制造 UnexpectedDecision");
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].decision, CloseDecision::NotRequired);
    });
}

/// DL-17：Discard 异步提交阶段冻结正文编辑，提交完成后正常关闭。
#[gpui::test]
fn discard_close_commit_freezes_edits(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, true);
    fixture.edit("draft ");
    let runtime_client = fixture.runtime.as_ref().unwrap().client();
    flush_when_ready(&runtime_client);
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(
                view,
                BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                false,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        let close = root.terminal_close_batches.values().next().unwrap();
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Running(CloseStage::CommitState)
        );
    });
    fixture.edit("late ");
    fixture.root.read_with(cx, |root, _| {
        assert_eq!(
            root.documents
                .session(fixture.document)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "draft old\n",
            "提交阶段编辑必须被拒绝"
        );
    });
    fixture.window.run_until_parked();
    fixture.root.read_with(cx, |root, _| {
        assert!(
            !root
                .snapshot()
                .documents()
                .any(|(id, _)| id == fixture.document)
        );
        assert!(root.terminal_close_batches.is_empty());
    });
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "old\n"
    );
    cleanup_fixture(fixture, cx);
}

/// DL-17：回执到达前即使绕过编辑入口改变了正文代次，提交也必须 fail-closed。
#[gpui::test]
fn discard_close_commit_rejects_generation_change_after_receipt(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, true);
    fixture.edit("draft ");
    let runtime_client = fixture.runtime.as_ref().unwrap().client();
    flush_when_ready(&runtime_client);
    let view = ViewKey::Editor {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.close_view_from_request(
                view,
                BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                false,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.update(cx, |root, _| {
        let revision = root
            .documents
            .session(fixture.document)
            .unwrap()
            .text_revision();
        root.documents
            .apply(
                slterm_document::EditTransaction {
                    expected_text: None,
                    document_id: fixture.document,
                    expected_text_revision: revision,
                    edits: vec![slterm_document::TextEdit::new(0..0, "direct ")],
                    origin: slterm_document::EditOrigin::UserInput,
                    merge_policy: slterm_document::MergePolicy::Disallowed,
                },
                slterm_document::TextStateId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0ff1")
                    .unwrap(),
                Instant::now(),
            )
            .unwrap();
    });
    let window = fixture.window.clone();
    window.run_until_parked();
    fixture.root.read_with(cx, |root, _| {
        assert!(
            root.snapshot()
                .documents()
                .any(|(id, _)| id == fixture.document)
        );
        assert!(!root.close_completed);
        let close = root
            .terminal_close_batches
            .values()
            .next()
            .expect("代次失配后关闭批次必须保留");
        assert!(close.outcome_unknown);
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Failed(CloseStage::CommitState)
        );
    });
    drop(window);
    cleanup_fixture(fixture, cx);
}

/// DL-17：项目移除 Discard 异步提交阶段冻结编辑并最终移除项目。
#[gpui::test]
fn project_discard_close_freezes_edits_during_commit(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, true);
    fixture.edit("draft ");
    let runtime_client = fixture.runtime.as_ref().unwrap().client();
    flush_when_ready(&runtime_client);
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.remove_project_with_decisions(
                project_id(PROJECT_A),
                BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                false,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        let close = &root.project_closes[&project_id(PROJECT_A)];
        assert_eq!(
            close.coordinator.phase(),
            ClosePhase::Running(CloseStage::CommitState)
        );
    });
    fixture.edit("late ");
    fixture.root.read_with(cx, |root, _| {
        assert_eq!(
            root.documents
                .session(fixture.document)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "draft old\n",
            "项目提交阶段编辑必须被拒绝"
        );
    });
    let window = fixture.window.clone();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        flush_when_ready(&runtime_client);
        if fixture
            .root
            .read_with(cx, |root, _| root.project_closes.is_empty())
        {
            break;
        }
        assert!(Instant::now() < deadline, "项目丢弃关闭未完成");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(window);
    cleanup_fixture(fixture, cx);
}

/// DL-17：应用关闭 Discard 异步提交阶段冻结编辑并完成退出。
#[gpui::test]
fn application_discard_close_freezes_edits_during_commit(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, true);
    fixture.edit("draft ");
    let runtime_client = fixture.runtime.as_ref().unwrap().client();
    flush_when_ready(&runtime_client);
    fixture.window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.start_application_close_with_decisions(
                BTreeMap::from([(fixture.document, CloseDecision::Discard)]),
                true,
                window,
                cx,
            )
            .unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        let close = root.application_close.as_ref().unwrap();
        assert!(matches!(
            close.coordinator.phase(),
            ClosePhase::Running(CloseStage::CommitState)
        ));
    });
    fixture.edit("late ");
    fixture.root.read_with(cx, |root, _| {
        assert_eq!(
            root.documents
                .session(fixture.document)
                .unwrap()
                .text()
                .unwrap()
                .to_string(),
            "draft old\n",
            "应用提交阶段编辑必须被拒绝"
        );
    });
    let window = fixture.window.clone();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        flush_when_ready(&runtime_client);
        if fixture.root.read_with(cx, |root, _| root.close_completed) {
            break;
        }
        assert!(Instant::now() < deadline, "应用丢弃关闭未完成");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(window);
    cleanup_fixture(fixture, cx);
}

/// DL-16：异步 Started 关闭只在真正完成时置进程级重启意图。
#[gpui::test]
fn restart_after_close_sets_request_only_on_completion(cx: &mut TestAppContext) {
    crate::app_shell::clear_restart_request();
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
    let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
    let persistence =
        AppRootPersistence::load_with_previous_run(&paths, Some(runtime.client()), None);
    let (root, mut window, _) = open_root_with_persistence(cx, persistence);
    let result = window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.restart_after_close = true;
            root.request_close(window, cx)
        })
    });
    assert_eq!(result, CloseRequestResult::Started);
    assert!(
        !crate::app_shell::restart::take(),
        "异步关闭未完成前不得暴露重启意图"
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        window.run_until_parked();
        if root.read_with(cx, |root, _| root.close_completed) {
            break;
        }
        assert!(Instant::now() < deadline, "异步关闭未完成");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        crate::app_shell::restart::take(),
        "正常关闭完成必须一次性消费重启意图"
    );
    drop(root);
    drop(window);
    cx.run_until_parked();
    runtime.shutdown(SingleInstanceCleanup::Succeeded).unwrap();
}

/// DL-16：Deferred 关闭恢复后取消决定，随后普通关闭不得被旧重启意图污染。
#[gpui::test]
fn deferred_restart_after_close_is_cleared_when_decision_cancelled(cx: &mut TestAppContext) {
    crate::app_shell::clear_restart_request();
    let mut fixture = editor_fixture(cx, false);
    fixture.edit("draft ");
    fixture.root.update(cx, |root, _| {
        root.pending_document_relocations
            .insert(fixture.document, fixture.file.clone());
    });
    let mut window = fixture.window.clone();
    window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.restart_after_backup_stage(window, cx);
        });
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(root.pending_application_close.is_some());
        assert!(root.restart_after_close);
    });
    fixture.root.update(cx, |root, cx| {
        root.pending_document_relocations.remove(&fixture.document);
        root.resume_pending_application_close(cx);
    });
    window.run_until_parked();
    cx.run_until_parked();
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "恢复 Deferred 关闭时缺少脏文档决定必须打开决定面"
    );
    window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.cancel_close_decision(window, cx).unwrap();
        });
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(!root.restart_after_close);
        assert!(root.pending_application_close.is_none());
    });
    assert!(!crate::app_shell::restart::take());

    // 普通关闭继续：选择丢弃并完成，不得重启。
    assert!(!window.simulate_close());
    window.run_until_parked();
    window.update(|window, cx| {
        fixture.root.update(cx, |root, cx| {
            root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
                .unwrap();
        });
    });
    window.run_until_parked();
    fixture.root.read_with(cx, |root, _| {
        assert!(root.close_completed);
    });
    assert!(
        !crate::app_shell::restart::take(),
        "取消后的普通关闭不得消费残留重启意图"
    );
}

/// DL-16：重启伴随关闭被拒绝时必须立即撤回意图。
#[gpui::test]
fn rejected_restart_after_close_clears_intent(cx: &mut TestAppContext) {
    crate::app_shell::clear_restart_request();
    let (root, mut window, _) = open_root(cx);
    root.update(cx, |root, _| {
        root.restart_after_close = true;
        root.force_exit_prompt =
            crate::app_shell::app_root::close_failure::ForceExitPrompt::Archiving;
    });
    let result =
        window.update(|window, cx| root.update(cx, |root, cx| root.request_close(window, cx)));
    assert!(matches!(result, CloseRequestResult::Rejected(_)));
    root.read_with(cx, |root, _| assert!(!root.restart_after_close));
    assert!(!crate::app_shell::restart::take());
}

/// DL-18：自定义根改路径/删除必须同步刷新已打开文档的只读态。
#[gpui::test]
fn custom_agent_root_change_and_removal_refresh_open_document_read_only(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let project_root = temp.path().join("project");
    let custom = temp.path().join("custom");
    let moved = temp.path().join("moved");
    std::fs::create_dir_all(&project_root).unwrap();
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::create_dir_all(&moved).unwrap();
    let file = custom.join("notes.txt");
    std::fs::write(&file, "notes\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(
        &root,
        &mut window,
        PROJECT_A,
        project_root.to_str().unwrap(),
    );
    let root_id =
        slterm_settings::AgentRootId::from_bytes(*uuid::Uuid::now_v7().as_bytes()).unwrap();
    let original = slterm_settings::AgentRoot::custom(
        root_id,
        "Custom".to_owned(),
        custom.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities {
        write: true,
        terminal: false,
    });
    let moved_root = slterm_settings::AgentRoot::custom(
        root_id,
        "Custom".to_owned(),
        moved.to_string_lossy().into_owned(),
    )
    .unwrap()
    .with_capabilities(slterm_settings::AgentRootCapabilities {
        write: true,
        terminal: false,
    });
    root.update(cx, |root, _| {
        root.replace_agent_global_dirs_for_test(Vec::new());
        root.replace_custom_agent_roots_for_test(vec![original.clone()]);
    });
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.handle_agent_files_open(file.clone(), window, cx);
        });
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    let document = loop {
        window.run_until_parked();
        if let Some(document) = root.read_with(cx, |root, _| {
            root.snapshot
                .documents()
                .find(|(_, location)| location.canonical_path() == &file)
                .map(|(id, _)| id)
        }) {
            break document;
        }
        assert!(Instant::now() < deadline, "等待自定义根文档打开超时");
        std::thread::sleep(Duration::from_millis(25));
    };
    root.read_with(cx, |root, _| {
        assert!(!root.documents.session(document).unwrap().is_read_only());
        assert!(root.document_write_allowed(document));
    });

    let (moved_registry, _, _) = crate::agent_root_service::build_agent_root_registry(
        &[],
        std::slice::from_ref(&moved_root),
    );
    root.update(cx, |root, cx| {
        root.apply_custom_agent_root_change(
            Vec::new(),
            vec![moved_root.clone()],
            moved_registry,
            Vec::new(),
            Vec::new(),
            cx,
        );
    });
    root.read_with(cx, |root, _| {
        let session = root.documents.session(document).unwrap();
        assert!(session.is_read_only(), "改路径后旧文档必须刷新为只读");
        assert!(!root.document_write_allowed(document));
    });

    let (restored_registry, _, _) =
        crate::agent_root_service::build_agent_root_registry(&[], std::slice::from_ref(&original));
    root.update(cx, |root, cx| {
        root.apply_custom_agent_root_change(
            Vec::new(),
            vec![original.clone()],
            restored_registry,
            Vec::new(),
            Vec::new(),
            cx,
        );
    });
    root.read_with(cx, |root, _| {
        assert!(!root.documents.session(document).unwrap().is_read_only());
        assert!(root.document_write_allowed(document));
    });

    let (empty_registry, _, _) = crate::agent_root_service::build_agent_root_registry(&[], &[]);
    root.update(cx, |root, cx| {
        root.apply_custom_agent_root_change(
            Vec::new(),
            Vec::new(),
            empty_registry,
            Vec::new(),
            Vec::new(),
            cx,
        );
    });
    root.read_with(cx, |root, _| {
        assert!(root.documents.session(document).unwrap().is_read_only());
        assert!(!root.document_write_allowed(document));
    });
}
