use std::{
    io,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex},
};

use slterm_path::{CanonicalPath, PathGrant};
use slterm_settings::AgentRootId;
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
fn operation_plan_executes_single_create_rename_and_recycle_delete() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let root = root();
    let (service, recycle_bin) = service();

    let file = canonical(temp.path().join("new.txt"));
    let plan = service
        .plan_create_file(root.clone(), &file, &grants)
        .unwrap();
    assert_eq!(
        service.execute(&plan, &grants).unwrap(),
        FileOperationOutcome::Completed
    );
    assert_eq!(std::fs::read(file.as_path()).unwrap(), b"");

    let directory = canonical(temp.path().join("empty"));
    let plan = service
        .plan_create_directory(root.clone(), &directory, &grants)
        .unwrap();
    service.execute(&plan, &grants).unwrap();
    assert!(directory.as_path().is_dir());
    assert_eq!(std::fs::read_dir(directory.as_path()).unwrap().count(), 0);

    let renamed = canonical(temp.path().join("renamed.txt"));
    let plan = service
        .plan_rename(root.clone(), &file, &renamed, &grants)
        .unwrap();
    service.execute(&plan, &grants).unwrap();
    assert!(!file.as_path().exists());
    assert!(renamed.as_path().is_file());

    std::fs::write(renamed.as_path(), b"delete me").unwrap();
    let plan = service.plan_delete(root, &renamed, &grants).unwrap();
    service.execute(&plan, &grants).unwrap();
    assert!(!renamed.as_path().exists());
    assert_eq!(recycle_bin.paths(), vec![renamed.as_path().to_path_buf()]);
}

#[test]
fn operation_plan_rejects_replaced_create_parent() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let parent_path = temp.path().join("parent");
    std::fs::create_dir(&parent_path).unwrap();
    let target = canonical(parent_path.join("new.txt"));
    let (service, _) = service();
    let plan = service.plan_create_file(root(), &target, &grants).unwrap();

    std::fs::remove_dir(&parent_path).unwrap();
    std::fs::create_dir(&parent_path).unwrap();

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert!(!target.as_path().exists());
}

#[test]
fn operation_plan_rejects_replaced_rename_destination_parent() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let source = canonical(temp.path().join("source.txt"));
    std::fs::write(source.as_path(), b"source").unwrap();
    let parent_path = temp.path().join("destination");
    std::fs::create_dir(&parent_path).unwrap();
    let destination = canonical(parent_path.join("renamed.txt"));
    let (service, _) = service();
    let plan = service
        .plan_rename(root(), &source, &destination, &grants)
        .unwrap();

    std::fs::remove_dir(&parent_path).unwrap();
    std::fs::create_dir(&parent_path).unwrap();

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert_eq!(std::fs::read(source.as_path()).unwrap(), b"source");
    assert!(!destination.as_path().exists());
}

#[test]
fn operation_plan_rejects_replaced_file_identity_without_mutating_it() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let file = canonical(temp.path().join("victim.txt"));
    std::fs::write(file.as_path(), b"original").unwrap();
    let modified = std::fs::metadata(file.as_path())
        .unwrap()
        .modified()
        .unwrap();
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &file, &grants).unwrap();

    std::fs::remove_file(file.as_path()).unwrap();
    std::fs::write(file.as_path(), b"original").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(file.as_path())
        .unwrap()
        .set_modified(modified)
        .unwrap();

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert_eq!(std::fs::read(file.as_path()).unwrap(), b"original");
    assert!(recycle_bin.paths().is_empty());
}

#[test]
fn operation_plan_rejects_content_change_without_identity_change() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let file = canonical(temp.path().join("victim.txt"));
    std::fs::write(file.as_path(), b"original").unwrap();
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &file, &grants).unwrap();

    std::fs::write(file.as_path(), b"changed").unwrap();

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert_eq!(std::fs::read(file.as_path()).unwrap(), b"changed");
    assert!(recycle_bin.paths().is_empty());
}

#[test]
fn operation_plan_treats_externally_deleted_target_as_completed() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let file = canonical(temp.path().join("victim.txt"));
    std::fs::write(file.as_path(), b"original").unwrap();
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &file, &grants).unwrap();

    std::fs::remove_file(file.as_path()).unwrap();

    assert_eq!(
        service.execute(&plan, &grants).unwrap(),
        FileOperationOutcome::AlreadyAbsent
    );
    assert!(recycle_bin.paths().is_empty());
}

#[test]
fn operation_plan_rejects_dangling_reparse_point_as_still_present() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let original_path = project_path.join("original");
    std::fs::create_dir(&project_path).unwrap();
    std::fs::create_dir(&original_path).unwrap();
    let link_path = project_path.join("linked");
    create_junction(&link_path, &original_path);

    let project = canonical(&project_path);
    let grants = vec![PathGrant::project_root(project)];
    let link = canonical(&link_path);
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &link, &grants).unwrap();

    std::fs::remove_dir(&link_path).unwrap();
    create_junction(&link_path, &temp.path().join("missing"));

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert!(std::fs::symlink_metadata(&link_path).is_ok());
    assert!(recycle_bin.paths().is_empty());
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

