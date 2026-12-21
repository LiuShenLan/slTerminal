use std::str::FromStr;

use slterm_path::CanonicalPath;
use slterm_workspace::ProjectId;

use crate::{
    DirectoryReadRequest, DirectoryStatus, FileTreeEntry, FileTreeEntryKind, FileTreeError,
    FileTreeModel, FileTreeRoot,
};

fn path(value: &str) -> CanonicalPath {
    CanonicalPath::new(value).unwrap()
}

fn model() -> FileTreeModel {
    FileTreeModel::new(
        FileTreeRoot::Project(ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap()),
        path("D:/work/project"),
    )
}

fn entry(value: &str, kind: FileTreeEntryKind) -> FileTreeEntry {
    FileTreeEntry::new(path(value), kind)
}

fn file(value: &str) -> FileTreeEntry {
    entry(value, FileTreeEntryKind::File)
}

fn directory(value: &str) -> FileTreeEntry {
    entry(value, FileTreeEntryKind::Directory)
}

fn apply(
    tree: &mut FileTreeModel,
    request: &DirectoryReadRequest,
    entries: Vec<FileTreeEntry>,
    complete: bool,
) -> Option<DirectoryReadRequest> {
    tree.apply_batch(request, entries, complete, 0).unwrap()
}

#[test]
fn file_tree_batches_have_stable_directory_first_order() {
    let mut tree = model();
    let root = path("D:/work/project");
    let first = tree.request_directory(&root).unwrap();
    let next = apply(
        &mut tree,
        &first,
        vec![
            file("D:/work/project/z.txt"),
            directory("D:/work/project/B"),
            file("D:/work/project/a.txt"),
        ],
        false,
    )
    .unwrap();
    assert_eq!(next.offset, 3);
    assert_eq!(
        tree.visible_rows()
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["B", "a.txt", "z.txt"]
    );

    apply(&mut tree, &next, Vec::new(), true);
    assert_eq!(tree.directory_status(&root), DirectoryStatus::Loaded);
}

#[test]
fn file_tree_filters_hidden_git_and_enforces_direct_child_boundaries() {
    let mut tree = model();
    let root = path("D:/work/project");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/.git"),
            file("D:/work/project/.env"),
        ],
        true,
    );
    assert_eq!(
        tree.visible_rows()
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        [".env"]
    );

    let request = tree.invalidate(&root).unwrap().unwrap();
    let error = tree
        .apply_batch(
            &request,
            vec![file("D:/work/project/nested/escape.txt")],
            true,
            0,
        )
        .unwrap_err();
    assert_eq!(error, FileTreeError::NotDirectChild);
    assert!(tree.visible_rows().is_empty());

    let outside = tree.request_directory(&path("D:/work/other"));
    assert_eq!(outside, None);
}

#[test]
fn file_tree_expand_and_select_share_visible_projection() {
    let mut tree = model();
    let root = path("D:/work/project");
    let docs = path("D:/work/project/docs");
    let guide = path("D:/work/project/docs/guide.md");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs"),
            file("D:/work/project/README.md"),
        ],
        true,
    );

    let request = tree.expand(&docs).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![file("D:/work/project/docs/guide.md")],
        true,
    );
    assert_eq!(
        tree.visible_rows()
            .iter()
            .map(|row| (row.name.as_str(), row.depth))
            .collect::<Vec<_>>(),
        [("docs", 0), ("guide.md", 1), ("README.md", 0)]
    );
    tree.select(&guide).unwrap();
    assert!(
        tree.visible_rows()
            .iter()
            .any(|row| row.path == guide && row.selected)
    );
    tree.collapse(&docs).unwrap();
    assert_eq!(
        tree.visible_rows()
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["docs", "README.md"]
    );
}

