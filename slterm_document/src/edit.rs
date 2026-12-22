//! Document 编辑事务、差量撤销历史与 TextStateId 清脏语义。

use std::fmt;
use std::ops::Range;
use std::time::{Duration, Instant};

use ropey::Rope;

use crate::{DocumentId, DocumentRegistry, TextStateId};

const MERGE_WINDOW: Duration = Duration::from_millis(600);
const MAX_HISTORY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    utf8_range: Range<usize>,
    replacement: String,
    expected: Option<String>,
}

impl TextEdit {
    pub fn new(utf8_range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            utf8_range,
            replacement: replacement.into(),
            expected: None,
        }
    }

    pub fn background(
        utf8_range: Range<usize>,
        expected: impl Into<String>,
        replacement: impl Into<String>,
    ) -> Self {
        Self {
            utf8_range,
            replacement: replacement.into(),
            expected: Some(expected.into()),
        }
    }

    pub fn utf8_range(&self) -> &Range<usize> {
        &self.utf8_range
    }

    pub fn replacement(&self) -> &str {
        &self.replacement
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    UserInput,
    BackgroundReplacement,
    ReplaceAll,
    EncodingReload,
    LineEndingChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergePolicy {
    Adjacent,
    Disallowed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditTransaction {
    pub document_id: DocumentId,
    pub expected_text_revision: u64,
    /// 后台替换捕获的全文快照；提交时逐字比对当前正文，杜绝同 revision 伪造快照。
    pub expected_text: Option<Rope>,
    pub edits: Vec<TextEdit>,
    pub origin: EditOrigin,
    pub merge_policy: MergePolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditApplyOutcome {
    Applied,
    Unchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditTransactionError {
    DocumentNotFound(DocumentId),
    RevisionMismatch,
    InvalidRange,
    OverlappingEdits,
    UnorderedEdits,
    ReadOnly,
    MissingOriginalText,
    OriginalTextMismatch,
    SnapshotMismatch,
    RevisionExhausted,
    StateConflict,
    CarriageReturn,
}

impl fmt::Display for EditTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::DocumentNotFound(_) => "Document 不存在",
            Self::RevisionMismatch => "编辑基于过期文本 revision",
            Self::InvalidRange => "编辑区间不是有效 UTF-8 边界",
            Self::OverlappingEdits => "编辑区间相互重叠",
            Self::UnorderedEdits => "编辑区间必须按起点递增",
            Self::ReadOnly => "只读 Document 不接受编辑",
            Self::MissingOriginalText => "后台替换缺少原始区间文本",
            Self::OriginalTextMismatch => "后台替换的原始区间文本已变化",
            Self::SnapshotMismatch => "替换快照与当前正文不一致",
            Self::RevisionExhausted => "文本 revision 已耗尽",
            Self::StateConflict => "新编辑复用了既有 TextStateId",
            Self::CarriageReturn => "编辑文本不能包含回车符",
        })
    }
}

impl std::error::Error for EditTransactionError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    start: usize,
    before: String,
    after: String,
}

