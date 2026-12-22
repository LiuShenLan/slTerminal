//! 真实快照文件、配额与删除边界的自动化证据。

use std::collections::BTreeSet;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Instant;

use ropey::Rope;
use slterm_document::{
    DocumentId, DocumentMetadata, DocumentRegistry, DocumentSaveReceipt, EditOrigin,
    EditTransaction, MergePolicy, PageIndex, PagedLineIndex, PagedSource, TextEdit, TextStateId,
};
use slterm_path::{AppPaths, CanonicalPath, ResolvedPath};
use slterm_workspace::{
    CloseDecision, CloseIntent, CloseObject, CloseScope, CloseTarget, ProjectRegistry,
    ProjectSnapshot,
};

use super::envelope::{DocumentSnapshot, SnapshotCaptureError, SnapshotStoreError};
use super::recovery::DocumentSnapshotRecoverer;
use super::store::DocumentSnapshotStore;
use super::writer::{DocumentSnapshotClient, DocumentSnapshotWriter, SnapshotFlushReport};
use crate::persistence::close::{CloseCommitStatus, PersistedCloseIntent};
use crate::persistence::metadata::RunMarker;
use crate::persistence::startup::recovery::SnapshotRecoverer;
use crate::persistence::test_support::app_paths;
use crate::persistence::workspace::WorkspaceDatabase;
use crate::platform::document_paths::DocumentPathResolver;

fn id(document: char) -> DocumentId {
    DocumentId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e{document}0")).unwrap()
}

fn state(document: char, revision: char) -> TextStateId {
    TextStateId::from_str(&format!(
        "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f{document}{revision}"
    ))
    .unwrap()
}

fn registry(document: char, baseline: &str) -> (DocumentRegistry, DocumentId) {
    let id = id(document);
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            id,
            ResolvedPath::new(
                CanonicalPath::new(format!("D:/work/{document}.txt")).unwrap(),
                None,
            ),
            Rope::from_str(baseline),
            state(document, '0'),
            Arc::from(baseline.as_bytes()),
            DocumentMetadata::default(),
        )
        .unwrap();
    (registry, id)
}

fn edit(registry: &mut DocumentRegistry, id: DocumentId, document: char, text: &str) {
    let end = registry.session(id).unwrap().text().unwrap().len();
    let next_revision = registry.session(id).unwrap().text_revision() + 1;
    let revision = char::from_digit(next_revision as u32, 10).unwrap();
    registry
        .apply(
            EditTransaction {
                expected_text: None,
                document_id: id,
                expected_text_revision: registry.session(id).unwrap().text_revision(),
                edits: vec![TextEdit::new(0..end, text)],
                origin: EditOrigin::UserInput,
                merge_policy: MergePolicy::Disallowed,
            },
            state(document, revision),
            Instant::now(),
        )
        .unwrap();
}

fn snapshot(document: char, text: &str) -> (DocumentRegistry, DocumentSnapshot) {
    let (mut registry, id) = registry(document, "disk");
    edit(&mut registry, id, document, text);
    let snapshot = DocumentSnapshot::capture(registry.session(id).unwrap(), "run-test").unwrap();
    (registry, snapshot)
}

fn store(temp: &tempfile::TempDir, quota: u64) -> DocumentSnapshotStore {
    let mut store = DocumentSnapshotStore::new(&app_paths(temp));
    store.total_quota = quota;
    store
}

fn protected(documents: &[DocumentId]) -> BTreeSet<DocumentId> {
    documents.iter().copied().collect()
}

fn project_file(temp: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("file.txt");
    (root, file)
}

fn lexical_location(path: &std::path::Path) -> ResolvedPath {
    ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap(),
        None,
    )
}

fn snapshot_text(store: &DocumentSnapshotStore, id: DocumentId) -> String {
    store.read(id).unwrap().unwrap().text().to_owned()
}

fn write_snapshot(store: &mut DocumentSnapshotStore, snapshot: &DocumentSnapshot) {
    store
        .write(snapshot, &protected(&[snapshot.document_id()]))
        .unwrap();
}

fn write_snapshot_protected(
    store: &mut DocumentSnapshotStore,
    snapshot: &DocumentSnapshot,
    documents: &[DocumentId],
) {
    store.write(snapshot, &protected(documents)).unwrap();
}

fn flush(client: &DocumentSnapshotClient) -> SnapshotFlushReport {
    client
        .flush()
        .unwrap()
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
}

