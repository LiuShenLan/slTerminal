//! 设置页面对的发现与命令面(消费归设置页 hooks 组)。文件 I/O 由
//! 调用方放后台执行器。

use std::path::{Path, PathBuf};

use slterm_settings::AgentHook;

use super::local::hook_journal::HookJournalPort;

/// 设置页展示顺序;`AgentHook::ALL` 是应用顺序,两表语义不同,不合并。
/// Hooks 能力名单唯一来源 = `AgentCatalog` 声明的适配器；设置域只按 slug 映射。
pub(crate) fn agents() -> Vec<AgentHook> {
    crate::ai_agents::AgentKind::ALL
        .into_iter()
        .filter(|kind| kind.catalog().hooks_adapter.is_some())
        .filter_map(|kind| AgentHook::from_slug(kind.slug()))
        .collect()
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HookInspection {
    pub config_path: Option<PathBuf>,
    pub available: bool,
    pub installed: bool,
    pub needs_repair: bool,
    pub enabled: bool,
    pub helper_missing: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct AgentIntegration {
    pub agent: AgentHook,
    pub executable: Option<PathBuf>,
    pub inspection: HookInspection,
}

pub(crate) fn inspect() -> Vec<AgentIntegration> {
    inspect_with(None)
}

/// 可注入数据源探针(设置页测试的 tempdir 假 home;生产恒 `None`)。
/// `executable` 覆盖 claude 行以便测试控制「已检测到 CLI」这一事实。
pub(crate) struct ClaudeProbe<'a> {
    pub config_dir: &'a Path,
    pub helper: Option<&'a str>,
    pub executable: Option<&'a Path>,
}

/// 可注入数据源:显式 claude 配置目录 + helper + 可执行文件(生产传
/// `None`)。其余 agent 仍走默认解析——编辑域与三态联调锚定 claude,
/// 安装器写用户配置的红线只对注入路径成立。
pub(crate) fn inspect_with(claude: Option<ClaudeProbe<'_>>) -> Vec<AgentIntegration> {
    let dirs = executable_directories();
    let probe = claude.as_ref();
    agents()
        .into_iter()
        .map(|agent| {
            let mut executable = find_executable(agent, &dirs);
            let mut inspection = super::local::settings::inspect(agent);
            if agent == AgentHook::Claude
                && let Some(probe) = probe
            {
                executable = probe.executable.map(Path::to_path_buf).or(executable);
                inspection =
                    super::local::settings::inspect_claude_at(probe.config_dir, probe.helper);
            }
            AgentIntegration {
                agent,
                executable,
                inspection,
            }
        })
        .collect()
}

/// 安装核对结果：命中审查门时必须先取得用户对原文的确认。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ApplyOutcome {
    /// 已提交；`HookCommitState` 区分清理是否仍需重试。
    Applied(crate::ai_hook::HookCommitState),
    NeedsConfirmation(Vec<String>),
}

/// Hook 安装/卸载失败的封闭类别；错误文本不进入展示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HookApplyFailure {
    PermissionDenied,
    LockBusy,
    ConfigCorrupt,
    ConfigDirUnavailable,
    VerificationFailed,
    Other,
}

impl HookApplyFailure {
    fn from_io(error: &std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::WouldBlock => Self::LockBusy,
            std::io::ErrorKind::InvalidData => Self::ConfigCorrupt,
            std::io::ErrorKind::NotFound => Self::ConfigDirUnavailable,
            std::io::ErrorKind::Unsupported => Self::VerificationFailed,
            _ => Self::Other,
        }
    }
}

/// 设置页开关入口：先审查既有配置原文，命中则零写入返回待确认。
pub(crate) fn apply_enabled_outcome(
    hook: AgentHook,
    enabled: bool,
    journal: Option<HookJournalPort>,
) -> Result<ApplyOutcome, HookApplyFailure> {
    let _lock =
        super::local::operation_lock().map_err(|error| HookApplyFailure::from_io(&error))?;
    if enabled {
        let commands = super::local::settings::pending_confirmation(hook);
        if !commands.is_empty() {
            return Ok(ApplyOutcome::NeedsConfirmation(commands));
        }
    }
    let state =
        super::local::settings::apply_and_verify_with(hook, enabled, true, journal.as_ref())
            .map_err(|error| HookApplyFailure::from_io(&error))?;
    Ok(ApplyOutcome::Applied(state))
}

/// 用户已确认命中的原命令后重试(恒放行审查门)。
pub(crate) fn apply_enabled_confirmed(
    hook: AgentHook,
    enabled: bool,
    journal: Option<&HookJournalPort>,
) -> Result<crate::ai_hook::HookCommitState, HookApplyFailure> {
    let _lock =
        super::local::operation_lock().map_err(|error| HookApplyFailure::from_io(&error))?;
    super::local::settings::apply_and_verify_with(hook, enabled, true, journal)
        .map_err(|error| HookApplyFailure::from_io(&error))
}

/// 只重试提交后的材料清理，不重写配置。
pub(crate) fn retry_cleanup(hook: AgentHook) -> bool {
    super::local::settings::retry_cleanup(hook)
}

