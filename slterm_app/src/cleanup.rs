//! 清理服务：所有者提供候选与活跃代次，计划／执行两阶段。
//!
//! 只清理显式登记的候选文件；不枚举目录、不猜测删除。活跃恢复材料、
//! 设置、项目与进行中任务占用文件由所有者以活跃代次排除在计划之外。

use std::io::Read as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};
use slterm_path::AppPaths;

/// 判断元数据是否为符号链接或 reparse 点（Windows junction）。
fn is_link_like(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
        || crate::platform::file_operations::is_reparse_point(metadata)
}

fn ordinary_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !is_link_like(&metadata))
}

/// 非跟随读取并流式摘要普通文件，返回（长度，SHA-256）。
fn fingerprint_regular_file(path: &Path) -> std::io::Result<(u64, [u8; 32])> {
    let mut file = crate::platform::file_operations::open_regular_file_no_follow(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total = total.saturating_add(read as u64);
    }
    Ok((total, hasher.finalize().into()))
}

fn protected_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "diagnostics.json"
        || lower == "settings.json"
        || lower.ends_with(".bak")
        || lower.ends_with(".slterm-recovery")
}

fn allowed_name(category: CleanupCategory, name: &str) -> bool {
    if protected_name(name) {
        return false;
    }
    match category {
        CleanupCategory::OldLogs | CleanupCategory::AuditLogs => {
            name.starts_with("slterm-") && name.ends_with(".log")
        }
        CleanupCategory::FinishedUpdateDownloads => {
            name.ends_with(".part") || (name.starts_with("slTerminal-") && name.ends_with(".exe"))
        }
        CleanupCategory::StaleCrashSites => name.ends_with(".snap"),
        CleanupCategory::RecoveryArchives => true,
    }
}

fn expected_root(paths: &AppPaths, category: CleanupCategory) -> PathBuf {
    let local = paths.local_root();
    match category {
        CleanupCategory::OldLogs | CleanupCategory::AuditLogs => local.to_path_buf(),
        CleanupCategory::FinishedUpdateDownloads => local.join("updates"),
        CleanupCategory::StaleCrashSites => local.join("snapshots"),
        CleanupCategory::RecoveryArchives => local.join("recovery-abandon"),
    }
}

/// 工作区归档目录只列出文件候选；目录或 reparse 根不进入清理计划。
pub(crate) fn recovery_archive_candidates(paths: &AppPaths) -> Vec<(PathBuf, u64)> {
    let dir = paths.local_root().join("recovery-abandon");
    if !ordinary_directory(&dir) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.parent() != Some(dir.as_path()) {
                return None;
            }
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            if is_link_like(&metadata) || !metadata.is_file() {
                return None;
            }
            Some((path, metadata.len()))
        })
        .collect()
}

/// 可清理类别；只有这些类别能进入计划。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CleanupCategory {
    /// 可安全重建的旧日志。
    OldLogs,
    /// 已完成且不再需要的更新下载与交接材料。
    FinishedUpdateDownloads,
    /// 不再承担恢复职责的崩溃现场。
    StaleCrashSites,
    /// 审计日志：必须与普通缓存分开显式确认。
    AuditLogs,
    /// 强制退出、启动维护与项目清理留下的工作区归档；只由用户显式清理。
    RecoveryArchives,
}

/// 所有者提供的候选；活跃代次由所有者给出，计划不得自行猜测。
#[derive(Clone, Debug)]
pub(crate) struct CleanupCandidate {
    pub(crate) category: CleanupCategory,
    pub(crate) owner: &'static str,
    pub(crate) root: PathBuf,
    pub(crate) path: PathBuf,
    pub(crate) fingerprint: [u8; 32],
    pub(crate) active_generation: Option<u64>,
    pub(crate) bytes: u64,
}