impl Change {
    fn bytes(&self) -> usize {
        self.before.len() + self.after.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EditGroup {
    changes: Vec<Change>,
    before_state: TextStateId,
    after_state: TextStateId,
    origin: EditOrigin,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditHistory {
    undo: Vec<EditGroup>,
    redo: Vec<EditGroup>,
    bytes: usize,
    last_edit: Option<Instant>,
}

impl EditHistory {
    pub(crate) fn barrier(&mut self) {
        self.last_edit = None;
    }

    pub(crate) fn reset(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.bytes = 0;
        self.last_edit = None;
    }

    /// 外部重载记录为独立撤销组，不与用户键入合并。
    pub(crate) fn record_reload(
        &mut self,
        before: &Rope,
        after: &Rope,
        before_state: TextStateId,
        after_state: TextStateId,
        at: Instant,
    ) {
        let group = EditGroup {
            changes: vec![Change {
                start: 0,
                before: before.to_string(),
                after: after.to_string(),
            }],
            before_state,
            after_state,
            origin: EditOrigin::EncodingReload,
        };
        self.push(group, at, false);
    }

    fn should_join(&self, transaction: &EditTransaction, changes: &[Change], at: Instant) -> bool {
        if transaction.origin != EditOrigin::UserInput
            || transaction.merge_policy != MergePolicy::Adjacent
            || changes.len() != 1
        {
            return false;
        }
        let Some(group) = self.undo.last() else {
            return false;
        };
        if group.origin != EditOrigin::UserInput || group.changes.len() != 1 {
            return false;
        }
        let change = &changes[0];
        let previous = &group.changes[0];
        self.last_edit
            .is_some_and(|last| at.duration_since(last) < MERGE_WINDOW)
            && change.start <= previous.start + previous.after.len()
            && change.start + change.before.len() >= previous.start
    }

    fn push(&mut self, group: EditGroup, at: Instant, join: bool) {
        self.bytes = self.bytes.saturating_sub(
            self.redo
                .iter()
                .flat_map(|group| &group.changes)
                .map(Change::bytes)
                .sum(),
        );
        self.redo.clear();
        self.bytes += group.changes.iter().map(Change::bytes).sum::<usize>();
        if join {
            let current = self.undo.last_mut().expect("可合并组必须存在");
            current.after_state = group.after_state;
            current.changes.extend(group.changes);
        } else {
            self.undo.push(group);
        }
        while self.bytes > MAX_HISTORY_BYTES && !self.undo.is_empty() {
            let removed = self.undo.remove(0);
            self.bytes = self
                .bytes
                .saturating_sub(removed.changes.iter().map(Change::bytes).sum::<usize>());
        }
        self.last_edit = Some(at);
    }
}

impl crate::DocumentSession {
    fn validate_transaction(
        &self,
        transaction: &EditTransaction,
        new_state: TextStateId,
    ) -> Result<(), EditTransactionError> {
        if self.is_read_only() {
            return Err(EditTransactionError::ReadOnly);
        }
        let text = self.text().ok_or(EditTransactionError::ReadOnly)?;
        if self.text_revision != transaction.expected_text_revision {
            return Err(EditTransactionError::RevisionMismatch);
        }
        if transaction
            .expected_text
            .as_ref()
            .is_some_and(|expected| expected != text)
        {
            return Err(EditTransactionError::SnapshotMismatch);
        }
        if self.text_revision == u64::MAX || self.mutation_generation == u64::MAX {
            return Err(EditTransactionError::RevisionExhausted);
        }
        if self.known_states.contains(&new_state) {
            return Err(EditTransactionError::StateConflict);
        }
        if transaction.origin == EditOrigin::BackgroundReplacement
            && transaction.edits.iter().any(|edit| edit.expected.is_none())
        {
            return Err(EditTransactionError::MissingOriginalText);
        }
        let mut previous = None;
        for edit in &transaction.edits {
            let range = &edit.utf8_range;
            if range.start > range.end
                || range.end > text.len()
                || !text.is_char_boundary(range.start)
                || !text.is_char_boundary(range.end)
            {
                return Err(EditTransactionError::InvalidRange);
            }
            if let Some((previous_start, previous_end)) = previous {
                if range.start < previous_start {
                    return Err(EditTransactionError::UnorderedEdits);
                }
                if range.start < previous_end {
                    return Err(EditTransactionError::OverlappingEdits);
                }
            }
            if let Some(expected) = &edit.expected
                && text.slice(range.clone()) != expected.as_str()
            {
                return Err(EditTransactionError::OriginalTextMismatch);
            }
            if edit.replacement.contains('\r') {
                return Err(EditTransactionError::CarriageReturn);
            }
            previous = Some((range.start, range.end));
        }
        Ok(())
    }

    fn apply(
        &mut self,
        transaction: EditTransaction,
        new_state: TextStateId,
        at: Instant,
    ) -> Result<EditApplyOutcome, EditTransactionError> {
        self.validate_transaction(&transaction, new_state)?;
        let mut text = self.text().cloned().ok_or(EditTransactionError::ReadOnly)?;
        let mut changes = Vec::new();
        for edit in transaction.edits.iter().rev() {
            let before = text.slice(edit.utf8_range.clone()).to_string();
            if before == edit.replacement {
                continue;
            }
            text.remove(edit.utf8_range.clone());
            text.insert(edit.utf8_range.start, &edit.replacement);
            changes.push(Change {
                start: edit.utf8_range.start,
                before,
                after: edit.replacement.clone(),
            });
        }
        if changes.is_empty() {
            return Ok(EditApplyOutcome::Unchanged);
        }
        let group = EditGroup {
            before_state: self.current_state,
            after_state: new_state,
            origin: transaction.origin,
            changes,
        };
        let join = self.history.should_join(&transaction, &group.changes, at);
        self.history.push(group, at, join);
        self.body = crate::DocumentBody::Editable(text);
        self.current_state = new_state;
        self.known_states.insert(new_state);
        self.text_revision += 1;
        self.mutation_generation += 1;
        Ok(EditApplyOutcome::Applied)
    }

    fn travel(&mut self, redo: bool) -> Result<EditApplyOutcome, EditTransactionError> {
        if self.is_read_only() {
            return Err(EditTransactionError::ReadOnly);
        }
        if self.text().is_none() {
            return Ok(EditApplyOutcome::Unchanged);
        }
        if self.text_revision == u64::MAX || self.mutation_generation == u64::MAX {
            return Err(EditTransactionError::RevisionExhausted);
        }
        let stack = if redo {
            &mut self.history.redo
        } else {
            &mut self.history.undo
        };
        let Some(group) = stack.pop() else {
            return Ok(EditApplyOutcome::Unchanged);
        };
        let mut text = self.text().cloned().ok_or(EditTransactionError::ReadOnly)?;
        if redo {
            for change in &group.changes {
                text.remove(change.start..change.start + change.before.len());
                text.insert(change.start, &change.after);
            }
        } else {
            for change in group.changes.iter().rev() {
                text.remove(change.start..change.start + change.after.len());
                text.insert(change.start, &change.before);
            }
        }
        self.body = crate::DocumentBody::Editable(text);
        self.current_state = if redo {
            group.after_state
        } else {
            group.before_state
        };
        self.text_revision += 1;
        self.mutation_generation += 1;
        if redo {
            self.history.undo.push(group);
        } else {
            self.history.redo.push(group);
        }
        self.history.barrier();
        Ok(EditApplyOutcome::Applied)
    }
}

impl DocumentRegistry {
    fn edit_session_mut(
        &mut self,
        id: DocumentId,
    ) -> Result<&mut crate::DocumentSession, EditTransactionError> {
        self.session_mut(id)
            .ok_or(EditTransactionError::DocumentNotFound(id))
    }

    pub fn apply(
        &mut self,
        transaction: EditTransaction,
        new_state: TextStateId,
        at: Instant,
    ) -> Result<EditApplyOutcome, EditTransactionError> {
        self.edit_session_mut(transaction.document_id)?
            .apply(transaction, new_state, at)
    }

    pub fn undo(&mut self, id: DocumentId) -> Result<EditApplyOutcome, EditTransactionError> {
        self.edit_session_mut(id)?.travel(false)
    }

    pub fn redo(&mut self, id: DocumentId) -> Result<EditApplyOutcome, EditTransactionError> {
        self.edit_session_mut(id)?.travel(true)
    }
}

#[cfg(test)]
mod tests {
    use proptest::strategy::Strategy;
    use std::time::Instant;

    use ropey::Rope;
    use slterm_path::CanonicalPath;

    use crate::{
        DocumentId, DocumentMetadata, DocumentOpenOutcome, DocumentRegistry, EditApplyOutcome,
        EditOrigin, EditTransaction, EditTransactionError, MergePolicy, TextEdit, TextStateId,
    };

    const DOCUMENT: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a";
    const STATE_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
    const STATE_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";
    const STATE_C: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c";
    const STATE_D: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2d";

    fn state(text: &str) -> TextStateId {
        text.parse().unwrap()
    }

    fn document(text: &str, read_only: bool) -> (DocumentRegistry, DocumentId, TextStateId) {
        let id = DOCUMENT.parse().unwrap();
        let state = state(STATE_A);
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                slterm_path::ResolvedPath::new(
                    CanonicalPath::new("D:/work/file.txt").unwrap(),
                    None,
                ),
                Rope::from_str(text),
                state,
                std::sync::Arc::from(text.as_bytes()),
                DocumentMetadata {
                    read_only,
                    ..DocumentMetadata::default()
                },
            )
            .unwrap();
        (registry, id, state)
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

    fn apply_edit(
        registry: &mut DocumentRegistry,
        id: DocumentId,
        revision: u64,
        range: std::ops::Range<usize>,
        replacement: &str,
        next: TextStateId,
    ) -> EditApplyOutcome {
        registry
            .apply(
                transaction(id, revision, vec![TextEdit::new(range, replacement)]),
                next,
                Instant::now(),
            )
            .unwrap()
    }

    fn reload_body(
        registry: &mut DocumentRegistry,
        id: DocumentId,
        content: crate::DocumentBody,
        disk_baseline: std::sync::Arc<[u8]>,
        metadata: DocumentMetadata,
        next: TextStateId,
    ) -> crate::ExternalApplyOutcome {
        let request = registry.external_request(id, 0).unwrap();
        let location = request.location().clone();
        registry
            .apply_external(
                crate::DocumentExternalChange::Reload {
                    request,
                    content,
                    disk_baseline,
                    metadata,
                    location,
                    new_state: next,
                },
                Instant::now(),
            )
            .unwrap()
    }

    #[test]
    fn invalid_transactions_preserve_text_and_revision() {
        let (mut registry, id, _) = document("a中c", false);
        let cases = [
            (
                transaction(id, 9, vec![TextEdit::new(0..1, "x")]),
                EditTransactionError::RevisionMismatch,
            ),
            (
                transaction(id, 0, vec![TextEdit::new(1..2, "x")]),
                EditTransactionError::InvalidRange,
            ),
            (
                transaction(id, 0, vec![TextEdit::new(0..99, "x")]),
                EditTransactionError::InvalidRange,
            ),
            (
                transaction(
                    id,
                    0,
                    vec![TextEdit::new(0..1, "x"), TextEdit::new(0..1, "y")],
                ),
                EditTransactionError::OverlappingEdits,
            ),
            (
                transaction(
                    id,
                    0,
                    vec![TextEdit::new(4..5, "x"), TextEdit::new(0..1, "y")],
                ),
                EditTransactionError::UnorderedEdits,
            ),
        ];
        for (change, expected) in cases {
            assert_eq!(
                registry.apply(change, state(STATE_B), Instant::now()),
                Err(expected)
            );
            assert_eq!(text(&registry, id), "a中c");
            assert_eq!(registry.session(id).unwrap().text_revision(), 0);
        }
        assert_eq!(
            registry.apply(
                transaction(id, 0, Vec::new()),
                state(STATE_B),
                Instant::now(),
            ),
            Ok(EditApplyOutcome::Unchanged)
        );
        assert_eq!(registry.session(id).unwrap().text_revision(), 0);
    }

    #[test]
    fn save_rejects_read_only_exhaustion_and_stale_failure() {
        let (mut readonly, id, _) = document("fixed", true);
        assert_eq!(
            readonly.begin_save(id, 0),
            Err(crate::SaveTransactionError::ReadOnly)
        );

        let (mut registry, id, _) = document("0", false);
        apply_edit(&mut registry, id, 0, 1..1, "1", state(STATE_B));
        let request = registry.begin_save(id, 0).unwrap();
        assert_eq!(
            registry.fail_save(id, request.save_generation() + 1),
            Err(crate::SaveTransactionError::StaleSave)
        );
        assert!(registry.session(id).unwrap().is_saving());
        registry.fail_save(id, request.save_generation()).unwrap();
        assert!(registry.session(id).unwrap().is_dirty());
        assert_eq!(registry.session(id).unwrap().disk_baseline().as_ref(), b"0");

        registry.session_mut(id).unwrap().save_generation = u64::MAX;
        assert_eq!(
            registry.begin_save(id, 0),
            Err(crate::SaveTransactionError::SaveGenerationExhausted)
        );
        assert!(!registry.session(id).unwrap().is_saving());
    }

    proptest::proptest! {
        #[test]
        fn random_unicode_edits_round_trip_through_undo_and_redo(
            initial in proptest::collection::vec(
                proptest::sample::select(vec!["a", "中", "😀", "\n"]),
                0..12,
            ).prop_map(|parts| parts.join("")),
            operations in proptest::collection::vec(
                (proptest::prelude::any::<u8>(), proptest::prelude::any::<u8>(), proptest::prelude::any::<u8>()),
                1..24,
            ),
        ) {
            let (mut registry, id, _) = document(&initial, false);
            let mut expected = initial.clone();
            for (index, (start, length, replacement)) in operations.iter().copied().enumerate() {
                let char_count = expected.chars().count();
                let start_char = usize::from(start) % (char_count + 1);
                let end_char = start_char + usize::from(length) % (char_count - start_char + 1);
                let utf8_start = expected.char_indices().nth(start_char).map_or(expected.len(), |(offset, _)| offset);
                let utf8_end = expected.char_indices().nth(end_char).map_or(expected.len(), |(offset, _)| offset);
                let before = &expected[utf8_start..utf8_end];
                let mut replacement = ["a", "中", "😀", "\n"][usize::from(replacement) % 4].to_owned();
                if replacement == before {
                    replacement.push('x');
                }
                expected.replace_range(utf8_start..utf8_end, &replacement);
                let revision = registry.session(id).unwrap().text_revision();
                let mut change = transaction(id, revision, vec![TextEdit::new(utf8_start..utf8_end, replacement)]);
                change.origin = EditOrigin::ReplaceAll;
                change.merge_policy = MergePolicy::Disallowed;
                let mut uuid = (index as u128 + 1).to_be_bytes();
                uuid[6] = 0x70;
                uuid[8] = 0x80;
                let next = TextStateId::from_uuid(uuid::Uuid::from_bytes(uuid)).unwrap();
                assert_eq!(registry.apply(change, next, Instant::now()), Ok(EditApplyOutcome::Applied));
                assert_eq!(text(&registry, id), expected);
            }

            for _ in &operations {
                assert_eq!(registry.undo(id), Ok(EditApplyOutcome::Applied));
            }
            assert_eq!(text(&registry, id), initial);
            assert!(!registry.session(id).unwrap().is_dirty());
            for _ in &operations {
                assert_eq!(registry.redo(id), Ok(EditApplyOutcome::Applied));
            }
            assert_eq!(text(&registry, id), expected);
            assert!(registry.session(id).unwrap().is_dirty());
        }
    }

    #[test]
    fn paged_reload_is_read_only_for_clean_and_conflicts_for_dirty() {
        fn paged_body() -> crate::DocumentBody {
            let total = crate::EDITABLE_LIMIT_BYTES + 1;
            let mut ranges = Vec::new();
            let mut stats = Vec::new();
            let mut start = 0;
            while start < total {
                let end = (start + crate::PAGE_SOURCE_BYTES).min(total);
                ranges.push(crate::SourceByteRange::new(start, end).unwrap());
                stats.push((0usize, (end - start) as usize, false));
                start = end;
            }
            crate::DocumentBody::Paged(crate::PagedSource::new(
                crate::PageIndex::new(total, ranges).unwrap(),
                [0; 32],
                crate::PagedLineIndex::from_page_stats(&stats),
            ))
        }

        let (mut clean, clean_id, _) = document("old", false);
        reload_body(
            &mut clean,
            clean_id,
            paged_body(),
            std::sync::Arc::default(),
            DocumentMetadata {
                read_only: true,
                ..DocumentMetadata::default()
            },
            state(STATE_B),
        );
        let session = clean.session(clean_id).unwrap();
        assert!(session.text().is_none());
        assert_eq!(
            session.paged().unwrap().index().total_bytes(),
            crate::EDITABLE_LIMIT_BYTES + 1
        );
        assert!(session.is_read_only());
        assert_eq!(
            clean.begin_save(clean_id, 0),
            Err(crate::SaveTransactionError::ReadOnly)
        );

        let (mut dirty, dirty_id, _) = document("old", false);
        apply_edit(&mut dirty, dirty_id, 0, 0..3, "draft", state(STATE_C));
        let outcome = reload_body(
            &mut dirty,
            dirty_id,
            paged_body(),
            std::sync::Arc::default(),
            DocumentMetadata {
                read_only: true,
                ..DocumentMetadata::default()
            },
            state(STATE_D),
        );
        assert_eq!(outcome, crate::ExternalApplyOutcome::Conflict);
        assert_eq!(text(&dirty, dirty_id), "draft");
        assert!(dirty.session(dirty_id).unwrap().paged().is_none());
        assert!(!dirty.session(dirty_id).unwrap().is_read_only());
        let request = dirty.begin_save(dirty_id, 0).unwrap();
        assert_eq!(request.text().to_string(), "draft");
    }

    #[test]
    fn undo_and_redo_reject_read_only_sessions_without_mutation() {
        let (mut registry, id, _) = document("a", false);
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

        let (mut registry, id, _) = document("a", false);
        registry.set_capability_read_only(id, true).unwrap();
        assert_eq!(registry.undo(id), Err(EditTransactionError::ReadOnly));
        assert_eq!(registry.redo(id), Err(EditTransactionError::ReadOnly));
    }

    #[test]
    fn relocated_does_not_clear_conflict_or_accept_stale_requests() {
        let (mut registry, id, _) = document("local", false);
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
                std::sync::Arc::from(b"text".as_slice()),
                DocumentMetadata::default(),
            )
            .unwrap();
        let other: DocumentId = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2b".parse().unwrap();
        let outcome = registry
            .open(
                other,
                ResolvedPath::new(canonical, Some(identity)),
                Rope::from_str("text"),
                state(STATE_B),
                std::sync::Arc::from(b"text".as_slice()),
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