#[test]
fn explorer_copy_capability_union() {
    let temp = tempfile::tempdir().unwrap();
    let agent_path = temp.path().join("agent");
    let project_path = temp.path().join("project");
    std::fs::create_dir(&agent_path).unwrap();
    std::fs::create_dir(&project_path).unwrap();
    let source = canonical(agent_path.join("source.txt"));
    std::fs::write(source.as_path(), b"cross root copy").unwrap();
    let agent = canonical(&agent_path);
    let project = canonical(&project_path);
    let grants = vec![
        PathGrant::agent_root(agent, false, false),
        PathGrant::project_root(project),
    ];
    let agent_root =
        FileTreeRoot::Agent(AgentRootId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap());
    let project_root = root();
    let (service, _) = service();

    let target = canonical(project_path.join("copied.txt"));
    let plan = service
        .plan_copy(
            agent_root.clone(),
            project_root.clone(),
            &source,
            &target,
            &grants,
        )
        .unwrap();
    service.execute(&plan, &grants).unwrap();
    assert_eq!(std::fs::read(target.as_path()).unwrap(), b"cross root copy");
    assert_eq!(std::fs::read(source.as_path()).unwrap(), b"cross root copy");

    let reverse_target = canonical(agent_path.join("rejected.txt"));
    assert!(matches!(
        service.plan_copy(project_root, agent_root, &target, &reverse_target, &grants,),
        Err(FileOperationError::Unauthorized)
    ));
    assert!(!reverse_target.as_path().exists());
}

#[test]
fn explorer_rechecks_links_before_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let original_path = project_path.join("original");
    let outside_path = temp.path().join("outside");
    for directory in [&project_path, &original_path, &outside_path] {
        std::fs::create_dir(directory).unwrap();
    }
    std::fs::write(original_path.join("original.txt"), b"original").unwrap();
    std::fs::write(outside_path.join("outside.txt"), b"outside").unwrap();
    let link_path = project_path.join("linked");
    create_junction(&link_path, &original_path);

    let project = canonical(&project_path);
    let grants = vec![PathGrant::project_root(project)];
    let link = canonical(&link_path);
    let (service, recycle_bin) = service();
    let plan = service.plan_delete(root(), &link, &grants).unwrap();

    std::fs::remove_dir(&link_path).unwrap();
    create_junction(&link_path, &outside_path);

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert!(outside_path.join("outside.txt").is_file());
    assert!(original_path.join("original.txt").is_file());
    assert!(recycle_bin.paths().is_empty());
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