#[test]
fn file_tree_partial_failure_keeps_read_rows_and_reports_root_failure() {
    let mut tree = model();
    let root = path("D:/work/project");
    let first = tree.request_directory(&root).unwrap();
    let next = apply(
        &mut tree,
        &first,
        vec![file("D:/work/project/kept.txt")],
        false,
    )
    .unwrap();
    tree.fail_directory(&next).unwrap();
    assert_eq!(
        tree.directory_status(&root),
        DirectoryStatus::Failed { partial: true }
    );
    assert_eq!(tree.visible_rows()[0].name, "kept.txt");

    let mut empty = model();
    let root = path("D:/work/project");
    let request = empty.request_directory(&root).unwrap();
    empty.fail_directory(&request).unwrap();
    assert_eq!(
        empty.directory_status(&root),
        DirectoryStatus::Failed { partial: false }
    );
}

#[test]
fn file_tree_refresh_preserves_old_rows_on_failure_and_prunes_after_success() {
    let mut tree = model();
    let root = path("D:/work/project");
    let old = path("D:/work/project/old.txt");
    let docs = path("D:/work/project/docs");
    let guide = path("D:/work/project/docs/guide.md");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs"),
            file("D:/work/project/old.txt"),
            file("D:/work/project/keep.txt"),
        ],
        true,
    );
    let request = tree.expand(&docs).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![file("D:/work/project/docs/guide.md")],
        true,
    );
    tree.select(&old).unwrap();

    let request = tree.refresh(&root).unwrap().unwrap();
    assert!(tree.visible_rows().iter().any(|row| row.path == guide));
    assert!(
        tree.visible_rows()
            .iter()
            .any(|row| row.path == old && row.selected)
    );
    tree.fail_directory(&request).unwrap();
    assert!(tree.visible_rows().iter().any(|row| row.path == guide));
    assert!(
        tree.visible_rows()
            .iter()
            .any(|row| row.path == old && row.selected)
    );

    let request = tree.refresh(&root).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs"),
            file("D:/work/project/keep.txt"),
            file("D:/work/project/new.txt"),
        ],
        true,
    );
    assert_eq!(
        tree.visible_rows()
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["docs", "guide.md", "keep.txt", "new.txt"]
    );
    assert!(tree.visible_rows().iter().all(|row| !row.selected));
}

#[test]
fn file_tree_rejects_stale_root_and_directory_read_generations() {
    let mut tree = model();
    let root = path("D:/work/project");
    let old = tree.request_directory(&root).unwrap();
    let current = tree.invalidate(&root).unwrap().unwrap();
    assert_ne!(old.read_generation, current.read_generation);
    assert_eq!(
        tree.apply_batch(&old, vec![file("D:/work/project/stale.txt")], true, 0),
        Err(FileTreeError::StaleRead)
    );
    apply(
        &mut tree,
        &current,
        vec![file("D:/work/project/current.txt")],
        true,
    );

    let old_root = current;
    tree.replace_root(
        FileTreeRoot::Project(ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap()),
        path("D:/work/new-root"),
    );
    assert_eq!(
        tree.apply_batch(&old_root, Vec::new(), true, 0),
        Err(FileTreeError::StaleRoot)
    );
    assert!(tree.visible_rows().is_empty());
}

/// 恢复快照只导出可见投影中的展开目录与当前选择，不伪造未加载节点。
#[test]
fn file_tree_exposes_expanded_and_selected_paths_for_restore() {
    let mut tree = model();
    let root = path("D:/work/project");
    let docs = path("D:/work/project/docs");
    let sub = path("D:/work/project/docs/sub");
    let guide = path("D:/work/project/docs/guide.md");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs"),
            file("D:/work/project/a.txt"),
        ],
        true,
    );
    assert_eq!(tree.expanded_paths(), Vec::<CanonicalPath>::new());
    assert_eq!(tree.kind_of(&docs), Some(FileTreeEntryKind::Directory));
    assert_eq!(tree.kind_of(&guide), None, "未加载节点不得伪造类型");
    assert_eq!(tree.selected(), None);
    assert!(!tree.is_expanded(&docs));

    let request = tree.expand(&docs).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs/sub"),
            file("D:/work/project/docs/guide.md"),
        ],
        true,
    );
    let request = tree.expand(&sub).unwrap().unwrap();
    apply(&mut tree, &request, Vec::new(), true);
    assert_eq!(tree.expanded_paths(), vec![docs.clone(), sub.clone()]);
    assert!(tree.is_expanded(&docs));
    assert!(tree.is_expanded(&sub));

    tree.select(&guide).unwrap();
    assert_eq!(tree.selected(), Some(&guide));

    tree.collapse(&docs).unwrap();
    assert!(!tree.is_expanded(&docs));
    assert_eq!(
        tree.expanded_paths(),
        Vec::<CanonicalPath>::new(),
        "折叠祖先不得把不可见后代导出为恢复快照"
    );
}

