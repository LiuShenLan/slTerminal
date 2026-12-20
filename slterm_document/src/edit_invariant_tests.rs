//! 编辑/保存/恢复不变量回归测试。

#[cfg(test)]
mod invariant_regression_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ropey::Rope;
    use slterm_path::CanonicalPath;

    use crate::{
        DocumentId, DocumentMetadata, DocumentOpenOutcome, DocumentRegistry, EditApplyOutcome,
        EditOrigin, EditTransaction, EditTransactionError, MergePolicy, TextEdit, TextStateId,
    };

    const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
    const DOCUMENT_OTHER: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2b";
    const STATE_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
    const STATE_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
    const STATE_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
    const STATE_D: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d";

    fn state(text: &str) -> TextStateId {
        text.parse().unwrap()
    }

    fn document(text: &str) -> (DocumentRegistry, DocumentId) {
        let id = DOCUMENT.parse().unwrap();
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                slterm_path::ResolvedPath::new(
                    CanonicalPath::new("D:/work/file.txt").unwrap(),
                    None,
                ),
                Rope::from_str(text),
                state(STATE_A),
                Arc::from(text.as_bytes()),
                DocumentMetadata::default(),
            )
            .unwrap();
        (registry, id)
    }

    fn transaction(id: DocumentId, revision: u64, edits: Vec<TextEdit>) -> EditTransaction {
        EditTransaction {
            expected_text: None,
            document_id: id,
            expected_text_revision: revision,
            edits,
            origin: EditOrigin::UserInput,
            merge_policy: MergePolicy::Adjacent,
        }
    }

    fn text(registry: &DocumentRegistry, id: DocumentId) -> String {
        registry.session(id).unwrap().text().unwrap().to_string()
    }

    #[test]
    fn undo_and_redo_reject_read_only_sessions_without_mutation() {
        let (mut registry, id) = document("a");
        assert_eq!(
            registry.apply(
                transaction(id, 0, vec![TextEdit::new(1..1, "b")]),
                state(STATE_B),
                Instant::now(),
            ),
            Ok(EditApplyOutcome::Applied)
        );
        assert_eq!(registry.undo(id), Ok(EditApplyOutcome::Applied));
        assert_eq!(text(&registry, id), "a");
        registry.set_manual_read_only(id, true).unwrap();
        assert_eq!(registry.redo(id), Err(EditTransactionError::ReadOnly));
        assert_eq!(registry.undo(id), Err(EditTransactionError::ReadOnly));
        assert_eq!(text(&registry, id), "a");

        let (mut registry, id) = document("a");
        registry.set_capability_read_only(id, true).unwrap();
        assert_eq!(registry.undo(id), Err(EditTransactionError::ReadOnly));
        assert_eq!(registry.redo(id), Err(EditTransactionError::ReadOnly));
    }

    #[test]
    fn line_ending_change_breaks_adjacent_undo_merge() {
        let (mut registry, id) = document("a");
        let at = Instant::now();
        assert_eq!(
            registry.apply(
                transaction(id, 0, vec![TextEdit::new(0..0, "x")]),
                state(STATE_B),
                at,
            ),
            Ok(EditApplyOutcome::Applied)
        );
        registry.set_line_ending(id, crate::LineEnding::Lf).unwrap();
        assert_eq!(
            registry.apply(
                transaction(id, 1, vec![TextEdit::new(1..1, "y")]),
                state(STATE_C),
                at + Duration::from_millis(100),
            ),
            Ok(EditApplyOutcome::Applied)
        );
        assert_eq!(text(&registry, id), "xya");
        assert_eq!(registry.undo(id), Ok(EditApplyOutcome::Applied));
        assert_eq!(text(&registry, id), "xa");
    }

    #[test]
    fn reload_syncs_saved_encoding_and_keeps_reloaded_document_clean() {
        let (mut registry, id) = document("old");
        let request = registry.external_request(id, 0).unwrap();
        let location = request.location().clone();
        let mut metadata = DocumentMetadata::default();
        metadata.encoding.line_ending = crate::LineEnding::Lf;
        registry
            .apply_external(
                crate::DocumentExternalChange::Reload {
                    request,
                    content: crate::DocumentBody::Editable(Rope::from_str("old")),
                    disk_baseline: Arc::from(b"old".as_slice()),
                    metadata,
                    location,
                    new_state: state(STATE_B),
                },
                Instant::now(),
            )
            .unwrap();
        let session = registry.session(id).unwrap();
        assert_eq!(session.encoding().line_ending, crate::LineEnding::Lf);
        assert!(!session.is_dirty(), "干净重载不得因编码事实变脏");
    }

    #[test]
    fn force_reload_with_equal_text_still_discards_undo_history() {
        let (mut registry, id) = document("same");
        assert_eq!(
            registry.apply(
                transaction(id, 0, vec![TextEdit::new(4..4, "!")]),
                state(STATE_B),
                Instant::now(),
            ),
            Ok(EditApplyOutcome::Applied)
        );
        assert_eq!(text(&registry, id), "same!");
        let request = registry.external_request(id, 0).unwrap();
        let location = request.location().clone();
        registry
            .force_reload(
                crate::DocumentExternalChange::Reload {
                    request,
                    content: crate::DocumentBody::Editable(Rope::from_str("same!")),
                    disk_baseline: Arc::from(b"same!".as_slice()),
                    metadata: DocumentMetadata::default(),
                    location,
                    new_state: state(STATE_D),
                },
                Instant::now(),
            )
            .unwrap();
        assert_eq!(registry.undo(id), Ok(EditApplyOutcome::Unchanged));
        assert_eq!(text(&registry, id), "same!");
    }

    #[test]
    fn relocated_does_not_clear_conflict_or_accept_stale_requests() {
        let (mut registry, id) = document("local");
        let request = registry.external_request(id, 0).unwrap();
        registry
            .apply_external(
                crate::DocumentExternalChange::Deleted(request.clone()),
                Instant::now(),
            )
            .unwrap();
        assert!(registry.session(id).unwrap().external_conflict().is_some());
        let relocated = slterm_path::ResolvedPath::new(
            CanonicalPath::new("D:/work/renamed.txt").unwrap(),
            None,
        );
        assert_eq!(
            registry.apply_external(
                crate::DocumentExternalChange::Relocated {
                    request,
                    location: relocated.clone(),
                },
                Instant::now(),
            ),
            Err(crate::ExternalChangeError::StaleExternalChange)
        );
        let fresh = registry.external_request(id, 0).unwrap();
        registry
            .apply_external(
                crate::DocumentExternalChange::Relocated {
                    request: fresh,
                    location: relocated,
                },
                Instant::now(),
            )
            .unwrap();
        assert!(registry.session(id).unwrap().external_conflict().is_some());
    }

    #[test]
    fn alias_identity_backfill_preserves_lexical_and_link_metadata() {
        use slterm_path::{FileIdentity, ResolvedPath};

        let identity = FileIdentity { volume: 3, file: 9 };
        let canonical = CanonicalPath::new("D:/work/file.txt").unwrap();
        let lexical = CanonicalPath::new("D:/work/link-entry.txt").unwrap();
        let origin = CanonicalPath::new("D:/work/link-dir").unwrap();
        let location = ResolvedPath::new(canonical.clone(), None)
            .with_lexical(lexical.clone())
            .with_link_origin(origin.clone());
        let id = DOCUMENT.parse().unwrap();
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                location,
                Rope::from_str("text"),
                state(STATE_A),
                Arc::from(b"text".as_slice()),
                DocumentMetadata::default(),
            )
            .unwrap();
        let other: DocumentId = DOCUMENT_OTHER.parse().unwrap();
        let outcome = registry
            .open(
                other,
                ResolvedPath::new(canonical, Some(identity)),
                Rope::from_str("text"),
                state(STATE_B),
                Arc::from(b"text".as_slice()),
                DocumentMetadata::default(),
            )
            .unwrap();
        assert_eq!(outcome, (id, DocumentOpenOutcome::Existing));
        let location = registry.session(id).unwrap().location();
        assert_eq!(location.file_identity(), Some(identity));
        assert_eq!(location.lexical_path(), Some(&lexical));
        assert_eq!(location.link_origin(), Some(&origin));
    }
}

