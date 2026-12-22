//! 编辑/保存/恢复不变量回归测试。

#[cfg(test)]
mod invariant_regression_tests {
    use std::sync::Arc;
    use std::time::Instant;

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
mod document_state_invariant_tests {}
