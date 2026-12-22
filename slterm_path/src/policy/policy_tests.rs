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
