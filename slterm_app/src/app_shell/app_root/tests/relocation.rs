//! 项目根重定位：冲突与 Hooks 草稿守卫、历史归属重算、既有绑定保持。

use std::str::FromStr as _;

use slterm_agents::AgentKind;
use slterm_document::RepoPath;
use slterm_workspace::ProjectRegistryError;

use super::super::diff::DiffOpenRequest;
use super::super::git_show::GitShowOpenRequest;
use super::super::navigation::deepest_project_for_cwd;
use super::open_root_with_windows;
use super::*;
use crate::ai_hook::draft_host::{HooksDraft, HooksDraftKey, HooksDraftLayer, HooksDraftOwner};
use crate::platform::windows_integration::FakeWindowsIntegration;
use std::sync::Arc;

fn relocate(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    id: ProjectId,
    new_root: CanonicalPath,
) -> Result<(), AppRootError> {
    window.update(|_, cx| {
        root.update(cx, |root, cx| {
            root.relocate_project_from_request(id, new_root, false, cx)
        })
    })
}

fn attribute(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    cwd: &CanonicalPath,
) -> Option<ProjectId> {
    root.read_with(cx, |root, _| {
        deepest_project_for_cwd(
            root.snapshot
                .registry()
                .projects()
                .iter()
                .map(|project| (project.id(), project.root())),
            cwd,
        )
    })
}

fn draft_key(panel: PanelId, layer: HooksDraftLayer) -> HooksDraftKey {
    HooksDraftKey {
        owner: HooksDraftOwner::Panel(panel),
        agent: AgentKind::Claude,
        layer,
    }
}

fn clean_draft() -> HooksDraft {
    let text = r#"{"Stop":[]}"#;
    HooksDraft::loaded(
        None,
        text.to_owned(),
        crate::ai_hook::draft::parse_hooks_json(text).unwrap(),
    )
}

/// 冲突与 Project／Local 未提交草稿必须先解决；干净草稿与 User 草稿不阻塞；
/// 重定位后历史按最新词法根重算，既有终端 cwd 保持。
#[gpui::test]
fn navigation_relocation_guards_and_reassigns_history(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "C:/work/old");
    new_generated_terminal(&root, &mut window);
    add_project(&root, &mut window, PROJECT_B, "C:/other");
    assert_eq!(state.borrow().attempts, 1);

    let old_root = path("C:/work/old");
    let new_root = path("C:/work/new");
    let new_cwd = path("C:/work/new/sub");
    let old_cwd = path("C:/work/old/sub");
    assert_eq!(attribute(&root, cx, &new_cwd), None);
    assert_eq!(attribute(&root, cx, &old_cwd), Some(project_id(PROJECT_A)));

    let conflict = relocate(&root, &mut window, project_id(PROJECT_A), path("C:/other"));
    assert!(
        matches!(
            conflict,
            Err(AppRootError::Project(
                slterm_workspace::ProjectCommandError::Registry(
                    ProjectRegistryError::DuplicateRoot(id)
                )
            )) if id == project_id(PROJECT_B)
        ),
        "新根与既有项目冲突必须拒绝: {conflict:?}"
    );
    assert_eq!(project_root(&root, cx, project_id(PROJECT_A)), old_root);

    let panel = PanelIdAllocator::new(7).allocate().unwrap();
    let local_key = draft_key(panel, HooksDraftLayer::Local(project_id(PROJECT_A)));
    root.update(cx, |root, _| {
        let mut dirty = clean_draft();
        dirty.set_text(r#"{"Stop":[{"hooks":[{"type":"command","command":"edited"}]}]}"#);
        root.hook_drafts.insert(local_key, dirty);
    });
    let blocked = relocate(&root, &mut window, project_id(PROJECT_A), new_root.clone());
    assert!(
        matches!(blocked, Err(AppRootError::HooksDraftPending)),
        "未提交的 Project／Local 草稿必须拒绝: {blocked:?}"
    );
    assert_eq!(project_root(&root, cx, project_id(PROJECT_A)), old_root);

    root.update(cx, |root, _| {
        root.hook_drafts.clear_project(project_id(PROJECT_A));
        root.hook_drafts.insert(
            draft_key(panel, HooksDraftLayer::Project(project_id(PROJECT_A))),
            clean_draft(),
        );
        root.hook_drafts.insert(local_key, clean_draft());
        root.hook_drafts
            .insert(draft_key(panel, HooksDraftLayer::User), clean_draft());
    });
    relocate(&root, &mut window, project_id(PROJECT_A), new_root.clone()).unwrap();
    assert_eq!(project_root(&root, cx, project_id(PROJECT_A)), new_root);

    assert_eq!(attribute(&root, cx, &new_cwd), Some(project_id(PROJECT_A)));
    assert_eq!(
        attribute(&root, cx, &old_cwd),
        None,
        "旧根历史不得继续归属原项目"
    );
    root.read_with(cx, |root, _| {
        let terminal = root
            .snapshot
            .terminals()
            .find(|terminal| terminal.project_id() == project_id(PROJECT_A))
            .expect("既有终端必须保留");
        assert_eq!(terminal.cwd(), &old_root, "根重定位不得改写既有终端 cwd");
    });
    assert_eq!(state.borrow().attempts, 1, "重定位不得重建 PTY");
}