#[test]
fn file_tree_preserves_link_kinds_expands_link_directories_and_counts_unreadable() {
    let mut tree = model();
    let root = path("D:/work/project");
    let request = tree.request_directory(&root).unwrap();
    let link_dir = entry("D:/work/project/linked", FileTreeEntryKind::LinkDirectory)
        .with_link_target(Some("D:/other/target".to_owned()));
    let link_file = entry("D:/work/project/file-link", FileTreeEntryKind::LinkFile)
        .with_link_target(Some("D:/other/file.txt".to_owned()));
    let broken = entry("D:/work/project/broken", FileTreeEntryKind::BrokenLink)
        .with_link_target(Some("D:/missing".to_owned()));
    tree.apply_batch(
        &request,
        vec![
            link_dir,
            link_file,
            broken,
            directory("D:/work/project/plain"),
        ],
        true,
        3,
    )
    .unwrap();

    let rows = tree.visible_rows();
    let kinds = rows
        .iter()
        .map(|row| (row.name.as_str(), row.kind, row.link_target.as_deref()))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            (
                "linked",
                FileTreeEntryKind::LinkDirectory,
                Some("D:/other/target")
            ),
            ("plain", FileTreeEntryKind::Directory, None),
            ("broken", FileTreeEntryKind::BrokenLink, Some("D:/missing")),
            (
                "file-link",
                FileTreeEntryKind::LinkFile,
                Some("D:/other/file.txt")
            ),
        ],
        "目录链接与目录同组，文件/损坏链接与文件同组"
    );
    let plain_request = tree
        .expand(&path("D:/work/project/plain"))
        .unwrap()
        .unwrap();
    tree.apply_batch(
        &plain_request,
        vec![FileTreeEntry::new(
            path("D:/work/project/plain/extra.txt"),
            FileTreeEntryKind::File,
        )],
        true,
        3,
    )
    .unwrap();
    let plain_row = tree
        .visible_rows()
        .into_iter()
        .find(|row| row.name == "plain")
        .expect("plain 目录行");
    assert_eq!(plain_row.unreadable, 3, "不可读条目数随目录行暴露");
    assert!(tree.is_expanded(&root));
    assert!(
        tree.expand(&path("D:/work/project/linked"))
            .unwrap()
            .is_some(),
        "目录链接必须可展开并产生目录读取请求"
    );
    assert!(
        tree.expand(&path("D:/work/project/broken")).is_err(),
        "损坏链接不得展开"
    );
}

/// 刷新按最新元数据重新分类：普通目录变为链接时替换节点并丢弃旧后代。
#[test]
fn file_tree_reclassifies_a_retained_entry_when_kind_or_link_target_changes() {
    let mut tree = model();
    let root = path("D:/work/project");
    let dir_path = path("D:/work/project/dir");
    let child = path("D:/work/project/dir/child.txt");

    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![directory("D:/work/project/dir")],
        true,
    );
    let request = tree.expand(&dir_path).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![file("D:/work/project/dir/child.txt")],
        true,
    );
    assert_eq!(tree.kind_of(&child), Some(FileTreeEntryKind::File));

    let request = tree.refresh(&root).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            FileTreeEntry::new(dir_path.clone(), FileTreeEntryKind::LinkDirectory)
                .with_link_target(Some("D:/outside".to_owned())),
        ],
        true,
    );

    assert_eq!(
        tree.kind_of(&dir_path),
        Some(FileTreeEntryKind::LinkDirectory)
    );
    let dir_row = tree
        .all_rows()
        .into_iter()
        .find(|row| row.path == dir_path)
        .expect("目录行");
    assert_eq!(dir_row.link_target.as_deref(), Some("D:/outside"));
    assert_eq!(tree.kind_of(&child), None, "重新分类必须丢弃旧后代");
}