fn recover_fixture(
    temp: &tempfile::TempDir,
    layout: &ProjectSnapshot,
    snapshots: &[&DocumentSnapshot],
) -> (DocumentSnapshotStore, DocumentSnapshotRecoverer) {
    let paths = app_paths(temp);
    let mut store = DocumentSnapshotStore::new(&paths);
    for snapshot in snapshots {
        write_snapshot(&mut store, snapshot);
    }
    let mut recoverer = super::recovery::DocumentSnapshotRecoverer::new(&paths);
    SnapshotRecoverer::recover(&mut recoverer, layout).unwrap();
    (store, recoverer)
}

fn registry_session_text(registry: &DocumentRegistry, document: DocumentId) -> String {
    registry
        .session(document)
        .unwrap()
        .text()
        .unwrap()
        .to_string()
}

fn session_text(recoverer: &DocumentSnapshotRecoverer, document: DocumentId) -> String {
    recoverer
        .registry()
        .session(document)
        .unwrap()
        .text()
        .unwrap()
        .to_string()
}

fn reauthorize(
    recoverer: &mut DocumentSnapshotRecoverer,
    document: DocumentId,
) -> (ResolvedPath, DocumentRegistry) {
    let (location, grant) = recoverer.prepare_reauthorize(document).unwrap();
    let prepared = super::recovery::read_reauthorized_document(&location, grant).unwrap();
    let mut registry = recoverer.take_registry();
    recoverer
        .finish_reauthorize(&mut registry, document, prepared)
        .unwrap();
    (location, registry)
}

fn close(id: DocumentId, status: CloseCommitStatus) -> PersistedCloseIntent {
    PersistedCloseIntent {
        save_completed: false,
        close_id: "close-snapshot".to_owned(),
        scope: CloseScope::ApplicationExit,
        store_epoch: "epoch-test".to_owned(),
        intent: CloseIntent::new(
            vec![CloseObject {
                id: CloseTarget::Document(id),
                generation: 0,
                decision: CloseDecision::Discard,
            }],
            [7; 32],
        )
        .unwrap(),
        commit_status: status,
    }
}

#[test]
fn snapshot_envelope_round_trip_and_rejects_damage() {
    let (_registry, snapshot) = snapshot('a', "中文\ndraft\n");
    let encoded = snapshot.encode().unwrap();
    assert!(encoded.starts_with(b"SLTSNAP1"));
    assert_eq!(DocumentSnapshot::decode(&encoded).unwrap(), snapshot);

    let mut wrong_hash = encoded.clone();
    *wrong_hash.last_mut().unwrap() ^= 1;
    assert!(DocumentSnapshot::decode(&wrong_hash).is_err());
    let mut wrong_length = encoded.clone();
    wrong_length[20..28].copy_from_slice(&1_u64.to_le_bytes());
    assert!(DocumentSnapshot::decode(&wrong_length).is_err());
    assert!(DocumentSnapshot::decode(&encoded[..encoded.len() - 1]).is_err());
}

#[test]
fn snapshot_quota_does_not_evict_dirty() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp, 12);
    let (_registry_a, a) = snapshot('a', "aaaaaa");
    let (_registry_b, b) = snapshot('b', "bbbbbb");
    let (_registry_c, c) = snapshot('c', "cccccc");
    write_snapshot(&mut store, &a);
    write_snapshot_protected(&mut store, &b, &[a.document_id(), b.document_id()]);

    assert_eq!(
        store.write(
            &c,
            &protected(&[a.document_id(), b.document_id(), c.document_id()])
        ),
        Err(SnapshotStoreError::QuotaExceeded)
    );
    assert!(store.read(a.document_id()).unwrap().is_some());
    assert!(store.read(b.document_id()).unwrap().is_some());
    assert!(store.read(c.document_id()).unwrap().is_none());

    write_snapshot_protected(&mut store, &c, &[a.document_id(), c.document_id()]);
    assert!(store.read(a.document_id()).unwrap().is_some());
    assert!(store.read(b.document_id()).unwrap().is_none());
    assert!(store.read(c.document_id()).unwrap().is_some());
}

