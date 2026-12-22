use std::{str::FromStr as _, sync::Arc};

use crate::{
    CommitId, DiffError, DiffInput, DiffPairKind, DiffWhitespaceMode, TextStateId, compute_diff,
};

fn text_state_id() -> TextStateId {
    TextStateId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap()
}

fn commit_id() -> CommitId {
    CommitId::from_str("a".repeat(40).as_str()).unwrap()
}

fn input(head: &[u8], worktree: &[u8], whitespace: DiffWhitespaceMode) -> DiffInput {
    DiffInput::git(
        Arc::from(head),
        Arc::from(worktree),
        whitespace,
        text_state_id(),
        commit_id(),
        7,
    )
}

#[test]
fn diff_line_pairs_preserve_raw_text_and_exact_whitespace_rules() {
    let snapshot = compute_diff(&input(
        b"same  \r\nreplace me\nlast",
        b"same\nreplacement\nlast\nextra\n",
        DiffWhitespaceMode::Trailing,
    ))
    .unwrap();
    let pairs = snapshot.pairs().unwrap();

    assert_eq!(pairs[0].kind, DiffPairKind::Equal);
    assert_eq!(pairs[0].head.as_ref().unwrap().text, "same  \r\n");
    assert_eq!(pairs[0].worktree.as_ref().unwrap().text, "same\n");
    assert_eq!(pairs[1].kind, DiffPairKind::Replace);
    assert_eq!(pairs[1].head.as_ref().unwrap().text, "replace me\n");
    assert_eq!(pairs[1].worktree.as_ref().unwrap().text, "replacement\n");
    assert_eq!(pairs[2].kind, DiffPairKind::Equal);
    assert_eq!(pairs[3].kind, DiffPairKind::Insert);
    assert!(pairs[3].head.is_none());

    let trailing = compute_diff(&input(
        b"internal space\ntrail  \n",
        b"internal  space\ntrail\t\n",
        DiffWhitespaceMode::Trailing,
    ))
    .unwrap();
    assert_eq!(trailing.pairs().unwrap()[0].kind, DiffPairKind::Replace);
    assert_eq!(trailing.pairs().unwrap()[1].kind, DiffPairKind::Equal);

    let all = compute_diff(&input(b"a b\tc\n", b"ab c\n", DiffWhitespaceMode::All)).unwrap();
    assert!(
        all.pairs()
            .unwrap()
            .iter()
            .all(|pair| pair.kind == DiffPairKind::Equal)
    );

    let exact = compute_diff(&input(b"space \n", b"space\n", DiffWhitespaceMode::Exact)).unwrap();
    assert_eq!(exact.pairs().unwrap()[0].kind, DiffPairKind::Replace);
    let deleted = compute_diff(&input(
        b"keep\nremove\n",
        b"keep\n",
        DiffWhitespaceMode::Exact,
    ))
    .unwrap();
    assert_eq!(deleted.pairs().unwrap()[1].kind, DiffPairKind::Delete);
    assert!(deleted.pairs().unwrap()[1].worktree.is_none());
}

#[test]
fn diff_exact_preserves_bare_carriage_return() {
    let snapshot = compute_diff(&input(b"a\r", b"a", DiffWhitespaceMode::Exact)).unwrap();

    assert_eq!(snapshot.pairs().unwrap()[0].kind, DiffPairKind::Replace);
}

/// 取消标志必须在计算阶段立即终止，而不是等两秒预算耗尽。
#[test]
fn cancelled_diff_stops_before_deadline() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let cancelled = AtomicBool::new(true);
    let result = crate::diff::compute_diff_cancellable(
        &input(b"a\nb\n", b"a\nc\n", DiffWhitespaceMode::Exact),
        &cancelled,
    );
    assert!(matches!(result, Err(DiffError::Cancelled)));
    cancelled.store(false, Ordering::Relaxed);
    assert!(
        crate::diff::compute_diff_cancellable(
            &input(b"a\nb\n", b"a\nc\n", DiffWhitespaceMode::Exact),
            &cancelled
        )
        .is_ok()
    );
}

fn reference_line_key(line: &str, whitespace: DiffWhitespaceMode) -> String {
    let line = match line.strip_suffix('\n') {
        Some(line) => line.strip_suffix('\r').unwrap_or(line),
        None => line,
    };
    match whitespace {
        DiffWhitespaceMode::Exact => line.to_owned(),
        DiffWhitespaceMode::Trailing => line.trim_end_matches([' ', '\t']).to_owned(),
        DiffWhitespaceMode::All => line
            .chars()
            .filter(|character| !matches!(character, ' ' | '\t'))
            .collect(),
    }
}