/// 索引投影：已加载子树不随折叠丢失，按树序给出全部节点供过滤匹配。
#[test]
fn file_tree_all_rows_include_collapsed_descendants_in_tree_order() {
    let mut tree = model();
    let root = path("D:/work/project");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![
            directory("D:/work/project/docs"),
            directory("D:/work/project/src"),
            file("D:/work/project/root.txt"),
        ],
        true,
    );
    let docs = tree.expand(&path("D:/work/project/docs")).unwrap().unwrap();
    apply(
        &mut tree,
        &docs,
        vec![file("D:/work/project/docs/guide.md")],
        true,
    );
    tree.collapse(&path("D:/work/project/docs")).unwrap();

    let names = tree
        .all_rows()
        .into_iter()
        .map(|row| (row.name, row.depth))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
            ("docs".to_owned(), 0),
            ("guide.md".to_owned(), 1),
            ("src".to_owned(), 0),
            ("root.txt".to_owned(), 0),
        ],
        "折叠只影响可见投影，索引必须保留已加载后代"
    );
}

/// 过滤投影可选中已加载但被折叠隐藏的节点。
#[test]
fn file_tree_select_known_accepts_collapsed_descendants() {
    let mut tree = model();
    let root = path("D:/work/project");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![directory("D:/work/project/docs")],
        true,
    );
    let docs = tree.expand(&path("D:/work/project/docs")).unwrap().unwrap();
    apply(
        &mut tree,
        &docs,
        vec![file("D:/work/project/docs/guide.md")],
        true,
    );
    tree.collapse(&path("D:/work/project/docs")).unwrap();
    tree.select_known(&path("D:/work/project/docs/guide.md"))
        .unwrap();
    assert_eq!(
        tree.selected(),
        Some(&path("D:/work/project/docs/guide.md"))
    );
    assert!(tree.select_known(&path("D:/work/project/missing")).is_err());
}

#[test]
fn partial_refresh_reclassification_clears_selected_removed_descendant() {
    let mut tree = model();
    let root = path("D:/work/project");
    let docs = path("D:/work/project/docs");
    let guide = path("D:/work/project/docs/guide.md");
    let request = tree.request_directory(&root).unwrap();
    apply(
        &mut tree,
        &request,
        vec![directory("D:/work/project/docs")],
        true,
    );
    let request = tree.expand(&docs).unwrap().unwrap();
    apply(
        &mut tree,
        &request,
        vec![file("D:/work/project/docs/guide.md")],
        true,
    );
    tree.select(&guide).unwrap();
    assert_eq!(tree.selected(), Some(&guide));
    let request = tree.refresh(&root).unwrap().unwrap();
    let _ = tree
        .apply_batch(
            &request,
            vec![
                FileTreeEntry::new(
                    path("D:/work/project/docs"),
                    FileTreeEntryKind::LinkDirectory,
                )
                .with_link_target(Some("D:/outside".to_owned())),
            ],
            false,
            0,
        )
        .unwrap();
    assert_eq!(tree.selected(), None);
}

#[test]
fn file_tree_cancel_request_resets_loading_and_allows_requeue() {
    let mut tree = model();
    let root = path("D:/work/project");
    let first = tree.request_directory(&root).unwrap();
    assert_eq!(tree.directory_status(&root), DirectoryStatus::Loading);
    tree.cancel_request(&first).unwrap();
    assert_eq!(
        tree.directory_status(&root),
        DirectoryStatus::NotRequested,
        "取消待处理读取必须复位 Loading，避免目录永久卡在加载态"
    );
    let again = tree.request_directory(&root).unwrap();
    assert_eq!(again.read_generation, first.read_generation);
    assert_eq!(again.offset, first.offset);
    let stale = DirectoryReadRequest {
        offset: first.offset + 1,
        ..first
    };
    assert_eq!(
        tree.cancel_request(&stale),
        Err(FileTreeError::StaleRead),
        "偏移不匹配的请求不得取消新节点状态"
    );
    apply(&mut tree, &again, Vec::new(), true);
    assert_eq!(tree.directory_status(&root), DirectoryStatus::Loaded);
}