#[cfg(test)]
mod document_state_invariant_tests {
    use std::sync::Arc;
    use std::time::Instant;

    use ropey::Rope;
    use slterm_path::{CanonicalPath, FileIdentity, ResolvedPath};

    use crate::{
        DocumentId, DocumentMetadata, DocumentRecovery, DocumentRegistry, DocumentSaveReceipt,
        EditOrigin, EditTransaction, EditTransactionError, LineEnding, MergePolicy,
        ReauthorizationError, SaveTransactionError, TextEdit, TextStateId,
    };

    const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
    const DOCUMENT_OTHER: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2b";
    const STATE_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
    const STATE_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
    const STATE_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";

    fn state(text: &str) -> TextStateId {
        text.parse().unwrap()
    }

    fn path(text: &str) -> CanonicalPath {
        CanonicalPath::new(text).unwrap()
    }

    fn location(path_text: &str, file: Option<u128>) -> ResolvedPath {
        ResolvedPath::new(
            path(path_text),
            file.map(|file| FileIdentity { volume: 7, file }),
        )
    }

    fn open(
        registry: &mut DocumentRegistry,
        id: &str,
        location: ResolvedPath,
        text: &str,
        state_text: &str,
    ) {
        registry
            .open(
                id.parse::<DocumentId>().unwrap(),
                location,
                Rope::from_str(text),
                state(state_text),
                Arc::from(text.as_bytes()),
                DocumentMetadata::default(),
            )
            .unwrap();
    }