impl CleanupCandidate {
    /// 所有者枚举阶段捕获：根与目标均为普通目录／文件、无链接链，
    /// 记录不可变内容指纹供执行前复核。任何异常候选直接排除。
    pub(crate) fn from_owned_file(
        category: CleanupCategory,
        owner: &'static str,
        root: PathBuf,
        path: PathBuf,
        active_generation: Option<u64>,
    ) -> Option<Self> {
        if path.parent() != Some(root.as_path()) || !ordinary_directory(&root) {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        if !allowed_name(category, name) {
            return None;
        }
        let (bytes, fingerprint) = fingerprint_regular_file(&path).ok()?;
        Some(Self {
            category,
            owner,
            root,
            path,
            fingerprint,
            active_generation,
            bytes,
        })
    }
}

/// 两类确认分开：普通缓存与审计日志。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CleanupRequest {
    pub(crate) caches: bool,
    pub(crate) audit_logs: bool,
    pub(crate) recovery_archives: bool,
}

/// 逐项结果；部分成功必须完整呈现。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CleanupOutcome {
    Removed {
        path: PathBuf,
        bytes: u64,
    },
    ExcludedActive {
        path: PathBuf,
    },
    SkippedUnsafe {
        path: PathBuf,
    },
    Failed {
        path: PathBuf,
        kind: std::io::ErrorKind,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CleanupReport {
    pub(crate) outcomes: Vec<CleanupOutcome>,
}

impl CleanupReport {
    pub(crate) fn removed_bytes(&self) -> u64 {
        self.outcomes
            .iter()
            .map(|outcome| match outcome {
                CleanupOutcome::Removed { bytes, .. } => *bytes,
                _ => 0,
            })
            .sum()
    }
}

pub(crate) struct CleanupService;

impl CleanupService {
    /// 计划阶段：只按类别开关过滤所有者候选，不做目录枚举。
    pub(crate) fn plan(
        candidates: Vec<CleanupCandidate>,
        request: CleanupRequest,
    ) -> Vec<CleanupCandidate> {
        candidates
            .into_iter()
            .filter(|candidate| match candidate.category {
                CleanupCategory::AuditLogs => request.audit_logs,
                CleanupCategory::RecoveryArchives => request.recovery_archives,
                _ => request.caches,
            })
            .collect()
    }

    /// 执行阶段：活跃代次匹配即排除；目录与未知 IO 失败逐项报告。
    /// 只删除仍位于所有者登记根内、链路无 reparse 且内容指纹未变的普通文件。
    pub(crate) fn execute(
        candidates: &[CleanupCandidate],
        current_generation: &dyn Fn(&CleanupCandidate) -> u64,
        paths: &AppPaths,
    ) -> CleanupReport {
        let mut report = CleanupReport::default();
        for candidate in candidates {
            if candidate
                .active_generation
                .is_some_and(|generation| generation == current_generation(candidate))
            {
                record(candidate, crate::audit::AuditResult::Suspended);
                report.outcomes.push(CleanupOutcome::ExcludedActive {
                    path: candidate.path.clone(),
                });
                continue;
            }
            let expected = expected_root(paths, candidate.category);
            let Some(name) = candidate.path.file_name().and_then(|name| name.to_str()) else {
                record(candidate, crate::audit::AuditResult::Suspended);
                report.outcomes.push(CleanupOutcome::SkippedUnsafe {
                    path: candidate.path.clone(),
                });
                continue;
            };
            if candidate.root != expected
                || candidate.path.parent() != Some(expected.as_path())
                || !allowed_name(candidate.category, name)
                || !ordinary_directory(&expected)
            {
                record(candidate, crate::audit::AuditResult::Suspended);
                report.outcomes.push(CleanupOutcome::SkippedUnsafe {
                    path: candidate.path.clone(),
                });
                continue;
            }
            let metadata = match std::fs::symlink_metadata(&candidate.path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    record(candidate, crate::audit::AuditResult::Acknowledged);
                    report.outcomes.push(CleanupOutcome::Removed {
                        path: candidate.path.clone(),
                        bytes: 0,
                    });
                    continue;
                }
                Err(error) => {
                    record(candidate, crate::audit::AuditResult::Error);
                    report.outcomes.push(CleanupOutcome::Failed {
                        path: candidate.path.clone(),
                        kind: error.kind(),
                    });
                    continue;
                }
            };
            if is_link_like(&metadata) || !metadata.is_file() {
                record(candidate, crate::audit::AuditResult::Suspended);
                report.outcomes.push(CleanupOutcome::SkippedUnsafe {
                    path: candidate.path.clone(),
                });
                continue;
            }
            match fingerprint_regular_file(&candidate.path) {
                Ok((bytes, fingerprint))
                    if bytes == candidate.bytes && fingerprint == candidate.fingerprint => {}
                Ok(_) => {
                    record(candidate, crate::audit::AuditResult::Suspended);
                    report.outcomes.push(CleanupOutcome::SkippedUnsafe {
                        path: candidate.path.clone(),
                    });
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    record(candidate, crate::audit::AuditResult::Acknowledged);
                    report.outcomes.push(CleanupOutcome::Removed {
                        path: candidate.path.clone(),
                        bytes: 0,
                    });
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    record(candidate, crate::audit::AuditResult::Suspended);
                    report.outcomes.push(CleanupOutcome::SkippedUnsafe {
                        path: candidate.path.clone(),
                    });
                    continue;
                }
                Err(error) => {
                    record(candidate, crate::audit::AuditResult::Error);
                    report.outcomes.push(CleanupOutcome::Failed {
                        path: candidate.path.clone(),
                        kind: error.kind(),
                    });
                    continue;
                }
            }
            match std::fs::remove_file(&candidate.path) {
                Ok(()) => {
                    record(candidate, crate::audit::AuditResult::Ok);
                    report.outcomes.push(CleanupOutcome::Removed {
                        path: candidate.path.clone(),
                        bytes: candidate.bytes,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    record(candidate, crate::audit::AuditResult::Acknowledged);
                    report.outcomes.push(CleanupOutcome::Removed {
                        path: candidate.path.clone(),
                        bytes: 0,
                    });
                }
                Err(error) => {
                    record(candidate, crate::audit::AuditResult::Error);
                    report.outcomes.push(CleanupOutcome::Failed {
                        path: candidate.path.clone(),
                        kind: error.kind(),
                    });
                }
            }
        }
        report
    }
}

fn record(candidate: &CleanupCandidate, result: crate::audit::AuditResult) {
    crate::audit::record(
        crate::audit::AuditEvent::new("cleanup", candidate.owner, result)
            .with_path(&candidate.path),
    );
}

#[cfg(test)]
mod cleanup_tests {
    use std::path::Path;

    use super::*;
    use crate::audit::test_support::capture_events;

    fn paths(root: &Path) -> AppPaths {
        AppPaths::new(root.join("config"), root.join("local")).unwrap()
    }

    fn candidate(
        paths: &AppPaths,
        path: &Path,
        category: CleanupCategory,
        owner: &'static str,
        active_generation: Option<u64>,
    ) -> CleanupCandidate {
        CleanupCandidate::from_owned_file(
            category,
            owner,
            expected_root(paths, category),
            path.to_owned(),
            active_generation,
        )
        .expect("普通根内文件应能捕获为候选")
    }

    fn raw_candidate(
        paths: &AppPaths,
        path: &Path,
        category: CleanupCategory,
        owner: &'static str,
        active_generation: Option<u64>,
    ) -> CleanupCandidate {
        CleanupCandidate {
            category,
            owner,
            root: expected_root(paths, category),
            path: path.to_owned(),
            fingerprint: [0; 32],
            active_generation,
            bytes: 0,
        }
    }

    fn write(path: &Path, body: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    fn create_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                link.to_str().unwrap(),
                target.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
    }

    /// 锚：清理排除活跃恢复材料且审计独立确认。
    #[test]
    fn cleanup_excludes_active_recovery_material() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let snapshots = paths.local_root().join("snapshots");
        let active = snapshots.join("active.snap");
        let stale = paths.local_root().join("slterm-old.log");
        let audit_log = paths.local_root().join("slterm-audit.log");
        write(&active, b"active recovery");
        write(&stale, b"old log");
        write(&audit_log, b"audit");

        let candidates = vec![
            candidate(
                &paths,
                &active,
                CleanupCategory::StaleCrashSites,
                "document_snapshot",
                Some(7),
            ),
            candidate(&paths, &stale, CleanupCategory::OldLogs, "logging", None),
            candidate(
                &paths,
                &audit_log,
                CleanupCategory::AuditLogs,
                "logging",
                None,
            ),
        ];
        let generations = |_: &CleanupCandidate| 7u64;

        let capture = capture_events();
        let planned = CleanupService::plan(
            candidates.clone(),
            CleanupRequest {
                caches: true,
                audit_logs: false,
                recovery_archives: true,
            },
        );
        let report = CleanupService::execute(&planned, &generations, &paths);
        assert!(active.exists(), "活跃恢复材料必须排除");
        assert!(!stale.exists(), "非活跃旧日志应删除");
        assert!(audit_log.exists(), "审计日志必须独立确认");
        assert!(report.outcomes.iter().any(|outcome| matches!(
            outcome,
            CleanupOutcome::ExcludedActive { path } if path == &active
        )));
        assert!(report.outcomes.iter().all(|outcome| !matches!(
            outcome,
            CleanupOutcome::Removed { path, .. } if path == &audit_log
        )));
        let text = capture.text();
        assert!(text.contains("operation=\"cleanup\""), "{text}");
        assert!(text.contains("result=\"suspended\""), "{text}");
        drop(capture);

        // 显式确认审计日志后才删除。
        let report = CleanupService::execute(
            &CleanupService::plan(
                vec![candidate(
                    &paths,
                    &audit_log,
                    CleanupCategory::AuditLogs,
                    "logging",
                    None,
                )],
                CleanupRequest {
                    caches: true,
                    audit_logs: true,
                    recovery_archives: true,
                },
            ),
            &generations,
            &paths,
        );
        assert!(!audit_log.exists());
        assert_eq!(report.removed_bytes(), 5);
    }

    /// 恢复归档候选只来自已知归档目录的普通文件，目录不进入计划。
    #[test]
    fn recovery_archive_candidates_are_files_only() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let archive = paths.local_root().join("recovery-abandon");
        std::fs::create_dir_all(archive.join("nested")).unwrap();
        write(&archive.join("workspace-force-exit.db"), b"db");
        write(&archive.join("nested").join("ignored.db"), b"nested");

        let candidates = recovery_archive_candidates(&paths);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].1, 2);
        assert!(candidates[0].0.ends_with("workspace-force-exit.db"));
    }

    /// 归档目录为 junction 时不得枚举其外部目标。
    #[test]
    fn recovery_archive_candidates_reject_junction_root() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        std::fs::create_dir_all(paths.local_root()).unwrap();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        write(&outside.join("outside.db"), b"outside");
        create_junction(&paths.local_root().join("recovery-abandon"), &outside);

        assert!(recovery_archive_candidates(&paths).is_empty());
        assert!(outside.join("outside.db").exists());
    }

    /// 候选在计划后内容被替换时执行必须跳过，不删除新文件。
    #[test]
    fn candidate_replaced_after_capture_is_not_removed() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let log = paths.local_root().join("slterm-old.log");
        write(&log, b"old");
        let candidate = candidate(&paths, &log, CleanupCategory::OldLogs, "logging", None);
        write(&log, b"new content");

        let report = CleanupService::execute(&[candidate], &|_| 0, &paths);
        assert!(log.exists(), "被替换的新文件不得删除");
        assert!(matches!(
            report.outcomes.as_slice(),
            [CleanupOutcome::SkippedUnsafe { .. }]
        ));
    }

    /// 执行拒绝越界根、junction 根、受保护材料名与根外路径。
    #[test]
    fn execute_rejects_unsafe_roots_and_protected_material() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        std::fs::create_dir_all(paths.config_root()).unwrap();
        std::fs::create_dir_all(paths.local_root()).unwrap();
        let diagnostics = paths.local_root().join("diagnostics.json");
        let settings = paths.config_root().join("settings.json");
        let recovery_point = paths
            .local_root()
            .join("backup-recovery/point.slterm-recovery");
        write(&diagnostics, b"diag");
        write(&settings, b"settings");
        write(&recovery_point, b"point");
        let outside = temp.path().join("outside");
        write(&outside.join("outside.log"), b"outside");
        create_junction(&paths.local_root().join("recovery-abandon"), &outside);
        let outside_file = outside.join("outside.log");

        let forged = vec![
            raw_candidate(
                &paths,
                &diagnostics,
                CleanupCategory::OldLogs,
                "logging",
                None,
            ),
            raw_candidate(&paths, &settings, CleanupCategory::OldLogs, "logging", None),
            raw_candidate(
                &paths,
                &recovery_point,
                CleanupCategory::RecoveryArchives,
                "recovery_archive",
                None,
            ),
            raw_candidate(
                &paths,
                &outside_file,
                CleanupCategory::OldLogs,
                "logging",
                None,
            ),
            CleanupCandidate {
                category: CleanupCategory::RecoveryArchives,
                owner: "recovery_archive",
                root: paths.local_root().join("recovery-abandon"),
                path: outside_file.clone(),
                fingerprint: [0; 32],
                active_generation: None,
                bytes: 0,
            },
        ];
        let report = CleanupService::execute(&forged, &|_| 0, &paths);
        assert!(diagnostics.exists());
        assert!(settings.exists());
        assert!(recovery_point.exists());
        assert!(outside_file.exists());
        assert_eq!(report.outcomes.len(), forged.len());
        assert!(
            report
                .outcomes
                .iter()
                .all(|outcome| matches!(outcome, CleanupOutcome::SkippedUnsafe { .. }))
        );
    }

    /// 生产同款真实授权代次闭包：匹配即排除，推进后旧代次不再保护。
    #[test]
    fn production_generation_supplier_excludes_active_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let active = paths.local_root().join("snapshots/active.snap");
        write(&active, b"active");
        let generation = crate::app_shell::authorization::current_generation();
        let candidate = candidate(
            &paths,
            &active,
            CleanupCategory::StaleCrashSites,
            "document_snapshot",
            Some(generation),
        );
        let current = |_: &CleanupCandidate| crate::app_shell::authorization::current_generation();
        let report = CleanupService::execute(std::slice::from_ref(&candidate), &current, &paths);
        assert!(active.exists());
        assert!(matches!(
            report.outcomes.as_slice(),
            [CleanupOutcome::ExcludedActive { .. }]
        ));

        let next = crate::app_shell::authorization::advance_generation();
        assert!(next > generation);
        let report = CleanupService::execute(&[candidate], &current, &paths);
        assert!(!active.exists());
        assert!(matches!(
            report.outcomes.as_slice(),
            [CleanupOutcome::Removed { .. }]
        ));
    }

    /// 集成锚：诊断材料与清理互通，目录与活跃恢复材料不被删除。
    #[test]
    fn integration_diagnostics_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let app_log = paths.local_root().join("slterm-old.log");
        write(&app_log, b"old application log");
        let installer = paths.local_root().join("updates/slTerminal-old.exe");
        write(&installer, b"MZold installer");
        let crash = paths.local_root().join("snapshots/crash.snap");
        std::fs::create_dir_all(&crash).unwrap();
        let recovery = paths.local_root().join("snapshots/active.snap");
        write(&recovery, b"active recovery");

        let candidates = vec![
            candidate(&paths, &app_log, CleanupCategory::OldLogs, "logging", None),
            candidate(
                &paths,
                &installer,
                CleanupCategory::FinishedUpdateDownloads,
                "update_download",
                None,
            ),
            raw_candidate(
                &paths,
                &crash,
                CleanupCategory::StaleCrashSites,
                "document_snapshot",
                None,
            ),
            candidate(
                &paths,
                &recovery,
                CleanupCategory::StaleCrashSites,
                "document_snapshot",
                Some(2),
            ),
        ];
        let generations = |_: &CleanupCandidate| 2u64;
        let report = CleanupService::execute(
            &CleanupService::plan(
                candidates,
                CleanupRequest {
                    caches: true,
                    audit_logs: true,
                    recovery_archives: true,
                },
            ),
            &generations,
            &paths,
        );

        assert!(!app_log.exists());
        assert!(!installer.exists());
        assert!(crash.exists(), "目录候选不得被递归删除");
        assert!(recovery.exists(), "活跃恢复材料保留");
        assert_eq!(report.outcomes.len(), 4, "逐项结果完整");
        assert!(report.outcomes.iter().any(|outcome| matches!(
            outcome,
            CleanupOutcome::SkippedUnsafe { path } if path == &crash
        )));

        // 诊断导出仍可用，清理不触诊断白名单。
        let mut diagnostics = crate::diagnostics::DiagnosticReport::new(
            crate::diagnostics::DiagnosticSnapshot::current(Default::default()),
        );
        diagnostics.push_event("cleanup finished");
        assert!(diagnostics.to_json().contains("cleanup finished"));
    }
}