fn reference_pairs(
    head: &str,
    worktree: &str,
    whitespace: DiffWhitespaceMode,
) -> Vec<(DiffPairKind, Option<usize>, Option<usize>)> {
    let head = head.split_inclusive('\n').collect::<Vec<_>>();
    let worktree = worktree.split_inclusive('\n').collect::<Vec<_>>();
    let head_keys = head
        .iter()
        .map(|line| reference_line_key(line, whitespace))
        .collect::<Vec<_>>();
    let worktree_keys = worktree
        .iter()
        .map(|line| reference_line_key(line, whitespace))
        .collect::<Vec<_>>();
    let mut hook = similar::algorithms::Replace::new(similar::algorithms::Capture::new());
    similar::algorithms::diff_slices(
        similar::Algorithm::Myers,
        &mut hook,
        &head_keys,
        &worktree_keys,
    )
    .unwrap();
    let ops = hook.into_inner().into_ops();
    let mut pairs = Vec::new();
    for op in ops {
        let old = op.old_range();
        let new = op.new_range();
        match op.tag() {
            similar::DiffTag::Equal => pairs.extend(
                old.zip(new)
                    .map(|(old, new)| (DiffPairKind::Equal, Some(old), Some(new))),
            ),
            similar::DiffTag::Delete => {
                pairs.extend(old.map(|old| (DiffPairKind::Delete, Some(old), None)));
            }
            similar::DiffTag::Insert => {
                pairs.extend(new.map(|new| (DiffPairKind::Insert, None, Some(new))));
            }
            similar::DiffTag::Replace => {
                let shared = old.len().min(new.len());
                pairs.extend((0..shared).map(|offset| {
                    (
                        DiffPairKind::Replace,
                        Some(old.start + offset),
                        Some(new.start + offset),
                    )
                }));
                pairs.extend(
                    (old.start + shared..old.end)
                        .map(|old| (DiffPairKind::Delete, Some(old), None)),
                );
                pairs.extend(
                    (new.start + shared..new.end)
                        .map(|new| (DiffPairKind::Insert, None, Some(new))),
                );
            }
        }
    }
    pairs
}

fn render_property_document(lines: &[(String, bool)], trailing_newline: bool) -> String {
    let mut text = String::new();
    for (index, (line, crlf)) in lines.iter().enumerate() {
        text.push_str(line);
        if index + 1 < lines.len() || trailing_newline {
            text.push_str(if *crlf { "\r\n" } else { "\n" });
        }
    }
    text
}

proptest::proptest! {
    #[test]
    fn diff_pairs_match_myers_hunks_across_whitespace_and_endings(
        head in proptest::collection::vec(("[a-z \\t\\r]{0,12}", proptest::bool::ANY), 0..8),
        worktree in proptest::collection::vec(("[a-z \\t\\r]{0,12}", proptest::bool::ANY), 0..8),
        head_trailing_newline in proptest::bool::ANY,
        worktree_trailing_newline in proptest::bool::ANY,
        whitespace in proptest::prop_oneof![
            proptest::strategy::Just(DiffWhitespaceMode::Exact),
            proptest::strategy::Just(DiffWhitespaceMode::Trailing),
            proptest::strategy::Just(DiffWhitespaceMode::All),
        ],
    ) {
        let head_text = render_property_document(&head, head_trailing_newline);
        let worktree_text = render_property_document(&worktree, worktree_trailing_newline);
        let snapshot = compute_diff(&input(
            head_text.as_bytes(),
            worktree_text.as_bytes(),
            whitespace,
        ))
        .unwrap();
        let pairs = snapshot.pairs().unwrap();
        let head_lines = head_text.split_inclusive('\n').collect::<Vec<_>>();
        let worktree_lines = worktree_text.split_inclusive('\n').collect::<Vec<_>>();
        let actual = pairs.iter().map(|pair| {
            if let Some(line) = &pair.head {
                proptest::prop_assert_eq!(line.text.as_str(), head_lines[line.index]);
            }
            if let Some(line) = &pair.worktree {
                proptest::prop_assert_eq!(line.text.as_str(), worktree_lines[line.index]);
            }
            Ok((
                pair.kind,
                pair.head.as_ref().map(|line| line.index),
                pair.worktree.as_ref().map(|line| line.index),
            ))
        }).collect::<Result<Vec<_>, _>>()?;
        proptest::prop_assert_eq!(actual, reference_pairs(&head_text, &worktree_text, whitespace));
    }
}
