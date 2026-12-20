use super::*;

fn absolute(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:/{path}"))
    } else {
        PathBuf::from(format!("/{path}"))
    }
}

fn canonical(path: &str) -> CanonicalPath {
    CanonicalPath::new(absolute(path)).unwrap()
}

fn resolved(path: &str) -> ResolvedPath {
    ResolvedPath::new(
        canonical(path),
        Some(FileIdentity {
            volume: 7,
            file: 99,
        }),
    )
}

fn request(operation: PathOperation, lexical_path: PathBuf) -> PathRequest {
    PathRequest {
        operation,
        lexical_path,
        root_hints: Vec::new(),
        session_grant: None,
        expected_authorization_generation: 7,
    }
}

fn authorize(
    operation: PathOperation,
    target: &ResolvedPath,
    grants: &[PathGrant],
) -> Result<PathAuthorization, PathDenial> {
    PathPolicy::authorize(&request(operation, absolute("request")), target, grants, 7)
}

fn authorize_session(
    operation: PathOperation,
    target: &ResolvedPath,
    grant: PathGrant,
) -> Result<PathAuthorization, PathDenial> {
    let mut request = request(operation, absolute("request"));
    request.session_grant = Some(grant);
    PathPolicy::authorize(&request, target, &[], 7)
}

/// 能力位按集合组合，不是一个授权布尔值。
#[test]
fn capabilities_support_set_algebra() {
    let read_write = Capabilities::READ.union(Capabilities::WRITE);
    assert!(read_write.contains(Capabilities::READ));
    assert!(read_write.contains(Capabilities::WRITE));
    assert!(!read_write.contains(Capabilities::TERMINAL_CWD));
    assert_eq!(
        read_write.intersection(Capabilities::WRITE),
        Capabilities::WRITE
    );
    assert!(Capabilities::empty().is_empty());
    assert!(Capabilities::empty().contains(Capabilities::empty()));
}

/// 持久根只获得各自声明的最小能力。
#[test]
fn persistent_roots_have_minimal_default_capabilities() {
    let target = resolved("root/file");
    let repo = PathGrant::repo_root(canonical("root"));
    assert_eq!(repo.path(), &canonical("root"));
    assert_eq!(repo.capabilities(), Capabilities::READ);
    assert_eq!(repo.persistence(), GrantPersistence::Persistent);
    assert!(authorize(PathOperation::Read, &target, std::slice::from_ref(&repo)).is_ok());
    assert_eq!(
        authorize(PathOperation::Write, &target, std::slice::from_ref(&repo)),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &[repo]),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd))
    );

    let agent = PathGrant::agent_root(canonical("root"), false, false);
    assert!(authorize(PathOperation::Read, &target, std::slice::from_ref(&agent)).is_ok());
    assert_eq!(
        authorize(PathOperation::Write, &target, std::slice::from_ref(&agent)),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &[agent]),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd))
    );

    let writable = PathGrant::agent_root(canonical("root"), true, false);
    assert!(
        authorize(
            PathOperation::Write,
            &target,
            std::slice::from_ref(&writable)
        )
        .is_ok()
    );
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &[writable]),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd))
    );
    let terminal = PathGrant::agent_root(canonical("root"), false, true);
    assert!(
        authorize(
            PathOperation::TerminalCwd,
            &target,
            std::slice::from_ref(&terminal)
        )
        .is_ok()
    );
    assert_eq!(
        authorize(PathOperation::Write, &target, &[terminal]),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
}

