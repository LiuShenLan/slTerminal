use std::sync::mpsc::sync_channel;
use std::time::Duration;

use ropey::Rope;

use super::{SyntaxWorker, SyntaxWorkerError, WorkerObservation};
use crate::{DocumentId, LanguageId};

fn document_id() -> DocumentId {
    "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap()
}

#[test]
fn publish_in_progress_cannot_cross_a_hide_show_boundary() {
    let (entered_tx, entered_rx) = sync_channel(0);
    let (release_tx, release_rx) = sync_channel(0);
    let mut first_publish = true;
    let mut worker = SyntaxWorker::with_parse_observer(
        document_id(),
        LanguageId::Rust,
        Rope::from_str("fn main() {}\n"),
        0,
        move |event| {
            if first_publish && matches!(event, WorkerObservation::Publish { revision: 0 }) {
                first_publish = false;
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        },
    )
    .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    worker.set_visible(false).unwrap();
    worker.set_visible(true).unwrap();
    release_tx.send(()).unwrap();

    let parsed = worker.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(parsed.revision(), 0);
    assert_eq!(parsed.generation(), 2);
    worker.shutdown().unwrap();
}

#[test]
fn worker_rejects_stale_revisions_and_plain_text() {
    let text = Rope::from_str("fn main() {}\n");
    assert!(matches!(
        SyntaxWorker::new(document_id(), LanguageId::PlainText, text.clone(), 0),
        Err(SyntaxWorkerError::MissingGrammar)
    ));
    let mut worker = SyntaxWorker::new(document_id(), LanguageId::Rust, text.clone(), 1).unwrap();
    assert!(matches!(
        worker.edit(text, 1, Vec::new()),
        Err(SyntaxWorkerError::StaleRevision)
    ));
    worker.shutdown().unwrap();
}

#[test]
fn highlighter_rejects_query_parse_language_mismatch() {
    let highlighter = crate::SyntaxHighlighter::new(LanguageId::Rust).unwrap();
    assert!(matches!(
        highlighter.highlight_source(LanguageId::Markdown, "# title"),
        Err(crate::SyntaxWorkerError::LanguageMismatch)
    ));
}