    #[test]
    fn editable_text_rejects_and_normalizes_carriage_returns() {
        let (mut registry, id) = (
            DocumentRegistry::new(),
            DOCUMENT.parse::<DocumentId>().unwrap(),
        );
        open(
            &mut registry,
            DOCUMENT,
            location("D:/work/file.txt", None),
            "a\r\nb\rc",
            STATE_A,
        );
        assert_eq!(
            registry.session(id).unwrap().text().unwrap().to_string(),
            "a\nb\nc"
        );
        let transaction = EditTransaction {
            expected_text: None,
            document_id: id,
            expected_text_revision: 0,
            edits: vec![TextEdit::new(0..1, "\r\n")],
            origin: EditOrigin::UserInput,
            merge_policy: MergePolicy::Disallowed,
        };
        assert_eq!(
            registry.apply(transaction, state(STATE_B), Instant::now()),
            Err(EditTransactionError::CarriageReturn)
        );
        assert_eq!(
            registry.session(id).unwrap().text().unwrap().to_string(),
            "a\nb\nc"
        );
    }

    #[test]
    fn old_save_receipt_cannot_complete_against_reopened_session() {
        let mut registry = DocumentRegistry::new();
        let id = DOCUMENT.parse::<DocumentId>().unwrap();
        let loc = location("D:/work/file.txt", None);
        open(&mut registry, DOCUMENT, loc.clone(), "a", STATE_A);
        let request = registry.begin_save(id, 0).unwrap();
        registry.remove(id).unwrap();
        open(&mut registry, DOCUMENT, loc, "fresh", STATE_C);
        let second = registry.begin_save(id, 0).unwrap();
        assert_eq!(
            registry.complete_save(DocumentSaveReceipt::new(
                request,
                Arc::from(b"a".as_slice()),
                None,
            )),
            Err(SaveTransactionError::StaleSave)
        );
        assert_eq!(
            registry.session(id).unwrap().current_state(),
            state(STATE_C)
        );
        assert!(registry.session(id).unwrap().is_saving());
        assert_eq!(second.save_generation(), 2);
    }

    #[test]
    fn recovery_preserves_encoding_only_dirty_state() {
        let mut source = DocumentRegistry::new();
        let id = DOCUMENT.parse::<DocumentId>().unwrap();
        let loc = location("D:/work/file.txt", None);
        source
            .open(
                id,
                loc.clone(),
                Rope::from_str("a"),
                state(STATE_A),
                Arc::from(b"a".as_slice()),
                DocumentMetadata::default(),
            )
            .unwrap();
        source.set_line_ending(id, LineEnding::Lf).unwrap();
        let session = source.session(id).unwrap();
        assert!(session.is_dirty());
        let saved_encoding = session.saved_encoding().clone();
        let metadata = DocumentMetadata {
            encoding: session.encoding().clone(),
            read_only: false,
        };
        let mut restored = DocumentRegistry::new();
        restored
            .restore(
                id,
                DocumentRecovery {
                    location: loc,
                    body: Rope::from_str("a").into(),
                    saved_state: state(STATE_A),
                    current_state: state(STATE_A),
                    disk_baseline: Arc::from(b"a".as_slice()),
                    metadata,
                    saved_encoding,
                    read_revoked: false,
                    external_conflict: None,
                },
            )
            .unwrap();
        let session = restored.session(id).unwrap();
        assert!(session.is_dirty(), "仅编码变更的脏态必须保留");
        assert_eq!(session.saved_encoding().line_ending, LineEnding::Crlf);
        assert_eq!(session.encoding().line_ending, LineEnding::Lf);
    }

    #[test]
    fn reauthorization_rejects_occupied_path_and_owned_identity_without_mutation() {
        let mut registry = DocumentRegistry::new();
        let x = DOCUMENT.parse::<DocumentId>().unwrap();
        let y = DOCUMENT_OTHER.parse::<DocumentId>().unwrap();
        open(
            &mut registry,
            DOCUMENT,
            location("D:/work/x.txt", Some(9)),
            "x",
            STATE_A,
        );
        open(
            &mut registry,
            DOCUMENT_OTHER,
            location("D:/work/y.txt", Some(8)),
            "y",
            STATE_A,
        );
        let request = registry.external_request(y, 0).unwrap();
        registry
            .apply_external(
                crate::DocumentExternalChange::ReadRevoked {
                    request,
                    location: location("D:/work/y.txt", Some(8)),
                },
                Instant::now(),
            )
            .unwrap();
        assert_eq!(
            registry.reauthorize(y, location("D:/work/x.txt", Some(10)), Arc::default(), None),
            Err(ReauthorizationError::LocationConflict(x))
        );
        assert_eq!(
            registry.reauthorize(y, location("D:/work/z.txt", Some(9)), Arc::default(), None),
            Err(ReauthorizationError::LocationConflict(x))
        );
        let session = registry.session(y).unwrap();
        assert!(session.is_read_revoked());
        assert_eq!(session.location(), &location("D:/work/y.txt", Some(8)));
    }
}