/// 根路径变化即授权撤销：授权代次必须推进，旧计划与在途保存失效。
#[gpui::test]
fn project_relocation_advances_the_authorization_generation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let old_root = temp.path().join("old");
    let new_root = temp.path().join("new");
    std::fs::create_dir(&old_root).unwrap();
    std::fs::create_dir(&new_root).unwrap();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, &old_root);
    let before = root.read_with(cx, |root, _| root.current_authorization_generation());
    let new_root = CanonicalPath::new(dunce::canonicalize(&new_root).unwrap()).unwrap();
    relocate(&root, &mut window, project_id(PROJECT_A), new_root.clone()).unwrap();
    let after = root.read_with(cx, |root, _| root.current_authorization_generation());
    assert!(
        after > before,
        "重定位后授权代次必须推进: {before} -> {after}"
    );
}

/// 决定面取消：根关联与草稿都不变。
#[gpui::test]
fn relocation_entry_cancel_keeps_root_and_drafts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    let new = temp.path().join("new");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    let windows = Arc::new(FakeWindowsIntegration::default());
    windows.set_folder_target(Some(new.clone()));
    let (root, mut window) = open_root_with_windows(cx, AppRootPersistence::empty(None), windows);
    add_project(&root, &mut window, PROJECT_A, &old);
    let panel = PanelIdAllocator::new(7).allocate().unwrap();
    root.update(cx, |root, _| {
        let mut dirty = clean_draft();
        dirty.set_text(r#"{"Stop":[{"hooks":[{"type":"command","command":"edited"}]}]}"#);
        root.hook_drafts.insert(
            draft_key(panel, HooksDraftLayer::Local(project_id(PROJECT_A))),
            dirty,
        );
    });
    let old_root = project_root(&root, cx, project_id(PROJECT_A));

    root_update(&mut window, &root, |root, window, cx| {
        root.start_project_relocation(project_id(PROJECT_A), window, cx);
    });
    for _ in 0..3 {
        park_both(&mut window, cx);
    }
    root_update(&mut window, &root, |root, window, cx| {
        root.cancel_close_decision(window, cx).unwrap();
    });

    assert_eq!(project_root(&root, cx, project_id(PROJECT_A)), old_root);
    root.read_with(cx, |root, _| {
        assert!(root.hook_drafts.project_has_drafts(project_id(PROJECT_A)));
        assert!(root.pending_project_relocation.is_none());
    });
}

/// 项目重定位在途与启动恢复失败屏障必须拒绝 Diff／GitShow 快照修改入口。
#[gpui::test]
fn relocation_and_recovery_barriers_reject_diff_and_gitshow_open(cx: &mut TestAppContext) {
    let (_temp, repository, binding) = super::gitshow::repository();
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, &repository);
    let file =
        CanonicalPath::new(dunce::canonicalize(repository.join("first.txt")).unwrap()).unwrap();
    super::documents::open_document(&root, &mut window, PROJECT_A, GROUP_A, file);
    let document = first_document(&root, cx);
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let before_panels = root.read_with(cx, |root, cx| {
        root.projects[&project_id(PROJECT_A)].read(cx).panels.len()
    });
    let open_diff = |root: &Entity<AppRoot>, window: &mut VisualTestContext| {
        root_update(window, root, |root, window, cx| {
            root.open_diff(
                DiffOpenRequest {
                    project_id: project_id(PROJECT_A),
                    target_group: Some(group_id(GROUP_A)),
                    document_id: document,
                    binding: binding.clone(),
                    path: RepoPath::from_str("first.txt").unwrap(),
                    focus: true,
                    target_line: None,
                },
                window,
                cx,
            )
        })
    };
    let open_gitshow = |root: &Entity<AppRoot>, window: &mut VisualTestContext| {
        root_update(window, root, |root, window, cx| {
            root.open_gitshow(
                GitShowOpenRequest {
                    project_id: project_id(PROJECT_A),
                    target_group: Some(group_id(GROUP_A)),
                    binding: binding.clone(),
                    path: RepoPath::from_str("first.txt").unwrap(),
                    focus: true,
                    activate_project: false,
                },
                window,
                cx,
            )
        })
    };

    root.update(cx, |root, _| {
        root.project_relocation_in_flight = Some(project_id(PROJECT_A));
    });
    assert!(matches!(
        open_diff(&root, &mut window),
        Err(AppRootError::ProjectRelocationInFlight)
    ));
    assert!(matches!(
        open_gitshow(&root, &mut window),
        Err(AppRootError::ProjectRelocationInFlight)
    ));

    root.update(cx, |root, _| {
        root.project_relocation_in_flight = None;
        root.project_snapshot_recovery_failed = true;
    });
    assert!(matches!(
        open_diff(&root, &mut window),
        Err(AppRootError::ProjectSnapshotRecoveryFailed)
    ));
    assert!(matches!(
        open_gitshow(&root, &mut window),
        Err(AppRootError::ProjectSnapshotRecoveryFailed)
    ));
    root.read_with(cx, |root, cx| {
        assert_eq!(root.snapshot(), &before);
        assert_eq!(
            root.projects[&project_id(PROJECT_A)].read(cx).panels.len(),
            before_panels,
            "屏障拒绝不得安装面板"
        );
    });
}