#[test]
fn snapshot_is_deleted_only_after_clean_or_committed_close() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp, 1024);
    let (mut registry, snapshot) = snapshot('a', "draft");
    let id = snapshot.document_id();
    store.write(&snapshot, &protected(&[id])).unwrap();
    store.reconcile(registry.session(id).unwrap()).unwrap();
    assert!(store.read(id).unwrap().is_some());

    let request = registry.begin_save(id, 0).unwrap();
    registry
        .complete_save(DocumentSaveReceipt::new(
            request,
            Arc::from(b"draft".as_slice()),
            None,
        ))
        .unwrap();
    store.reconcile(registry.session(id).unwrap()).unwrap();
    assert!(store.read(id).unwrap().is_none());

    edit(&mut registry, id, 'a', "second");
    let snapshot = DocumentSnapshot::capture(registry.session(id).unwrap(), "run-test").unwrap();
    store.write(&snapshot, &protected(&[id])).unwrap();
    assert_eq!(
        registry.undo(id),
        Ok(slterm_document::EditApplyOutcome::Applied)
    );
    store.reconcile(registry.session(id).unwrap()).unwrap();
    assert!(store.read(id).unwrap().is_none());

    edit(&mut registry, id, 'a', "third");
    let snapshot = DocumentSnapshot::capture(registry.session(id).unwrap(), "run-test").unwrap();
    store.write(&snapshot, &protected(&[id])).unwrap();
    assert_eq!(
        store.delete_closed(id, &close(id, CloseCommitStatus::Collected)),
        Err(SnapshotStoreError::CloseNotCommitted)
    );
    assert!(store.read(id).unwrap().is_some());
    store
        .delete_closed(id, &close(id, CloseCommitStatus::StateCommitted))
        .unwrap();
    assert!(store.read(id).unwrap().is_none());
}

#[test]
fn corrupt_snapshot_is_preserved_for_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = store(&temp, 1024);
    let (_registry, snapshot) = snapshot('a', "draft");
    let id = snapshot.document_id();
    store.write(&snapshot, &protected(&[id])).unwrap();
    let path = temp
        .path()
        .join("local/snapshots")
        .join(format!("{id}.snap"));
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, bytes).unwrap();

    assert_eq!(
        store.delete_closed(id, &close(id, CloseCommitStatus::StateCommitted)),
        Err(SnapshotStoreError::Corrupt)
    );
    assert!(path.exists());
}

#[test]
fn snapshot_delete_commit_boundary_crash() {
    const TEST: &str =
        "persistence::document_snapshot::tests::snapshot_delete_commit_boundary_crash";
    const ROOT: &str = "SLTERM_SNAPSHOT_CRASH_ROOT";
    const PHASE: &str = "SLTERM_SNAPSHOT_CRASH_PHASE";
    if let Ok(root) = std::env::var(ROOT) {
        let root = std::path::PathBuf::from(root);
        let paths = AppPaths::new(root.join("config"), root.join("local")).unwrap();
        let phase = std::env::var(PHASE).unwrap();
        let (_registry, snapshot) = snapshot('a', "draft");
        let id = snapshot.document_id();
        let mut snapshots = DocumentSnapshotStore::new(&paths);
        snapshots.write(&snapshot, &protected(&[id])).unwrap();
        let mut database = WorkspaceDatabase::open(&paths).unwrap();
        let run = database
            .begin_run(
                "epoch-test",
                RunMarker {
                    run_id: "run-snapshot-crash".to_owned(),
                    process_id: std::process::id(),
                    process_created_at_ms: 1,
                },
            )
            .unwrap();
        let mut close = close(id, CloseCommitStatus::Collected);
        close.store_epoch = run.current.store_epoch;
        let close = database
            .commit_close_intent(
                &ProjectSnapshot::restore(ProjectRegistry::new(), Vec::new()).unwrap(),
                &close,
            )
            .unwrap();
        if phase == "after" {
            snapshots.delete_closed(id, &close).unwrap();
        }
        // 已收到真实 SQLite 提交回执；跳过全部析构与正常退出链。
        std::process::exit(0);
    }

    for phase in ["before", "after"] {
        let temp = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--test-threads=1"])
            .env(ROOT, temp.path())
            .env(PHASE, phase)
            .status()
            .unwrap();
        assert!(status.success());
        let paths = app_paths(&temp);
        let snapshots = DocumentSnapshotStore::new(&paths);
        let id = id('a');
        assert_eq!(snapshots.read(id).unwrap().is_some(), phase == "before");
        let mut database = WorkspaceDatabase::open(&paths).unwrap();
        let close = database
            .load_close_intent("close-snapshot")
            .unwrap()
            .unwrap();
        assert_eq!(close.commit_status, CloseCommitStatus::StateCommitted);
    }
}

fn recovered_layout(
    project_root: &std::path::Path,
    document: DocumentId,
    location: ResolvedPath,
) -> ProjectSnapshot {
    let project =
        slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a").unwrap();
    let group =
        slterm_workspace::PanelGroupId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a").unwrap();
    let mut projects = ProjectRegistry::new();
    projects
        .add_project(
            project,
            CanonicalPath::new(dunce::canonicalize(project_root).unwrap()).unwrap(),
        )
        .unwrap();
    ProjectSnapshot::restore(projects, Vec::new())
        .unwrap()
        .with_opened_document(project, group, document, location)
        .unwrap()
        .0
}