/// 重命名链接条目搬移链接对象，目标目录与内容保持原位。
#[test]
fn renaming_a_link_entry_keeps_the_link_target_in_place() {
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
    let (service, _) = service();
    let source = canonical(&link_path);
    let destination = canonical(project_path.join("renamed"));
    let plan = service
        .plan_rename(root(), &source, &destination, &grants)
        .unwrap();
    service.execute(&plan, &grants).unwrap();

    assert_eq!(
        std::fs::read(outside_path.join("keep.txt")).unwrap(),
        b"keep"
    );
    assert!(
        std::fs::symlink_metadata(&link_path).is_err(),
        "旧链接条目必须消失"
    );
    assert!(
        std::fs::symlink_metadata(project_path.join("renamed"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "新位置必须是链接对象"
    );
    assert_eq!(
        std::fs::read(project_path.join("renamed/keep.txt")).unwrap(),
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

/// Agent 根只读不约束链接目标内容，但链接条目本身仍拒绝写操作。
#[test]
fn agent_root_link_grants_target_writes_but_not_entry_operations() {
    let temp = tempfile::tempdir().unwrap();
    let agent_path = temp.path().join("agent");
    let outside_path = temp.path().join("outside");
    std::fs::create_dir(&agent_path).unwrap();
    std::fs::create_dir(&outside_path).unwrap();
    let link_path = agent_path.join("linked");
    create_junction(&link_path, &outside_path);

    let agent = canonical(&agent_path);
    let grants = vec![PathGrant::agent_root(agent, false, false)];
    let (service, _) = service();
    let target = canonical(link_path.join("created.txt"));
    let plan = service.plan_create_file(root(), &target, &grants).unwrap();
    service.execute(&plan, &grants).unwrap();
    assert!(outside_path.join("created.txt").is_file());

    let link = canonical(&link_path);
    assert!(matches!(
        service.plan_delete(root(), &link, &grants),
        Err(FileOperationError::Unauthorized)
    ));
}

/// 计划与执行之间链接目标被改指：操作失败且目标目录零修改。
#[test]
fn retargeted_link_aborts_plan_with_zero_writes() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let outside_path = temp.path().join("outside");
    let other_path = temp.path().join("other");
    for directory in [&project_path, &outside_path, &other_path] {
        std::fs::create_dir(directory).unwrap();
    }
    let link_path = project_path.join("linked");
    create_junction(&link_path, &outside_path);

    let project = canonical(&project_path);
    let grants = vec![PathGrant::project_root(project)];
    let (service, _) = service();
    let target = canonical(link_path.join("created.txt"));
    let plan = service.plan_create_file(root(), &target, &grants).unwrap();

    std::fs::remove_dir(&link_path).unwrap();
    create_junction(&link_path, &other_path);

    assert!(matches!(
        service.execute(&plan, &grants),
        Err(FileOperationError::Changed)
    ));
    assert!(!outside_path.join("created.txt").exists());
    assert!(!other_path.join("created.txt").exists());
}

/// 复制链接条目复制链接对象，不递归复制目标内容。
#[test]
fn copying_a_link_entry_copies_the_link_object() {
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
    let (service, _) = service();
    let source = canonical(&link_path);
    let destination = canonical(project_path.join("copied"));
    let plan = service
        .plan_copy(root(), root(), &source, &destination, &grants)
        .unwrap();
    service.execute(&plan, &grants).unwrap();

    let copied = project_path.join("copied");
    assert!(
        std::fs::symlink_metadata(&copied)
            .unwrap()
            .file_type()
            .is_symlink(),
        "复制结果必须是链接对象"
    );
    assert_eq!(std::fs::read(copied.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(
        std::fs::read(outside_path.join("keep.txt")).unwrap(),
        b"keep"
    );
}

/// 托管文件与 sidecar marker 在 CRUD 计划层即被硬拒绝，不依赖子树授权排除。
#[test]
fn managed_paths_are_rejected_for_create_and_delete() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let (service, recycle_bin) = service();

    let statusline = canonical(temp.path().join("slterm-statusline.ps1"));
    assert!(matches!(
        service.plan_create_file(root(), &statusline, &grants),
        Err(FileOperationError::Unauthorized)
    ));

    let plugin = temp.path().join("plugin.js");
    std::fs::write(&plugin, "managed").unwrap();
    std::fs::write(temp.path().join("plugin.js.slterm-managed"), "hash").unwrap();
    let plugin = canonical(plugin);
    assert!(matches!(
        service.plan_delete(root(), &plugin, &grants),
        Err(FileOperationError::Unauthorized)
    ));
    assert!(recycle_bin.paths().is_empty());
}

/// 安装器接管的共享配置在 CRUD 计划层被拒绝。
#[test]
fn managed_cli_config_is_rejected_for_crud() {
    let temp = tempfile::tempdir().unwrap();
    let project = canonical(temp.path());
    let grants = vec![PathGrant::project_root(project)];
    let (service, _recycle_bin) = service();
    let config = temp.path().join("settings.json");
    std::fs::write(&config, "{}").unwrap();
    let config = canonical(config);
    crate::ai_hook::set_managed_cli_configs_for_test(&[config.as_path().to_path_buf()]);
    assert!(matches!(
        service.plan_delete(root(), &config, &grants),
        Err(FileOperationError::Unauthorized)
    ));
    crate::ai_hook::set_managed_cli_configs_for_test(&[]);
}

/// 永久删除计划明确区分文件/链接与普通目录：普通目录在计划层以封闭类别拒绝。
#[test]
fn permanent_delete_accepts_files_and_links_but_rejects_plain_directories() {
    let temp = tempfile::tempdir().unwrap();
    let project_path = temp.path().join("project");
    let outside_path = temp.path().join("outside");
    let directory_path = project_path.join("plain-dir");
    std::fs::create_dir_all(&directory_path).unwrap();
    std::fs::create_dir_all(&outside_path).unwrap();
    std::fs::write(outside_path.join("keep.txt"), b"keep").unwrap();
    let file_path = project_path.join("victim.txt");
    std::fs::write(&file_path, b"remove").unwrap();
    let link_path = project_path.join("linked");
    create_junction(&link_path, &outside_path);

    let grants = vec![PathGrant::project_root(canonical(&project_path))];
    let (service, _) = service();

    let file = canonical(&file_path);
    let file_plan = service
        .plan_delete_permanent(root(), &file, &grants)
        .expect("普通文件允许永久删除");
    assert_eq!(
        service.execute(&file_plan, &grants).unwrap(),
        FileOperationOutcome::Completed
    );
    assert!(!file_path.exists());

    let link = canonical(&link_path);
    let link_plan = service
        .plan_delete_permanent(root(), &link, &grants)
        .expect("reparse 链接允许永久删除");
    assert_eq!(
        service.execute(&link_plan, &grants).unwrap(),
        FileOperationOutcome::Completed
    );
    assert!(std::fs::symlink_metadata(&link_path).is_err());
    assert!(outside_path.join("keep.txt").is_file());

    let directory = canonical(&directory_path);
    assert!(matches!(
        service.plan_delete_permanent(root(), &directory, &grants),
        Err(FileOperationError::Unsupported)
    ));
    assert!(directory_path.is_dir());
}
