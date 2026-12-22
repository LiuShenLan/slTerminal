//! 关闭与文档生命周期隐式不变量回归：快照对账、自动保存闸门、代次校验与重启绑定。

use std::time::{Duration, Instant};

use super::*;
use crate::app_shell::text_view::DocumentTextView;
use crate::persistence::document_snapshot::writer::DocumentSnapshotWriter;
use slterm_workspace::CloseDecision;

struct EditorFixture {
    _temp: tempfile::TempDir,
    _runtime: Option<WorkspaceWriterRuntime>,
    root: Entity<AppRoot>,
    window: VisualTestContext,
    file: CanonicalPath,
    document: slterm_document::DocumentId,
    editor: Entity<DocumentTextView>,
}

fn editor_fixture(cx: &mut TestAppContext, with_writer: bool) -> EditorFixture {
    let temp = tempfile::tempdir().unwrap();
    let project = temp_project_dir(&temp, "project");
    let file = project.join("note.txt");
    std::fs::write(&file, "old\n").unwrap();
    let file = CanonicalPath::new(dunce::canonicalize(&file).unwrap()).unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (root, mut window, runtime) = if with_writer {
        let (root, window, _, runtime) = load_persistent_root(cx, &paths);
        (root, window, Some(runtime))
    } else {
        let (root, window, _) = open_root(cx);
        (root, window, None)
    };
    add_project(&root, &mut window, PROJECT_A, &project);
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
        _runtime: runtime,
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
        replace_editor_range(&editor, &mut self.window, Some(0..0), text);
    }

    fn view(&self) -> ViewKey {
        ViewKey::Editor {
            project_id: project_id(PROJECT_A),
            document_id: self.document,
        }
    }

    fn close(&mut self, decisions: BTreeMap<slterm_document::DocumentId, CloseDecision>) {
        let view = self.view();
        entity_update(&mut self.window, &self.root, |root, window, cx| {
            root.close_view_from_request(view, decisions, false, window, cx)
                .unwrap();
        });
    }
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
    let project = temp_project_dir(&temp, "project");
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
    add_project(&root, &mut window, PROJECT_A, &project);
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file.clone());
    let (document, editor) = root.read_with(cx, |root, cx| {
        let document = root.snapshot().documents().next().unwrap().0;
        let editor = project_editor_in(root, PROJECT_A, cx);
        (document, editor)
    });
    replace_editor_range(&editor, &mut window, Some(0..0), "draft ");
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
    root_update(&mut window, &root, |root, window, cx| {
        root.save_document_explicit(document, window, cx);
    });
    draw_frame(&mut window);
    assert!(root.read_with(cx, |root, _| root.save_conflict.is_some()));

    root_update(&mut window, &root, |root, window, cx| {
        root.reload_conflicted_document(window, cx);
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

/// DL-14：决定面打开后经空闲阈值仍不得触发自动保存；取消后恢复。
#[gpui::test]
fn close_decision_blocks_autosave_until_cancelled(cx: &mut TestAppContext) {
    let mut fixture = editor_fixture(cx, false);
    set_autosave(cx, true);
    fixture.edit("draft ");
    fixture.close(BTreeMap::new());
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

    entity_update(&mut fixture.window, &fixture.root, |root, window, cx| {
        root.cancel_close_decision(window, cx).unwrap();
        root.document_autosave
            .on_edit(fixture.document, Instant::now() - Duration::from_secs(2));
        root.poll_document_autosave(cx);
    });
    fixture.window.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fixture.file.as_path()).unwrap(),
        "draft old\n",
        "取消决定面后自动保存必须恢复"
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
    let view = fixture.view();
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