/// 只读嵌套根不否决另一根的写能力，删除写根立即失效。
#[test]
fn nested_roots_union_capabilities_without_read_only_veto() {
    let target = resolved("root/nested/file");
    let read_only = PathGrant::repo_root(canonical("root"));
    let writable = PathGrant::agent_root(canonical("root/nested"), true, false);
    let decision = authorize(
        PathOperation::Write,
        &target,
        &[read_only.clone(), writable],
    )
    .unwrap();
    assert_eq!(decision.capabilities(), Capabilities::WRITE);
    assert_eq!(decision.persistence(), GrantPersistence::Persistent);
    assert_eq!(
        authorize(
            PathOperation::Write,
            &target,
            std::slice::from_ref(&read_only)
        ),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
    assert!(authorize(PathOperation::Read, &target, &[read_only]).is_ok());
}

/// 会话与当次授权只覆盖精确文件和指定操作。
#[test]
fn session_and_one_shot_grants_do_not_expand() {
    let target = resolved("outside/document.md");
    let sibling = resolved("outside/other.md");
    let session = PathGrant::session_file_read(canonical("outside/document.md"));
    let decision = authorize_session(PathOperation::Read, &target, session.clone()).unwrap();
    assert_eq!(decision.persistence(), GrantPersistence::Session);
    for operation in [
        PathOperation::AutomaticRead,
        PathOperation::ResourceRead,
        PathOperation::TerminalCwd,
    ] {
        assert_eq!(
            authorize_session(operation, &target, session.clone()),
            Err(PathDenial::Unauthorized(operation))
        );
    }
    assert_eq!(
        authorize_session(PathOperation::Read, &sibling, session),
        Err(PathDenial::Unauthorized(PathOperation::Read))
    );

    let save_as = PathGrant::save_as_target(canonical("outside/document.md"));
    assert!(authorize_session(PathOperation::Write, &target, save_as.clone()).is_ok());
    assert_eq!(
        authorize_session(PathOperation::Read, &target, save_as),
        Err(PathDenial::Unauthorized(PathOperation::Read))
    );
    let output = PathGrant::output_target(canonical("outside/document.md"));
    let decision = authorize_session(PathOperation::Write, &target, output).unwrap();
    assert_eq!(decision.persistence(), GrantPersistence::OneShot);
}

/// 自动打开与 Markdown 资源读取只接受持久读授权。
#[test]
fn automatic_and_resource_reads_require_persistent_grants() {
    let target = resolved("root/file");
    for grant in [
        PathGrant::repo_root(canonical("root")),
        PathGrant::agent_root(canonical("root"), false, false),
    ] {
        assert!(
            authorize(
                PathOperation::AutomaticRead,
                &target,
                std::slice::from_ref(&grant)
            )
            .is_ok()
        );
        assert!(authorize(PathOperation::ResourceRead, &target, &[grant]).is_ok());
    }
}

/// 终端启动恢复同时需要终端与恢复能力。
#[test]
fn restored_terminal_cwd_requires_dedicated_capability() {
    let target = resolved("root");
    let project = PathGrant::project_root(canonical("root"));
    assert!(
        authorize(
            PathOperation::TerminalCwd,
            &target,
            std::slice::from_ref(&project)
        )
        .is_ok()
    );
    assert!(authorize(PathOperation::RestoreTerminalCwd, &target, &[project]).is_ok());

    let agent = PathGrant::agent_root(canonical("root"), false, true);
    assert!(
        authorize(
            PathOperation::TerminalCwd,
            &target,
            std::slice::from_ref(&agent)
        )
        .is_ok()
    );
    assert_eq!(
        authorize(PathOperation::RestoreTerminalCwd, &target, &[agent]),
        Err(PathDenial::Unauthorized(PathOperation::RestoreTerminalCwd))
    );
}

/// 内置集成授权不派生普通文件、目录或其他集成能力。
#[test]
fn integration_grants_cover_only_declared_files_and_operations() {
    let target = resolved("integration/hooks.json");
    let sibling = resolved("integration/other.json");
    let hooks = PathGrant::hooks_read_target(canonical("integration/hooks.json"));
    assert!(
        authorize(
            PathOperation::HooksRead,
            &target,
            std::slice::from_ref(&hooks)
        )
        .is_ok()
    );
    for operation in [PathOperation::Read, PathOperation::HooksWrite] {
        assert_eq!(
            authorize(operation, &target, std::slice::from_ref(&hooks)),
            Err(PathDenial::Unauthorized(operation))
        );
    }
    assert_eq!(
        authorize(PathOperation::HooksRead, &sibling, &[hooks]),
        Err(PathDenial::Unauthorized(PathOperation::HooksRead))
    );

    let history = PathGrant::history_quarantine_target(canonical("integration/hooks.json"));
    assert!(
        authorize(
            PathOperation::HistoryQuarantine,
            &target,
            std::slice::from_ref(&history)
        )
        .is_ok()
    );
    assert_eq!(
        authorize(PathOperation::HistoryRestore, &target, &[history]),
        Err(PathDenial::Unauthorized(PathOperation::HistoryRestore))
    );
    let restore = PathGrant::history_restore_target(canonical("integration/hooks.json"));
    assert!(authorize(PathOperation::HistoryRestore, &target, &[restore]).is_ok());
    let history_read = PathGrant::history_read_target(canonical("integration/hooks.json"));
    assert!(authorize(PathOperation::HistoryRead, &target, &[history_read]).is_ok());
    let hooks_write = PathGrant::hooks_write_target(canonical("integration/hooks.json"));
    assert!(authorize(PathOperation::HooksWrite, &target, &[hooks_write]).is_ok());
}

/// 同一词法路径重定向后按本次真实目标重新拒绝。
#[test]
fn redirected_target_does_not_inherit_old_path_authorization() {
    let grants = [PathGrant::project_root(canonical("root"))];
    let request = request(PathOperation::Write, absolute("root/link/file"));
    assert!(PathPolicy::authorize(&request, &resolved("root/inside/file"), &grants, 7).is_ok());
    assert_eq!(
        PathPolicy::authorize(&request, &resolved("outside/file"), &grants, 7),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
}

/// 授权代次失配默认拒绝，不能用旧结果继续执行。
#[test]
fn stale_authorization_generation_is_rejected() {
    let grants = [PathGrant::project_root(canonical("root"))];
    let request = request(PathOperation::Write, absolute("root/file"));
    assert_eq!(
        PathPolicy::authorize(&request, &resolved("root/file"), &grants, 8),
        Err(PathDenial::GenerationMismatch {
            expected: 7,
            actual: 8,
        })
    );
    assert!(PathPolicy::authorize(&request, &resolved("root/file"), &grants, 7).is_ok());
}

/// 相对、盘符相对、设备与父目录跳转路径不进入隐式授权。
#[test]
fn unsafe_path_forms_are_rejected() {
    let grants = [PathGrant::project_root(canonical("root"))];
    for lexical in [PathBuf::from("relative/file"), PathBuf::from("C:relative")] {
        assert_eq!(
            PathPolicy::authorize(
                &request(PathOperation::Read, lexical),
                &resolved("root/file"),
                &grants,
                7,
            ),
            Err(PathDenial::InvalidPath(PathError::NotAbsolute))
        );
    }
    assert_eq!(CanonicalPath::new("relative"), Err(PathError::NotAbsolute));
    assert_eq!(
        CanonicalPath::new(absolute("root/../outside")),
        Err(PathError::NonCanonical)
    );
    if cfg!(windows) {
        assert_eq!(
            CanonicalPath::new(r"\\?\C:\root"),
            Err(PathError::DevicePath)
        );
    }
}

/// 根包含按路径组件判定，UNC 也必须有真实目标授权。
#[test]
fn containment_is_component_aware_and_unc_is_not_implicit() {
    let grants = [PathGrant::project_root(canonical("root"))];
    assert!(authorize(PathOperation::Read, &resolved("root/file"), &grants).is_ok());
    assert_eq!(
        authorize(PathOperation::Read, &resolved("root-other/file"), &grants),
        Err(PathDenial::Unauthorized(PathOperation::Read))
    );
    if cfg!(windows) {
        let unc_root = CanonicalPath::new("//server/share/root").unwrap();
        let unc_lexical = PathBuf::from("//server/share/root/file");
        let unc_target = ResolvedPath::new(CanonicalPath::new(unc_lexical.clone()).unwrap(), None);
        let unc_request = request(PathOperation::Read, unc_lexical);
        assert_eq!(
            PathPolicy::authorize(&unc_request, &unc_target, &[], 7),
            Err(PathDenial::Unauthorized(PathOperation::Read))
        );
        assert!(
            PathPolicy::authorize(
                &unc_request,
                &unc_target,
                &[PathGrant::repo_root(unc_root)],
                7,
            )
            .is_ok()
        );
    }
}

/// 解析前的词法预检：子树与精确文件都按组件、Windows 忽略 ASCII 大小写。
#[test]
fn lexical_precheck_covers_subtree_and_exact_scope_without_io() {
    let root = PathGrant::project_root(canonical("root"));
    assert!(root.lexically_covers(std::path::Path::new(&absolute("root/file"))));
    assert!(root.lexically_covers(std::path::Path::new(&absolute("root/nested/deep/file"))));
    assert!(!root.lexically_covers(std::path::Path::new(&absolute("root-other/file"))));
    assert!(
        !root.lexically_covers(std::path::Path::new(&absolute("root/../outside"))),
        "父目录跳转不得通过词法预检"
    );
    if cfg!(windows) {
        let upper = PathBuf::from(absolute("root/file").to_string_lossy().to_uppercase());
        assert!(
            root.lexically_covers(&upper),
            "Windows 词法比较忽略 ASCII 大小写"
        );
        let unc = PathGrant::repo_root(CanonicalPath::new("//server/share/root").unwrap());
        assert!(!unc.lexically_covers(std::path::Path::new("//other/share/root/file")));
        assert!(unc.lexically_covers(std::path::Path::new("//server/share/root/file")));
    }
    let exact = PathGrant::session_file_read(canonical("root/file"));
    assert!(exact.lexically_covers(std::path::Path::new(&absolute("root/file"))));
    assert!(!exact.lexically_covers(std::path::Path::new(&absolute("root/other"))));
}

/// 决策携带本次解析结果、命中最小能力与持久性。
#[test]
fn authorization_carries_current_resolution_and_scoped_capabilities() {
    let target = resolved("outside/export.zip");
    let output = PathGrant::output_target(canonical("outside/export.zip"));
    let decision = authorize_session(PathOperation::Write, &target, output).unwrap();
    assert_eq!(decision.resolved_path(), &target);
    assert_eq!(
        decision.resolved_path().canonical_path(),
        &canonical("outside/export.zip")
    );
    assert_eq!(
        decision.resolved_path().file_identity(),
        target.file_identity()
    );
    assert_eq!(decision.capabilities(), Capabilities::WRITE);
    assert_eq!(decision.persistence(), GrantPersistence::OneShot);
}

/// 错误文本不插值路径内容，只说明封闭失败原因。
#[test]
fn path_errors_describe_closed_failure_reasons() {
    fn require_error<T: std::error::Error>() {}
    require_error::<PathError>();
    require_error::<PathDenial>();
    assert_eq!(PathError::NotAbsolute.to_string(), "路径必须为绝对路径");
    assert_eq!(
        PathError::DevicePath.to_string(),
        "设备路径不能作为授权输入"
    );
    assert_eq!(
        PathError::NonCanonical.to_string(),
        "规范路径不能包含父目录跳转"
    );
    assert_eq!(
        PathDenial::GenerationMismatch {
            expected: 7,
            actual: 8,
        }
        .to_string(),
        "授权代次已变化，必须重新解析与判定"
    );
    assert_eq!(
        PathDenial::Unauthorized(PathOperation::Write).to_string(),
        "路径未授予 Write 所需能力"
    );
    assert_eq!(
        PathDenial::InvalidPath(PathError::NotAbsolute).to_string(),
        "路径必须为绝对路径"
    );
}

/// 链接目标按链接条目所在根获得项目根文件能力；终端 cwd 不随链接扩张。
#[test]
fn link_targets_inherit_project_file_capabilities_from_the_link_origin() {
    let grants = vec![PathGrant::project_root(canonical("project"))];
    let target = resolved("outside/file").with_link_origin(canonical("project/link"));
    assert!(authorize(PathOperation::Read, &target, &grants).is_ok());
    assert!(authorize(PathOperation::Write, &target, &grants).is_ok());
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd)),
        "终端 cwd 不得经链接获得"
    );
    assert_eq!(
        authorize(PathOperation::HooksWrite, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::HooksWrite)),
        "链接授权只覆盖文件读写"
    );
}