fn recovered_pair_layout(
    root: &std::path::Path,
    old_id: DocumentId,
    old_location: ResolvedPath,
    new_id: DocumentId,
    new_location: ResolvedPath,
) -> ProjectSnapshot {
    let layout = recovered_layout(root, old_id, old_location);
    layout
        .with_opened_document(
            slterm_workspace::ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0a2a").unwrap(),
            slterm_workspace::PanelGroupId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0b2a")
                .unwrap(),
            new_id,
            new_location,
        )
        .unwrap()
        .0
}

fn snapshot_at(
    document: char,
    path: &std::path::Path,
    disk: &str,
    draft: &str,
) -> DocumentSnapshot {
    snapshot_at_encoding(document, path, disk, draft, None)
}

fn snapshot_at_encoding(
    document: char,
    path: &std::path::Path,
    disk: &str,
    draft: &str,
    requested: Option<slterm_document::DocumentEncoding>,
) -> DocumentSnapshot {
    let bytes = requested.map_or_else(
        || disk.as_bytes().to_vec(),
        |encoding| {
            slterm_document::TextEncoding {
                encoding,
                bom: false,
                line_ending: slterm_document::LineEnding::Lf,
                trailing_newline: disk.ends_with('\n'),
            }
            .encode(disk)
            .unwrap()
        },
    );
    std::fs::write(path, &bytes).unwrap();
    let location = location_of(path);
    let total_bytes = bytes.len() as u64;
    let slterm_document::DocumentContent::Editable(decoded) =
        slterm_document::DocumentContent::decode(bytes, total_bytes, requested)
    else {
        panic!("测试基线必须可编辑")
    };
    let id = id(document);
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            id,
            location,
            Rope::from_str(&decoded.text),
            state(document, '0'),
            decoded.disk_baseline,
            DocumentMetadata {
                encoding: decoded.encoding,
                read_only: false,
            },
        )
        .unwrap();
    edit(&mut registry, id, document, draft);
    DocumentSnapshot::capture(registry.session(id).unwrap(), "run-recovery").unwrap()
}

fn location_of(path: &std::path::Path) -> ResolvedPath {
    ResolvedPath::new(
        CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap(),
        Some(crate::atomic_file::file_identity(&std::fs::File::open(path).unwrap()).unwrap()),
    )
}

#[test]
fn snapshot_disk_change_preserves_draft_and_conflict() {
    let temp = tempfile::tempdir().unwrap();
    let (root, file) = project_file(&temp);
    let snapshot = snapshot_at('a', &file, "disk\n", "draft\n");
    std::fs::write(&file, "external\n").unwrap();
    let location = lexical_location(&file);
    let layout = recovered_layout(&root, snapshot.document_id(), location);
    let (store, recoverer) = recover_fixture(&temp, &layout, &[&snapshot]);

    let session = recoverer
        .registry()
        .session(snapshot.document_id())
        .unwrap();
    assert!(session.is_dirty());
    assert_eq!(session.text().unwrap().to_string(), "draft\n");
    assert_eq!(session.disk_baseline().as_ref(), b"external\n");
    assert_eq!(
        session.external_conflict().unwrap().kind(),
        slterm_document::ExternalConflictKind::Modified
    );
    assert!(store.read(snapshot.document_id()).unwrap().is_some());
}

#[test]
fn outside_snapshot_recovery_marks_requires_authorization() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let location = ResolvedPath::new(
        CanonicalPath::new(temp.path().join("missing.txt")).unwrap(),
        None,
    );
    let document = id('a');
    let layout = recovered_layout(&root, document, location);
    let (_store, recoverer) = recover_fixture(&temp, &layout, &[]);

    assert!(recoverer.registry().session(document).is_none());
    assert!(recoverer.requires_authorization(document));
    assert_eq!(recoverer.layout(), &layout);
}

#[test]
fn clean_paged_and_oversized_documents_have_no_snapshot() {
    let (clean_registry, id) = registry('a', "disk");
    assert_eq!(
        DocumentSnapshot::capture(clean_registry.session(id).unwrap(), "run-test"),
        Err(SnapshotCaptureError::NotDirty)
    );

    let mut paged = DocumentRegistry::new();
    paged
        .open(
            id,
            ResolvedPath::new(CanonicalPath::new("D:/work/paged.txt").unwrap(), None),
            PagedSource::new(
                PageIndex::new(0, Vec::new()).unwrap(),
                [0; 32],
                PagedLineIndex::from_page_stats(&[]),
            ),
            state('a', '0'),
            Arc::default(),
            DocumentMetadata {
                read_only: true,
                ..DocumentMetadata::default()
            },
        )
        .unwrap();
    assert_eq!(
        DocumentSnapshot::capture(paged.session(id).unwrap(), "run-test"),
        Err(SnapshotCaptureError::ReadOnly)
    );

    let (mut registry, id) = registry('a', "disk");
    edit(&mut registry, id, 'a', &"x".repeat((64 * 1024 * 1024) + 1));
    assert_eq!(
        DocumentSnapshot::capture(registry.session(id).unwrap(), "run-test"),
        Err(SnapshotCaptureError::BodyTooLarge)
    );
}

