use std::{path::Path, str::FromStr};

use slterm_document::CommitId;
use slterm_path::{CanonicalPath, PathGrant};

use super::{GitError, GitFacade};

fn canonical(path: impl AsRef<Path>) -> CanonicalPath {
    CanonicalPath::new(path.as_ref()).unwrap()
}

fn git(repository: &Path, args: &[&str]) -> std::process::Output {
    super::command(repository).args(args).output().unwrap()
}

fn init_repository(repository: &Path) {
    std::fs::create_dir_all(repository).unwrap();
    assert!(git(repository, &["init", "--quiet"]).status.success());
    assert!(
        git(repository, &["config", "user.name", "slTerminal Test"])
            .status
            .success()
    );
    assert!(
        git(
            repository,
            &["config", "user.email", "slterm-test@example.invalid"]
        )
        .status
        .success()
    );
}

fn commit_file(repository: &Path, contents: &[u8]) {
    std::fs::write(repository.join("tracked.txt"), contents).unwrap();
    assert!(
        git(repository, &["add", "--", "tracked.txt"])
            .status
            .success()
    );
    assert!(
        git(repository, &["commit", "--quiet", "-m", "test"])
            .status
            .success()
    );
}

fn head(repository: &Path) -> CommitId {
    let output = git(repository, &["rev-parse", "HEAD"]);
    assert!(output.status.success());
    CommitId::from_str(std::str::from_utf8(&output.stdout).unwrap().trim()).unwrap()
}

#[test]
fn git_facade_captures_and_revalidates_real_repository_binding() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    init_repository(&repository);
    commit_file(&repository, b"first");
    let project = repository.join("nested/project");
    std::fs::create_dir_all(&project).unwrap();
    let grants = vec![PathGrant::repo_root(canonical(&repository))];
    let facade = GitFacade::default();

    let original = facade
        .repository_binding(
            &canonical(&project),
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();
    assert_eq!(original.head(), &head(&repository));
    assert_eq!(
        original.worktree_root().canonical_path().as_path(),
        dunce::canonicalize(&repository).unwrap()
    );
    assert!(original.git_dir().file_identity().is_some());
    assert!(original.common_dir().file_identity().is_some());

    let original_head = original.head().clone();
    commit_file(&repository, b"second");
    let current = facade
        .repository_binding(
            &canonical(&project),
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();
    assert_ne!(current.head(), original.head());
    facade
        .revalidate_binding(
            &original,
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .unwrap();

    let relocated = temp.path().join("relocated");
    std::fs::rename(&repository, &relocated).unwrap();
    assert!(matches!(
        facade.revalidate_binding(
            &original,
            &grants,
            crate::app_shell::authorization::current_generation()
        ),
        Err(GitError::BindingUnavailable)
    ));
    assert_eq!(original.head(), &original_head);
}

#[test]
fn git_facade_repository_capture_never_initializes_a_non_repository() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("plain");
    std::fs::create_dir(&directory).unwrap();
    let grants = vec![PathGrant::repo_root(canonical(&directory))];
    let facade = GitFacade::default();

    assert!(matches!(
        facade.repository_binding(
            &canonical(&directory),
            &grants,
            crate::app_shell::authorization::current_generation()
        ),
        Err(GitError::NotRepository(_))
    ));
    assert!(!directory.join(".git").exists());
}

/// Git 读取/绑定/刷新路径必须按请求捕获代次与进程当前代次比较，推进后旧请求失败。
#[test]
fn git_facade_rejects_requests_captured_before_authorization_generation_advance() {
    let temp = tempfile::tempdir().unwrap();
    let repository = temp.path().join("repo");
    init_repository(&repository);
    commit_file(&repository, b"first");
    let root = canonical(&repository);
    let file = canonical(repository.join("tracked.txt"));
    let grants = vec![PathGrant::repo_root(root.clone())];
    let facade = GitFacade::default();
    let old = crate::app_shell::authorization::current_generation();
    let binding = facade.repository_binding(&root, &grants, old).unwrap();
    let diff = facade
        .diff_binding_for_path(&root, &file, &grants, old)
        .unwrap();
    facade.status(&root, &grants, old).unwrap();
    facade.revalidate_binding(&binding, &grants, old).unwrap();
    facade.refresh_diff_binding(&diff, &grants, old).unwrap();
    let path = slterm_document::RepoPath::from_str("tracked.txt").unwrap();
    facade.show(&binding, &path, &grants, old, 1).unwrap();

    let advanced = crate::app_shell::authorization::advance_generation();
    assert!(advanced > old, "推进后的授权代次必须大于旧代次");
    assert!(matches!(
        facade.status(&root, &grants, old),
        Err(GitError::AccessDenied(_))
    ));
    assert!(matches!(
        facade.repository_binding(&root, &grants, old),
        Err(GitError::AccessDenied(_))
    ));
    assert!(matches!(
        facade.diff_binding_for_path(&root, &file, &grants, old),
        Err(GitError::AccessDenied(_))
    ));
    assert!(matches!(
        facade.revalidate_binding(&binding, &grants, old),
        Err(GitError::BindingUnavailable)
    ));
    assert!(matches!(
        facade.refresh_diff_binding(&diff, &grants, old),
        Err(GitError::BindingUnavailable)
    ));
    assert!(matches!(
        facade.show(&binding, &path, &grants, old, 2),
        Err(GitError::BindingUnavailable)
    ));

    // 新请求捕获当前代次仍然可用。
    let current = crate::app_shell::authorization::current_generation();
    facade.status(&root, &grants, current).unwrap();
    facade.repository_binding(&root, &grants, current).unwrap();
}