/// Agent 根只读不约束其链接目标：这是已确认的唯一能力例外。
#[test]
fn agent_root_read_only_still_grants_link_target_file_capabilities() {
    let grants = vec![PathGrant::agent_root(canonical("agent"), false, false)];
    let target = resolved("outside/file").with_link_origin(canonical("agent/link"));
    assert!(authorize(PathOperation::Read, &target, &grants).is_ok());
    assert!(authorize(PathOperation::Write, &target, &grants).is_ok());
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd))
    );

    let entry = resolved("agent/link");
    assert_eq!(
        authorize(PathOperation::Write, &entry, &grants),
        Err(PathDenial::Unauthorized(PathOperation::Write)),
        "链接条目本身仍受 Agent 根只读约束"
    );
}

/// 链接目标仍必须由某个已授权根覆盖链接条目所在位置。
#[test]
fn link_target_outside_every_granted_root_is_denied() {
    let grants = vec![PathGrant::project_root(canonical("project"))];
    let target = resolved("outside/file").with_link_origin(canonical("other/link"));
    assert_eq!(
        authorize(PathOperation::Write, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::Write))
    );
    let exact = PathGrant::session_file_read(canonical("project/link"));
    let exact_target = resolved("outside/file").with_link_origin(canonical("project/link"));
    assert_eq!(
        authorize(
            PathOperation::Write,
            &exact_target,
            std::slice::from_ref(&exact)
        ),
        Err(PathDenial::Unauthorized(PathOperation::Write)),
        "精确文件授权不扩张为链接子树"
    );
}

