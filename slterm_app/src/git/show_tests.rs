use std::{path::Path, str::FromStr as _};

use slterm_document::{PAGE_SOURCE_BYTES, RepoPath};
use slterm_path::PathGrant;

use super::test_support::{canonical, committed_repository, git, repository_binding};
use super::{GitError, GitFacade, GitShowContent, GitShowSnapshot};

fn show_in(repository: &Path, path: &str, generation: u64) -> Result<GitShowSnapshot, GitError> {
    let grants = vec![PathGrant::repo_root(canonical(repository))];
    let facade = GitFacade::default();
    let binding = repository_binding(repository);
    facade.show(
        &binding,
        &RepoPath::from_str(path).unwrap(),
        &grants,
        crate::app_shell::authorization::current_generation(),
        generation,
    )
}

fn show_committed(file: &[u8]) -> GitShowSnapshot {
    let (_temp, repository) = committed_repository(&[("tracked.txt", file)], "initial");
    show_in(&repository, "tracked.txt", 1).unwrap()
}

#[test]
fn gitshow_large_and_binary_degradation() {
    let regular = show_committed(&vec![b'x'; 1_000_000]);
    assert!(matches!(regular.content(), GitShowContent::Text { .. }));
    assert!(!regular.requires_size_notice());

    let noticed = show_committed(&vec![b'x'; 1_000_001]);
    assert!(matches!(noticed.content(), GitShowContent::Text { .. }));
    assert!(noticed.requires_size_notice());

    let largest_inline = show_committed(&vec![b'x'; 10_000_000]);
    assert!(matches!(
        largest_inline.content(),
        GitShowContent::Text { .. }
    ));
    assert!(largest_inline.requires_size_notice());

    let paged = show_committed(&vec![b'x'; 10_000_001]);
    let source = match paged.content() {
        GitShowContent::Paged(source) => source,
        _ => panic!("大文本必须分页"),
    };
    assert!(source.index().len() > 1);
    let restored = (0..source.index().len())
        .map(|page| paged.page_text(page).unwrap())
        .collect::<String>();
    assert_eq!(restored.len(), 10_000_001);
    assert!(restored.bytes().all(|byte| byte == b'x'));

    let (_temp, repository) = committed_repository(&[("tracked.txt", b"before\0after")], "initial");
    let binary = show_in(&repository, "tracked.txt", 1).unwrap();
    assert!(matches!(binary.content(), GitShowContent::Binary));
    let transfer_root = tempfile::tempdir().unwrap();
    let mut transfer_path = None;
    let opened = super::system_open::open_snapshot_at(&binary, transfer_root.path(), |path| {
        assert_eq!(std::fs::read(path).unwrap(), b"before\0after");
        transfer_path = Some(path.to_path_buf());
        Ok(())
    })
    .unwrap();
    let transfer_path = transfer_path.unwrap();
    assert!(!transfer_path.starts_with(&repository));
    assert_eq!(transfer_path.extension().unwrap(), "txt");
    assert!(transfer_path.metadata().unwrap().permissions().readonly());
    drop(opened);
    assert!(!transfer_path.exists());
    assert!(
        git(&repository, &["status", "--porcelain"])
            .stdout
            .is_empty()
    );
    let failed = super::system_open::open_snapshot_at(&binary, transfer_root.path(), |_| {
        Err(std::io::Error::other("injected system opener failure"))
    });
    assert!(failed.is_err());
    assert_eq!(std::fs::read_dir(transfer_root.path()).unwrap().count(), 0);

    let invalid = show_committed(b"\xff");
    assert!(matches!(invalid.content(), GitShowContent::InvalidUtf8));
}

#[test]
fn gitshow_paging_preserves_unicode_and_crlf() {
    let mut text = format!(
        "{}😀\r\nnext\r\n",
        "a".repeat(PAGE_SOURCE_BYTES as usize - 2)
    );
    text.push_str(&"x".repeat(10_000_001 - text.len()));

    let snapshot = show_committed(text.as_bytes());
    let source = match snapshot.content() {
        GitShowContent::Paged(source) => source,
        _ => panic!("大文本必须分页"),
    };
    let restored = (0..source.index().len())
        .map(|page| snapshot.page_text(page).unwrap())
        .collect::<String>();

    assert_eq!(restored, text.replace("\r\n", "\n"));
}

#[test]
fn gitshow_missing_object_preserves_error() {
    let (_temp, repository) =
        committed_repository(&[("tracked.txt", b"fixed object\n")], "initial");
    let output = git(&repository, &["ls-tree", "HEAD", "--", "tracked.txt"]);
    let metadata = std::str::from_utf8(&output.stdout).unwrap();
    let object = metadata.split_whitespace().nth(2).unwrap();
    let object_path = repository
        .join(".git/objects")
        .join(&object[..2])
        .join(&object[2..]);
    let preserved = object_path.with_extension("preserved");
    std::fs::rename(&object_path, &preserved).unwrap();
    std::fs::write(repository.join("tracked.txt"), b"must not fallback\n").unwrap();

    assert!(matches!(
        show_in(&repository, "tracked.txt", 13),
        Err(GitError::ObjectUnavailable)
    ));
    assert!(preserved.is_file());
}
