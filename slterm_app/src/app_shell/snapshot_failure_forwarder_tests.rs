//! 生产装配把快照去抖失败转成壳事件的接线证据。

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ropey::Rope;
use slterm_document::{
    DocumentId, DocumentMetadata, DocumentRegistry, EditOrigin, EditTransaction, MergePolicy,
    TextEdit, TextStateId,
};
use slterm_path::{AppPaths, CanonicalPath, ResolvedPath};

use super::{SHELL_EVENT_CAPACITY, SltermShellEvent, take_snapshot_failure_forwarder};
use crate::persistence::document_snapshot::envelope::DocumentSnapshot;
use crate::persistence::document_snapshot::writer::DocumentSnapshotWriter;

#[test]
fn document_snapshot_failure_is_forwarded_to_shell_event() {
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
    let (events, event_rx) = mpsc::sync_channel(SHELL_EVENT_CAPACITY);
    let mut writer = DocumentSnapshotWriter::start_with_quota(&paths, 4).unwrap();
    let forwarder = take_snapshot_failure_forwarder(&mut writer, events)
        .expect("生产装配必须取走失败接收端并启动转发线程");
    assert!(
        writer.take_failures().is_none(),
        "失败接收端只能移交给转发线程一次"
    );
    let id = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e20").unwrap();
    let initial_state = TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap();
    let edited_state = TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap();
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            id,
            ResolvedPath::new(CanonicalPath::new("D:/work/file.txt").unwrap(), None),
            Rope::from_str("disk"),
            initial_state,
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
                edits: vec![TextEdit::new(0..4, "draft")],
                origin: EditOrigin::UserInput,
                merge_policy: MergePolicy::Disallowed,
            },
            edited_state,
            Instant::now(),
        )
        .unwrap();
    let snapshot = DocumentSnapshot::capture(registry.session(id).unwrap(), "run-test").unwrap();
    let client = writer.client();
    client.write(&snapshot, &BTreeSet::from([id])).unwrap();

    assert!(matches!(
        event_rx.recv_timeout(Duration::from_secs(3)),
        Ok(SltermShellEvent::DocumentSnapshotWriteFailed)
    ));
    let _ = writer.shutdown();
    drop(writer);
    forwarder.join().unwrap();
}
