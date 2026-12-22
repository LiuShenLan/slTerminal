use std::path::Path;

use slterm_path::{CanonicalPath, PathGrant};

use super::{GitFacade, parse_status};

fn git(repository: &Path, args: &[&str]) {
    let output = super::command(repository).args(args).output().unwrap();
    assert!(output.status.success(), "测试 Git 命令必须成功");
}

#[test]
fn status_revision_hashes_the_exact_porcelain_bytes() {
    let base = "# branch.oid abc\0# branch.head main\0? file.txt\0";
    let with_extra_header = "# branch.oid abc\0# branch.head main\0# custom value\0? file.txt\0";

    let first = parse_status(base).unwrap();
    let repeated = parse_status(base).unwrap();
    let changed = parse_status(with_extra_header).unwrap();

    assert_eq!(first.revision, repeated.revision);
    assert_ne!(first.revision, changed.revision);
}

#[test]
fn status_parser_preserves_ignored_and_unknown_raw_facts() {
    let snapshot = parse_status(
        "# branch.oid abc\0# branch.head main\0\
         ! generated/ignored.txt\0\
         1 Z? N... 100644 100644 100644 abc def strange.txt\0",
    )
    .unwrap();

    assert!(snapshot.entries[0].ignored);
    assert_eq!(snapshot.entries[0].path, "generated/ignored.txt");
    assert_eq!(snapshot.entries[0].index, '!');
    assert_eq!(snapshot.entries[0].worktree, '!');
    assert!(!snapshot.entries[1].ignored);
    assert_eq!(snapshot.entries[1].index, 'Z');
    assert_eq!(snapshot.entries[1].worktree, '?');
}

fn repository_with_commit(repository: &Path) {
    std::fs::create_dir_all(repository).unwrap();
    git(repository, &["init", "--quiet"]);
    git(repository, &["config", "user.name", "slTerminal Test"]);
    git(
        repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("tracked.txt"), b"initial").unwrap();
    git(repository, &["add", "--", "tracked.txt"]);
    git(repository, &["commit", "--quiet", "-m", "initial"]);
}

#[test]
fn git_facade_status_binds_repo_root_and_uses_invalidation_generation() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    repository_with_commit(&repository);
    let project = repository.join("nested/project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(repository.join("tracked.txt"), b"changed").unwrap();
    let grants = vec![PathGrant::repo_root(
        CanonicalPath::new(&repository).unwrap(),
    )];
    let facade = GitFacade::default();

    let first = facade
        .status(
            &CanonicalPath::new(&project).unwrap(),
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();
    assert_eq!(
        first
            .worktree_root
            .as_ref()
            .unwrap()
            .canonical_path()
            .as_path(),
        dunce::canonicalize(&repository).unwrap()
    );
    std::fs::write(repository.join("new.txt"), b"new").unwrap();
    let cached = facade
        .status(
            &CanonicalPath::new(&project).unwrap(),
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();
    assert_eq!(cached.revision, first.revision);

    facade.invalidate();
    let refreshed = facade
        .status(
            &CanonicalPath::new(&project).unwrap(),
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();
    assert_ne!(refreshed.revision, first.revision);
}