struct DeniedResolver;

impl DocumentPathResolver for DeniedResolver {
    fn resolve(&self, _lexical: &CanonicalPath) -> std::io::Result<ResolvedPath> {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "injected permission denied",
        ))
    }
}

/// 读盘 PermissionDenied 进入待授权状态时也必须登记基线以检测后续变化。
#[test]
fn permission_denied_snapshot_authorization_detects_disk_changes() {
    let temp = tempfile::tempdir().unwrap();
    let (root, file) = project_file(&temp);
    let snapshot = snapshot_at('a', &file, "disk", "draft");
    let location = location_of(&file);
    let layout = recovered_layout(&root, snapshot.document_id(), location);
    let paths = app_paths(&temp);
    let mut store = DocumentSnapshotStore::new(&paths);
    write_snapshot(&mut store, &snapshot);
    let mut recoverer = super::recovery::DocumentSnapshotRecoverer::new_with_resolver(
        &paths,
        Arc::new(DeniedResolver),
    );

    SnapshotRecoverer::recover(&mut recoverer, &layout).unwrap();

    let session = recoverer
        .registry()
        .session(snapshot.document_id())
        .unwrap();
    assert_eq!(session.text().unwrap().to_string(), "draft");
    assert!(session.is_read_revoked());
    assert!(recoverer.requires_authorization(snapshot.document_id()));
    std::fs::write(&file, "changed").unwrap();
    let (_, registry) = reauthorize(&mut recoverer, snapshot.document_id());
    assert_eq!(
        registry
            .session(snapshot.document_id())
            .unwrap()
            .external_conflict()
            .unwrap()
            .kind(),
        slterm_document::ExternalConflictKind::Modified,
        "PermissionDenied 恢复的待授权快照必须保留磁盘变化检测"
    );
}

/// 超过原命令队列容量的写入与关闭删除必须全部保留，不得静默丢失恢复职责。
#[test]
fn snapshot_writer_retains_all_updates_beyond_command_capacity() {
    let temp = tempfile::tempdir().unwrap();
    let paths = app_paths(&temp);
    let mut writer = DocumentSnapshotWriter::start(&paths).unwrap();
    let client = writer.client();
    let mut snapshots = Vec::new();
    for index in 0..80_u32 {
        let id =
            DocumentId::from_str(&format!("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d{index:04x}")).unwrap();
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                ResolvedPath::new(
                    CanonicalPath::new(format!("D:/work/{index}.txt")).unwrap(),
                    None,
                ),
                Rope::from_str("disk"),
                state('a', '0'),
                Arc::from(b"disk".as_slice()),
                DocumentMetadata::default(),
            )
            .unwrap();
        registry
            .apply(
                EditTransaction {
                    expected_text: None,
                    document_id: id,
                    expected_text_revision: 0,
                    edits: vec![TextEdit::new(0..4, format!("draft-{index}"))],
                    origin: EditOrigin::UserInput,
                    merge_policy: MergePolicy::Disallowed,
                },
                state('a', '1'),
                Instant::now(),
            )
            .unwrap();
        let snapshot =
            DocumentSnapshot::capture(registry.session(id).unwrap(), "run-burst").unwrap();
        client.write(&snapshot, &protected(&[id])).unwrap();
        snapshots.push(snapshot);
    }
    let report = flush(&client);
    assert!(report.failures().is_empty(), "{report:?}");
    let store = DocumentSnapshotStore::new(&paths);
    for snapshot in &snapshots {
        assert_eq!(
            snapshot_text(&store, snapshot.document_id()),
            snapshot.text()
        );
    }
    for snapshot in &snapshots {
        client
            .delete_closed(
                snapshot.document_id(),
                &close(snapshot.document_id(), CloseCommitStatus::StateCommitted),
            )
            .unwrap();
    }
    let report = flush(&client);
    assert!(report.failures().is_empty(), "{report:?}");
    for snapshot in &snapshots {
        assert!(store.read(snapshot.document_id()).unwrap().is_none());
    }
    writer.shutdown().unwrap();
}
