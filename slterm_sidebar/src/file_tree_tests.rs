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
