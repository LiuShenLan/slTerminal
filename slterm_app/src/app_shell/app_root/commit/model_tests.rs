use super::*;

mod commit_group_tests {
    use super::*;

    /// Git 整目录忽略条目保留目录标记，供行图标选择文件夹图标。
    #[test]
    fn commit_rows_mark_ignored_directory_entries() {
        let root = CanonicalPath::new("C:/repo").unwrap();
        let snapshot = crate::git::StatusSnapshot {
            entries: vec![
                crate::git::StatusEntry {
                    path: "build/".to_owned(),
                    original: None,
                    index: '!',
                    worktree: '!',
                    conflict: false,
                    ignored: true,
                },
                crate::git::StatusEntry {
                    path: "first.txt".to_owned(),
                    original: None,
                    index: '.',
                    worktree: 'M',
                    conflict: false,
                    ignored: false,
                },
            ],
            ..Default::default()
        };
        let rows = build_rows(&root, &root, &snapshot);
        let build_row = rows
            .iter()
            .find(|row| row.repo_relative == "build")
            .expect("忽略目录行必须生成");
        assert!(build_row.is_dir, "原始路径以 / 结尾即目录");
        let file_row = rows
            .iter()
            .find(|row| row.repo_relative == "first.txt")
            .unwrap();
        assert!(!file_row.is_dir);
    }

    /// 分组标题只经 typed i18n，两种语言不得复用同一文本。
    #[test]
    fn commit_group_titles_are_typed_i18n() {
        let zh = crate::i18n::UiLanguage::ZhCn;
        let en = crate::i18n::UiLanguage::EnUs;
        for group in CommitGroup::ALL {
            assert!(
                !en.text(group.message()).is_empty(),
                "{group:?} 英文标题不得为空"
            );
            assert_ne!(
                zh.text(group.message()),
                en.text(group.message()),
                "{group:?} 必须经翻译目录而非硬编码"
            );
        }
    }
}

mod commit_rollback_tests {
    use super::*;
    use std::str::FromStr as _;

    fn row(
        index: char,
        worktree: char,
        conflict: bool,
        untracked: bool,
        ignored: bool,
    ) -> CommitRow {
        CommitRow {
            path: CanonicalPath::new("C:/repo/file.txt").unwrap(),
            repo_relative: "file.txt".to_owned(),
            name: "file.txt".to_owned(),
            group: if untracked {
                CommitGroup::Unversioned
            } else {
                CommitGroup::Changes
            },
            index,
            worktree,
            status_label: status_label(index, worktree, conflict),
            conflict,
            ignored,
            untracked,
            is_dir: false,
            renamed_from: None,
            write_allowed: true,
        }
    }

    /// 在途状态读取期间出现的新数据根只保留合并位，回执后必须重投。
    #[test]
    fn commit_runtime_defers_reload_to_inflight_status_result() {
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
        let mut runtime = CommitRuntime::new(project);
        runtime.generation = 3;
        assert!(!runtime.take_deferred_status());
        runtime.defer_status();
        assert!(runtime.loading, "合并期间保持加载态");
        assert!(runtime.take_deferred_status());
        assert!(!runtime.take_deferred_status(), "合并位只能消费一次");
    }

    /// 回滚只覆盖精确的未暂存 modified/deleted；其余形态一律明确禁用。
    #[test]
    fn commit_rollback_disabled_shapes() {
        assert_eq!(
            rollback_availability(&row('.', 'M', false, false, false)),
            Ok(RollbackKind::Modified)
        );
        assert_eq!(
            rollback_availability(&row('.', 'D', false, false, false)),
            Ok(RollbackKind::Deleted)
        );
        assert_eq!(
            rollback_availability(&row('M', '.', false, false, false)),
            Err(RollbackDisabled::StagedOnly)
        );
        assert_eq!(
            rollback_availability(&row('D', '.', false, false, false)),
            Err(RollbackDisabled::StagedOnly)
        );
        assert_eq!(
            rollback_availability(&row('R', '.', false, false, false)),
            Err(RollbackDisabled::StagedRename)
        );
        assert_eq!(
            rollback_availability(&row('A', '.', false, false, false)),
            Err(RollbackDisabled::StagedOnly)
        );
        assert_eq!(
            rollback_availability(&row('U', 'U', true, false, false)),
            Err(RollbackDisabled::Conflict)
        );
        assert_eq!(
            rollback_availability(&row('?', '?', false, true, false)),
            Err(RollbackDisabled::NotTracked)
        );
        assert_eq!(
            rollback_availability(&row('!', '!', false, false, true)),
            Err(RollbackDisabled::NotTracked)
        );
    }
}
