use std::{
    io,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex},
};

use slterm_path::{CanonicalPath, PathGrant};
use slterm_sidebar::FileTreeRoot;
use slterm_workspace::ProjectId;

use super::file_operation_service::{
    FileOperationError, FileOperationOutcome, FileOperationService, RecycleBin,
};

struct TestRecycleBin {
    paths: Mutex<Vec<PathBuf>>,
}

impl TestRecycleBin {
    fn new() -> Self {
        Self {
            paths: Mutex::new(Vec::new()),
        }
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.paths.lock().unwrap().clone()
    }
}

impl RecycleBin for TestRecycleBin {
    fn send_to_recycle_bin(&self, path: &Path) -> io::Result<()> {
        self.paths.lock().unwrap().push(path.to_path_buf());
        let metadata = std::fs::symlink_metadata(path)?;
        if crate::platform::file_operations::is_reparse_point(&metadata) {
            match std::fs::remove_dir(path) {
                Ok(()) => Ok(()),
                Err(error) => match std::fs::remove_file(path) {
                    Ok(()) => Ok(()),
                    Err(_) => Err(error),
                },
            }
        } else if metadata.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    }
}

fn canonical(path: impl Into<PathBuf>) -> CanonicalPath {
    CanonicalPath::new(path).unwrap()
}

fn root() -> FileTreeRoot {
    FileTreeRoot::Project(ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap())
}

fn service() -> (FileOperationService, Arc<TestRecycleBin>) {
    let recycle_bin = Arc::new(TestRecycleBin::new());
    (
        FileOperationService::with_recycle_bin_for_test(recycle_bin.clone()),
        recycle_bin,
    )
}

fn create_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success(), "Windows 必须能创建临时目录 junction");
}

#[test]
fn operation_plan_rejects_stale_authorization_generation() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let file = canonical(temp.path().join("victim.txt"));
    std::fs::write(file.as_path(), b"keep").unwrap();
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &file, &grants).unwrap();
    assert_eq!(
        plan.authorization_generation_for_test(),
        crate::app_shell::authorization::current_generation(),
        "计划代次必须来自进程级授权单源"
    );
    crate::app_shell::authorization::advance_generation();

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Unauthorized)
    ));
    assert_eq!(std::fs::read(file.as_path()).unwrap(), b"keep");
    assert!(recycle_bin.paths().is_empty());

    let created = canonical(temp.path().join("not-created.txt"));
    let create_plan = service.plan_create_file(root(), &created, &grants).unwrap();
    assert_eq!(
        create_plan.authorization_generation_for_test(),
        crate::app_shell::authorization::current_generation()
    );
    crate::app_shell::authorization::advance_generation();
    assert!(matches!(
        service.execute(&create_plan, &grants),
        Err(FileOperationError::Unauthorized)
    ));
    assert!(!created.as_path().exists());
}

/// 删除链接条目只移除链接对象；目标内容与另一个链接目标都保留。
#[test]
fn deleting_a_link_entry_keeps_the_link_target() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let outside_path = temp.path().join("outside");
    std::fs::create_dir(&project_path).unwrap();
    std::fs::create_dir(&outside_path).unwrap();
    std::fs::write(outside_path.join("keep.txt"), b"keep").unwrap();
    let link_path = project_path.join("linked");
    create_junction(&link_path, &outside_path);

    let project = canonical(&project_path);
    let grants = vec![PathGrant::project_root(project)];
    let link = canonical(&link_path);
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &link, &grants).unwrap();
    assert_eq!(
        service.execute(&plan, &grants).unwrap(),
        FileOperationOutcome::Completed
    );

    assert_eq!(recycle_bin.paths(), vec![link_path.clone()]);
    assert_eq!(
        std::fs::read(outside_path.join("keep.txt")).unwrap(),
        b"keep"
    );
}

/// 链接目录内部的新建作用于目标内容；链接目标在项目根外同样可写。
#[test]
fn creating_inside_a_link_directory_writes_to_the_target_outside_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let outside_path = temp.path().join("outside");
    std::fs::create_dir(&project_path).unwrap();
    std::fs::create_dir(&outside_path).unwrap();
    let link_path = project_path.join("linked");
    create_junction(&link_path, &outside_path);

    let project = canonical(&project_path);
    let grants = vec![PathGrant::project_root(project)];
    let (service, _) = service();
    let target = canonical(link_path.join("created.txt"));
    let audit = crate::audit::test_support::capture_events();
    let plan = service.plan_create_file(root(), &target, &grants).unwrap();
    service.execute(&plan, &grants).unwrap();

    assert!(outside_path.join("created.txt").is_file());
    let events = audit.text();
    assert!(
        events.contains("file_link_write"),
        "经链接写入必须进入审计通道: {events}"
    );
    assert!(events.contains("link_target"), "审计来源必须标记链接目标");
}