fn executable_directories() -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::env::var_os("PATH")
        .map(|value| {
            std::env::split_paths(&value)
                .filter(|path| path.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    if let Some(home) = crate::platform::dirs::home_dir() {
        paths.extend([
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join(".bun/bin"),
            home.join(".grok/bin"),
        ]);
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        paths.push(PathBuf::from(appdata).join("npm"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("cursor-agent"));
    }
    paths
}

/// hook agent 的可执行名候选直接取身份单源，禁止在此维护第二份别名表。
fn aliases(agent: AgentHook) -> &'static [&'static str] {
    crate::ai_agents::AgentKind::parse(agent.slug())
        .map(crate::ai_agents::AgentKind::aliases)
        .unwrap_or(&[])
}

fn find_executable(agent: AgentHook, directories: &[PathBuf]) -> Option<PathBuf> {
    let extensions: &[&str] = &[".exe", ".cmd", ".bat", ".ps1", ""];
    directories.iter().find_map(|directory| {
        aliases(agent)
            .iter()
            .copied()
            .chain((agent == AgentHook::Grok).then_some("agent"))
            .find_map(|alias| {
                extensions.iter().find_map(|extension| {
                    let path = directory.join(format!("{alias}{extension}"));
                    (executable_file(&path) && executable_matches(agent, alias, &path))
                        .then_some(path)
                })
            })
    })
}

fn executable_matches(agent: AgentHook, alias: &str, path: &Path) -> bool {
    if agent == AgentHook::Cursor && alias == "cursor" {
        // 桌面编辑器的启动器不能证明 Cursor Agent CLI 已安装。
        return false;
    }
    if alias != "agent" {
        return true;
    }
    // 多个工具使用 agent 这个通用文件名;按安装路径(包括符号链接目标)
    // 归属,不能把 .grok/bin/agent 误报为 Cursor。
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let belongs = |name: &str| {
        resolved.components().any(|part| {
            part.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(name)
        })
    };
    match agent {
        AgentHook::Cursor => belongs("cursor-agent") || belongs(".cursor"),
        AgentHook::Grok => belongs(".grok"),
        _ => false,
    }
}

fn executable_file(path: &Path) -> bool {
    path.metadata()
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    fn executable(directory: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(directory).unwrap();
        let path = directory.join(format!("{name}.exe"));
        std::fs::write(&path, b"fixture").unwrap();
        path
    }

    #[test]
    fn generic_agent_binaries_require_a_matching_installation() {
        let dir = tempfile::tempdir().unwrap();
        let grok_dir = dir.path().join(".grok/bin");
        let grok = executable(&grok_dir, "agent");
        let cursor_dir = dir.path().join("installed/cursor-agent/versions/current");
        let cursor = executable(&cursor_dir, "agent");
        let dirs = vec![grok_dir, cursor_dir];
        assert_eq!(find_executable(AgentHook::Cursor, &dirs), Some(cursor));
        assert_eq!(find_executable(AgentHook::Grok, &dirs), Some(grok));
        let generic_dir = dir.path().join("bin");
        executable(&generic_dir, "agent");
        executable(&generic_dir, "cursor");
        assert_eq!(
            find_executable(AgentHook::Cursor, std::slice::from_ref(&generic_dir)),
            None
        );
        let cli = executable(&generic_dir, "cursor-agent");
        assert_eq!(
            find_executable(AgentHook::Cursor, &[generic_dir]),
            Some(cli)
        );
    }

    #[test]
    fn configuration_directories_do_not_count_as_executables() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("claude")).unwrap();
        assert_eq!(
            find_executable(AgentHook::Claude, &[dir.path().to_path_buf()]),
            None
        );
    }

    #[test]
    fn hook_aliases_and_slugs_are_derived_from_agent_catalog() {
        use std::collections::BTreeSet;

        for hook in AgentHook::ALL {
            let kind = crate::ai_agents::AgentKind::parse(hook.slug())
                .unwrap_or_else(|| panic!("hook slug 必须能解析到 AgentKind: {}", hook.slug()));
            assert_eq!(super::aliases(hook), kind.aliases());
        }
        let catalog: BTreeSet<&str> = crate::ai_agents::AgentKind::ALL
            .into_iter()
            .filter(|kind| kind.catalog().hooks_adapter.is_some())
            .map(crate::ai_agents::AgentKind::slug)
            .collect();
        let settings: BTreeSet<&str> = AgentHook::ALL.iter().map(|hook| hook.slug()).collect();
        assert_eq!(
            catalog, settings,
            "catalog hooks 适配器与设置域 slug 必须双向一致"
        );
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    #[test]
    fn ui_apply_takes_operation_lock() {
        let held = crate::ai_hook::local::operation_lock().unwrap();
        let result = apply_enabled_outcome(AgentHook::Cursor, false, None);
        assert_eq!(result.unwrap_err(), HookApplyFailure::LockBusy);
        let confirmed = apply_enabled_confirmed(AgentHook::Cursor, false, None);
        assert_eq!(confirmed.unwrap_err(), HookApplyFailure::LockBusy);
        drop(held);
    }
}