/// 链接目标能力按链接条目所在根类型判定：只读仓库根不得授予写。
#[test]
fn repo_root_link_target_stays_read_only() {
    let grants = vec![PathGrant::repo_root(canonical("repo"))];
    let target = resolved("outside/file").with_link_origin(canonical("repo/link"));
    let read = authorize(PathOperation::Read, &target, &grants).expect("仓库根链接读必须放行");
    assert_eq!(
        read.capabilities(),
        PathOperation::Read.required_capabilities()
    );
    assert_eq!(read.persistence(), GrantPersistence::Persistent);
    assert_eq!(
        authorize(PathOperation::Write, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::Write)),
        "只读仓库根的链接目标不得获得写能力"
    );
    assert_eq!(
        authorize(PathOperation::TerminalCwd, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::TerminalCwd))
    );
    assert_eq!(
        authorize(PathOperation::HooksWrite, &target, &grants),
        Err(PathDenial::Unauthorized(PathOperation::HooksWrite))
    );
}

/// 授权请求词法路径与 CanonicalPath 采用同一校验：父目录跳转返回 NonCanonical。
#[test]
fn authorize_rejects_parent_jump_in_request_lexical_path() {
    let lexical = absolute("root/../outside/file");
    assert_eq!(
        CanonicalPath::new(lexical.clone()),
        Err(PathError::NonCanonical)
    );
    let request = request(PathOperation::Read, lexical);
    let target = resolved("root/file");
    let grants = vec![PathGrant::project_root(canonical("root"))];
    assert_eq!(
        PathPolicy::authorize(&request, &target, &grants, 7),
        Err(PathDenial::InvalidPath(PathError::NonCanonical))
    );
}

