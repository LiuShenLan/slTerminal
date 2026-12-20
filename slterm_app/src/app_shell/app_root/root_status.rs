//! 启动恢复期的项目根真实状态探测。
//!
//! 持久根只是词法事实；真实目标缺失、不可访问或经 junction 归一后落到
//! 另一位置时，必须在任何 PTY／正文恢复前更新根状态或根关联。探测整体
//! 在候选快照上完成，任一真实重复根都不留下部分改态。

use std::io;

use slterm_workspace::{ProjectRootStatus, ProjectSnapshot};

use crate::platform::project_paths::ProjectPathResolver;

/// 按真实目标更新每个项目的根关联或根状态。
///
/// - 真实目标与持久根一致：就绪。
/// - 真实目标经别名归一为另一规范路径：改绑该规范根并恢复就绪；
///   与其他项目真实根重复时整体失败。
/// - 根不存在（`NotFound`／`NotADirectory`）：需要重定位。
/// - 其余解析失败（权限等）：不可访问；仍可重命名、重定位与移除。
pub(super) fn probe_project_roots(
    snapshot: &mut ProjectSnapshot,
    resolver: &dyn ProjectPathResolver,
) -> Result<(), slterm_workspace::ProjectCommandError> {
    let mut candidate = snapshot.clone();
    let projects = candidate
        .registry()
        .projects()
        .iter()
        .map(|project| (project.id(), project.root().clone()))
        .collect::<Vec<_>>();
    for (id, root) in projects {
        let status = match resolver.resolve(&root) {
            Ok(resolved) if resolved == root => ProjectRootStatus::Ready,
            Ok(resolved) => {
                // 别名归一后可能与其他项目真实根重复；core 统一拒绝。
                candidate.edit_registry(|registry| registry.relocate_project(id, resolved))?;
                continue;
            }
            Err(error) if root_missing(&error) => ProjectRootStatus::RelocationRequired,
            Err(_) => ProjectRootStatus::Inaccessible,
        };
        candidate.edit_registry(|registry| registry.set_root_status(id, status))?;
    }
    *snapshot = candidate;
    Ok(())
}

fn root_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// 探测接口只接受真实路径解析端口；规范根用于归一后的词法查重。
pub(super) fn probe_with_system_resolver(
    snapshot: &mut ProjectSnapshot,
) -> Result<(), slterm_workspace::ProjectCommandError> {
    probe_project_roots(
        snapshot,
        &crate::platform::project_paths::SystemProjectPathResolver,
    )
}

/// 运行期根状态复核：只按真实解析结果给出状态投影。
///
/// 别名可用即视为就绪，但不在运行期改写持久根；缺失与不可访问分别
/// 映射为需重定位与不可访问。调用方负责后台执行与代次对账。
pub(super) fn probe_runtime_statuses(
    projects: impl IntoIterator<Item = (slterm_workspace::ProjectId, slterm_path::CanonicalPath)>,
    resolver: &dyn ProjectPathResolver,
) -> Vec<(slterm_workspace::ProjectId, ProjectRootStatus)> {
    projects
        .into_iter()
        .map(|(id, root)| {
            let status = match resolver.resolve(&root) {
                Ok(_) => ProjectRootStatus::Ready,
                Err(error) if root_missing(&error) => ProjectRootStatus::RelocationRequired,
                Err(_) => ProjectRootStatus::Inaccessible,
            };
            (id, status)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::path::PathBuf;
    use std::str::FromStr;

    use slterm_path::CanonicalPath;
    use slterm_workspace::{ProjectId, ProjectRootStatus, ProjectSnapshot};

    use super::probe_project_roots;
    use crate::platform::project_paths::ProjectPathResolver;

    #[derive(Clone)]
    enum FakeOutcome {
        Ok(CanonicalPath),
        Kind(io::ErrorKind),
    }

    struct FakeResolver {
        results: BTreeMap<PathBuf, FakeOutcome>,
    }

    impl ProjectPathResolver for FakeResolver {
        fn resolve(&self, path: &CanonicalPath) -> io::Result<CanonicalPath> {
            match self.results.get(path.as_path()).cloned() {
                Some(FakeOutcome::Ok(resolved)) => Ok(resolved),
                Some(FakeOutcome::Kind(kind)) => Err(io::Error::from(kind)),
                None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        }
    }

    fn project(text: &str) -> ProjectId {
        ProjectId::from_str(text).unwrap()
    }

    fn path(text: &str) -> CanonicalPath {
        CanonicalPath::new(text).unwrap()
    }

    fn snapshot(roots: &[(&str, &str)]) -> ProjectSnapshot {
        let mut snapshot = ProjectSnapshot::default();
        for (id, root) in roots {
            snapshot
                .edit_registry(|registry| registry.add_project(project(id), path(root)))
                .unwrap();
        }
        snapshot
    }

    fn resolver(entries: impl IntoIterator<Item = (&'static str, FakeOutcome)>) -> FakeResolver {
        FakeResolver {
            results: entries
                .into_iter()
                .map(|(root, result)| (PathBuf::from(root), result))
                .collect(),
        }
    }

    #[test]
    fn missing_root_requires_relocation() {
        let mut snapshot = snapshot(&[("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b", "D:/gone")]);
        let resolver = resolver([("D:/gone", FakeOutcome::Kind(io::ErrorKind::NotFound))]);

        probe_project_roots(&mut snapshot, &resolver).unwrap();

        assert_eq!(
            snapshot.registry().projects()[0].root_status(),
            ProjectRootStatus::RelocationRequired
        );
    }

    #[test]
    fn permission_failure_marks_inaccessible() {
        let mut snapshot = snapshot(&[("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b", "D:/locked")]);
        let resolver = resolver([(
            "D:/locked",
            FakeOutcome::Kind(io::ErrorKind::PermissionDenied),
        )]);

        probe_project_roots(&mut snapshot, &resolver).unwrap();

        assert_eq!(
            snapshot.registry().projects()[0].root_status(),
            ProjectRootStatus::Inaccessible
        );
    }

    #[test]
    fn alias_rebinds_to_the_real_root() {
        let mut snapshot = snapshot(&[("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b", "D:/alias")]);
        let resolver = resolver([("D:/alias", FakeOutcome::Ok(path("D:/real")))]);

        probe_project_roots(&mut snapshot, &resolver).unwrap();

        assert_eq!(snapshot.registry().projects()[0].root(), &path("D:/real"));
        assert_eq!(
            snapshot.registry().projects()[0].root_status(),
            ProjectRootStatus::Ready
        );
    }

    #[test]
    fn duplicate_real_root_aborts_without_partial_mutation() {
        let mut snapshot = snapshot(&[
            ("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b", "D:/a"),
            ("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2c", "D:/b"),
        ]);
        let original = snapshot.clone();
        let resolver = resolver([
            ("D:/a", FakeOutcome::Ok(path("D:/real"))),
            ("D:/b", FakeOutcome::Ok(path("D:/real"))),
        ]);

        assert!(probe_project_roots(&mut snapshot, &resolver).is_err());

        assert_eq!(snapshot, original, "真实重复根必须整体失败且不改态");
    }

    #[cfg(windows)]
    #[test]
    fn junction_alias_is_rebound_by_the_system_resolver() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let alias = temp.path().join("alias");
        std::fs::create_dir(&target).unwrap();
        let status = std::process::Command::new("cmd.exe")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&alias)
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
        let mut snapshot = ProjectSnapshot::default();
        snapshot
            .edit_registry(|registry| {
                registry.add_project(
                    project("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b"),
                    path(alias.to_str().unwrap()),
                )
            })
            .unwrap();

        super::probe_with_system_resolver(&mut snapshot).unwrap();

        let expected = path(dunce::canonicalize(&target).unwrap().to_str().unwrap());
        assert_eq!(snapshot.registry().projects()[0].root(), &expected);
        assert_eq!(
            snapshot.registry().projects()[0].root_status(),
            ProjectRootStatus::Ready
        );
    }
}

#[cfg(test)]
mod runtime_status_tests {
    use super::*;
    use slterm_path::CanonicalPath;
    use slterm_workspace::{ProjectId, ProjectSnapshot};
    use std::collections::BTreeMap;
    use std::io;
    use std::path::PathBuf;
    use std::str::FromStr;

    #[derive(Clone)]
    enum FakeOutcome {
        Ok(CanonicalPath),
        Kind(io::ErrorKind),
    }

    struct FakeResolver {
        results: BTreeMap<PathBuf, FakeOutcome>,
    }

    impl ProjectPathResolver for FakeResolver {
        fn resolve(&self, path: &CanonicalPath) -> io::Result<CanonicalPath> {
            match self.results.get(path.as_path()).cloned() {
                Some(FakeOutcome::Ok(resolved)) => Ok(resolved),
                Some(FakeOutcome::Kind(kind)) => Err(io::Error::from(kind)),
                None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        }
    }

    fn path(text: &str) -> CanonicalPath {
        CanonicalPath::new(text).unwrap()
    }

    /// 运行期复核只回状态：别名可用视作就绪但不得改写持久根。
    #[test]
    fn runtime_probe_reports_status_without_rebinding() {
        let project = ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap();
        let mut snapshot = ProjectSnapshot::default();
        snapshot
            .edit_registry(|registry| registry.add_project(project, path("D:/alias")))
            .unwrap();
        let resolver = FakeResolver {
            results: BTreeMap::from([
                (PathBuf::from("D:/alias"), FakeOutcome::Ok(path("D:/real"))),
                (
                    PathBuf::from("D:/gone"),
                    FakeOutcome::Kind(io::ErrorKind::NotFound),
                ),
                (
                    PathBuf::from("D:/locked"),
                    FakeOutcome::Kind(io::ErrorKind::PermissionDenied),
                ),
            ]),
        };

        let statuses =
            probe_runtime_statuses(std::iter::once((project, path("D:/alias"))), &resolver);
        assert_eq!(statuses, vec![(project, ProjectRootStatus::Ready)]);

        let gone = probe_runtime_statuses(std::iter::once((project, path("D:/gone"))), &resolver);
        assert_eq!(gone, vec![(project, ProjectRootStatus::RelocationRequired)]);

        let locked =
            probe_runtime_statuses(std::iter::once((project, path("D:/locked"))), &resolver);
        assert_eq!(locked, vec![(project, ProjectRootStatus::Inaccessible)]);
        assert_eq!(
            snapshot.registry().project(project).unwrap().root(),
            &path("D:/alias"),
            "运行期复核不得改写快照根"
        );
    }
}

impl super::AppRoot {
    /// 有效根状态：运行期复核结果优先；未复核时沿用启动探测事实。
    pub(super) fn effective_root_status(
        &self,
        id: slterm_workspace::ProjectId,
    ) -> slterm_workspace::ProjectRootStatus {
        let project = self.snapshot.registry().project(id);
        let Some(project) = project else {
            return slterm_workspace::ProjectRootStatus::Ready;
        };
        self.root_status_runtime
            .get(&id)
            .filter(|(root, generation, _)| {
                root == project.root() && *generation == self.snapshot_generation
            })
            .map(|(_, _, status)| *status)
            .unwrap_or_else(|| project.root_status())
    }

    /// 后台复核全部项目根可用性；同一时刻至多一个任务。
    pub(super) fn request_project_root_recheck(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.tasks.is_registered(super::TaskId::ProjectRootProbe) {
            return;
        }
        let projects = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| (project.id(), project.root().clone()))
            .collect::<Vec<_>>();
        let generation = self.snapshot_generation;
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = super::TaskId::ProjectRootProbe;
        self.tasks
            .register_with(
                task,
                super::task_service::CancellationToken::new(),
                move || {
                    let probed = executor.spawn(async move {
                        probe_runtime_statuses(
                            projects,
                            &crate::platform::project_paths::SystemProjectPathResolver,
                        )
                    });
                    cx.spawn(async move |this, cx| {
                        let probed = probed.await;
                        let _ = window_handle.update(cx, |_, window, cx| {
                            let _ = this.update(cx, |root, cx| {
                                root.finish_project_root_recheck(generation, probed, window, cx);
                            });
                        });
                    })
                },
            )
            .expect("ProjectRootProbe 单任务登记必须唯一");
    }

    fn finish_project_root_recheck(
        &mut self,
        generation: u64,
        probed: Vec<(
            slterm_workspace::ProjectId,
            slterm_workspace::ProjectRootStatus,
        )>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.tasks.complete(super::TaskId::ProjectRootProbe);
        if generation != self.snapshot_generation {
            // 项目事实已变化；结果不得套用到新集合，下一轮复核重投。
            return;
        }
        let roots = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .map(|project| (project.id(), project.root().clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        self.root_status_runtime = probed
            .into_iter()
            .filter_map(|(id, status)| {
                let root = roots.get(&id)?.clone();
                Some((id, (root, generation, status)))
            })
            .collect();
        // 根可用性变化必须同步 Explorer/Commit 的根接线与导航徽标。
        self.sync_side_view_roots(window, cx);
        cx.notify();
    }

    /// 导航刷新统一入口：进程树身份复核、根状态复核与投影对账。
    pub(super) fn refresh_navigation_runtime(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.poll_agent_identity(cx);
        self.request_project_root_recheck(window, cx);
        self.sync_nav_rows(cx);
        self.sync_side_view_roots(window, cx);
        cx.notify();
    }

    /// 低频复核：仅导航真实可见时执行。
    pub(super) fn recheck_nav_roots_if_visible(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if !self.side_view_runtime_visible(slterm_workspace::SideViewId::Nav) {
            return;
        }
        self.request_project_root_recheck(window, cx);
    }
}