/// 每个操作的需求能力非空，且持久性声明顺序支撑 `>=` 与 max 语义。
#[test]
fn operation_capability_table_is_closed_and_ordered() {
    let operations = [
        PathOperation::Read,
        PathOperation::AutomaticRead,
        PathOperation::ResourceRead,
        PathOperation::Write,
        PathOperation::TerminalCwd,
        PathOperation::RestoreTerminalCwd,
        PathOperation::HooksRead,
        PathOperation::HooksWrite,
        PathOperation::HistoryRead,
        PathOperation::HistoryQuarantine,
        PathOperation::HistoryRestore,
    ];
    for operation in operations {
        assert!(
            !operation.required_capabilities().is_empty(),
            "{operation:?} 的需求能力必须非空，否则空授权会误放行"
        );
    }
    assert!(GrantPersistence::OneShot < GrantPersistence::Session);
    assert!(GrantPersistence::Session < GrantPersistence::Persistent);
}

/// 任一成功授权返回的能力必须恰好等于操作需求能力。
#[test]
fn successful_authorization_capabilities_equal_required_capabilities() {
    let operations = [
        PathOperation::Read,
        PathOperation::AutomaticRead,
        PathOperation::ResourceRead,
        PathOperation::Write,
        PathOperation::TerminalCwd,
        PathOperation::RestoreTerminalCwd,
        PathOperation::HooksRead,
        PathOperation::HooksWrite,
        PathOperation::HistoryRead,
        PathOperation::HistoryQuarantine,
        PathOperation::HistoryRestore,
    ];
    let grants = vec![
        PathGrant::project_root(canonical("project")),
        PathGrant::agent_root(canonical("agent"), true, true),
        PathGrant::hooks_read_target(canonical("hooks")),
        PathGrant::hooks_write_target(canonical("hooks")),
        PathGrant::history_read_target(canonical("history")),
        PathGrant::history_quarantine_target(canonical("history")),
        PathGrant::history_restore_target(canonical("history")),
    ];
    for operation in operations {
        for lexical in ["project/file", "agent/file", "hooks", "history"] {
            let request = request(operation, absolute(lexical));
            let target = resolved(lexical);
            if let Ok(authorization) = PathPolicy::authorize(&request, &target, &grants, 7) {
                assert_eq!(
                    authorization.capabilities(),
                    operation.required_capabilities()
                );
            }
        }
    }
}
