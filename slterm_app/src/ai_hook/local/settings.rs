//! hook 检视与串行化设置操作,与 config_guard / 未来 CLI 共用。

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;
use slterm_settings::{AgentHook, RawSettings};

use super::super::installation::{
    InstallConfirmation, desired_codex_notify, has_codex_notify, install_gate,
};
use super::super::integrations::HookInspection;
use super::*;

/// 跨进程串行化:agent-hooks 操作锁(句柄型,进程崩溃内核即释放)。
pub(super) fn lock() -> io::Result<crate::atomic_file::LifetimeFileLock> {
    crate::atomic_file::try_lifetime_lock(&crate::platform::dirs::local_dir().join("agent-hooks"))?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Another hook operation is running. Please retry.",
            )
        })
}

/// (配置文件路径, 是否有足迹)。足迹 = 目录/文件已存在——不 scaffold。
pub(super) fn configuration(agent: AgentHook) -> Option<(PathBuf, bool)> {
    let (path, footprint) = match agent {
        AgentHook::Claude => {
            let dir = claude_config_dir()?;
            (dir.join("settings.json"), dir.is_dir())
        }
        AgentHook::Codex => {
            let path = codex_config_dir()?.join("config.toml");
            let footprint = path.is_file();
            (path, footprint)
        }
        AgentHook::OpenCode => {
            let dir = opencode_config_dir()?;
            (dir.join("plugins/slterm.js"), dir.is_dir())
        }
        AgentHook::Pi => {
            let dir = pi_agent_dir()?;
            (dir.join("extensions/slterm.ts"), dir.is_dir())
        }
        AgentHook::Kimi => {
            let dir = kimi::kimi_config_dir()?;
            (dir.join("config.toml"), dir.is_dir())
        }
        AgentHook::Cursor => {
            let path = cursor::path()?;
            let footprint = path.parent()?.is_dir();
            (path, footprint)
        }
        _ => (extended::path(agent)?, extended::directory(agent)?.is_dir()),
    };
    Some((path, footprint))
}

fn agent_config_paths(agent: AgentHook) -> Vec<PathBuf> {
    let Some((path, _)) = configuration(agent) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    if agent == AgentHook::Codex {
        paths.push(path.with_file_name("hooks.json"));
    }
    paths.push(path);
    paths
}

/// 安装器接管的共享 CLI 配置文件：启用或磁盘仍安装（停用未卸载成功）
/// 的接入按各自配置路径投影，Codex 额外包含 hooks.json。
pub(crate) fn managed_cli_config_paths(
    raw: &RawSettings,
    installed: &BTreeSet<AgentHook>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for agent in AgentHook::ALL {
        if !agent.enabled(raw) && !installed.contains(&agent) {
            continue;
        }
        paths.extend(agent_config_paths(agent));
    }
    paths.sort();
    paths.dedup();
    paths
}

/// 全部可能由安装器接管的配置路径，供后台规范化别名缓存使用。
pub(crate) fn all_cli_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for agent in AgentHook::ALL {
        paths.extend(agent_config_paths(agent));
    }
    paths
}

pub(crate) fn inspect(agent: AgentHook) -> HookInspection {
    inspect_with(agent, configuration(agent), helper_command())
}

/// 显式 claude 配置目录的检视(设置页联调/测试注入 tempdir 假 home)。
/// helper 显式给:三态里的 helper_missing 由 `None` 直接表达。
pub(crate) fn inspect_claude_at(dir: &Path, helper: Option<&str>) -> HookInspection {
    inspect_with(
        AgentHook::Claude,
        Some((dir.join("settings.json"), dir.is_dir())),
        helper.map(str::to_owned),
    )
}

fn inspect_with(
    agent: AgentHook,
    config: Option<(PathBuf, bool)>,
    helper: Option<String>,
) -> HookInspection {
    let mut result = HookInspection {
        helper_missing: helper.is_none(),
        ..Default::default()
    };
    if let Some((path, footprint)) = config {
        result.available = footprint;
        match installed_at(agent, &path, helper.as_deref().unwrap_or_default()) {
            Ok(installed) => {
                result.installed = installed;
                // 已安装的 hook 必须可见,即使保存的授权是关:上一次移除
                // 可能失败过,或是别的工具写入的。
                result.enabled = installed;
                if installed && let Some(helper) = helper.as_deref() {
                    match current_at(agent, &path, helper) {
                        Ok(current) => {
                            result.needs_repair = !current;
                            // claude 的结构比对不一致同样落
                            // 期望/实测哈希指纹,取证面与其他载体对齐。
                            if result.needs_repair && agent == AgentHook::Claude {
                                audit_claude_hash_mismatch(&path, helper);
                            }
                        }
                        Err(error) => result.error = Some(error.to_string()),
                    }
                }
            }
            Err(error) => result.error = Some(error.to_string()),
        }
        result.config_path = Some(path);
    }
    result
}

/// claude hook 文档与期望形态不一致时补哈希审计。期望形态 =
/// 把当前文档修复到完整安装后的序列化字节;实测 = 当前文件字节。只落
/// SHA-256 指纹,不落内容。
fn audit_claude_hash_mismatch(path: &Path, helper: &str) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(mut value) = super::parse_claude_json(&raw) else {
        return;
    };
    if install_into(&mut value, helper) != Some(true) {
        return;
    }
    let Ok(expected) = serde_json::to_string_pretty(&value) else {
        return;
    };
    crate::audit::hook_hash_mismatch(
        path,
        &super::managed_files::fingerprint(expected.as_bytes()),
        &super::managed_files::fingerprint(raw.as_bytes()),
    );
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn installed_at(agent: AgentHook, path: &Path, helper: &str) -> io::Result<bool> {
    match agent {
        AgentHook::Claude => {
            let Some(raw) = read_optional(path)? else {
                return Ok(false);
            };
            let value: Value = super::parse_claude_json(&raw).map_err(io::Error::other)?;
            let root = value
                .as_object()
                .ok_or_else(|| io::Error::other("Expected a JSON object"))?;
            let Some(hooks) = root.get("hooks") else {
                return Ok(false);
            };
            let hooks = hooks
                .as_object()
                .ok_or_else(|| io::Error::other("Expected hooks to be an object"))?;
            Ok(CLAUDE_EVENTS.iter().any(|event| {
                hooks
                    .get(*event)
                    .and_then(Value::as_array)
                    .is_some_and(|groups| {
                        groups.iter().any(|group| {
                            group
                                .get("hooks")
                                .and_then(Value::as_array)
                                .is_some_and(|commands| commands.iter().any(is_our_claude_hook))
                        })
                    })
            }))
        }
        AgentHook::Codex => {
            let native = path
                .parent()
                .map(codex_hooks::installed_at)
                .transpose()?
                .unwrap_or(false);
            let Some(raw) = read_optional(path)? else {
                return Ok(native);
            };
            let doc = raw
                .parse::<toml_edit::DocumentMut>()
                .map_err(io::Error::other)?;
            Ok(native
                || doc
                    .get("notify")
                    .and_then(|v| v.as_array())
                    .is_some_and(|array| {
                        let current: Vec<_> = array
                            .iter()
                            .filter_map(|value| value.as_str().map(str::to_owned))
                            .collect();
                        has_codex_notify(&current)
                    }))
        }
        AgentHook::Kimi => {
            let Some(raw) = read_optional(path)? else {
                return Ok(false);
            };
            Ok(kimi::inspect(&raw, Path::new(helper))?.0)
        }
        AgentHook::Cursor => cursor::installed_at(path),
        AgentHook::OpenCode | AgentHook::Pi => {
            let content = if agent == AgentHook::Pi {
                PI_EXTENSION_TS
            } else {
                OPENCODE_PLUGIN_JS
            };
            managed_files::installed(path, content)
        }
        _ => extended::installed(agent, helper),
    }
}

/// 「装了」与「装全」是两个不同事实:部分安装的旧配置保持可见,但永远
/// 过不了写入校验。
fn current_at(agent: AgentHook, path: &Path, helper: &str) -> io::Result<bool> {
    let Some(raw) = read_optional(path)? else {
        return Ok(false);
    };
    match agent {
        AgentHook::Cursor => cursor::current(&raw, helper),
        AgentHook::Kimi => Ok(kimi::inspect(&raw, Path::new(helper))?.1),
        AgentHook::Claude => {
            let mut value: Value = super::parse_claude_json(&raw).map_err(io::Error::other)?;
            Ok(install_into(&mut value, helper) == Some(false))
        }
        AgentHook::Codex => {
            let doc = raw
                .parse::<toml_edit::DocumentMut>()
                .map_err(io::Error::other)?;
            let Some(array) = doc.get("notify").and_then(|value| value.as_array()) else {
                return Ok(false);
            };
            let Some(current) = array
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
            else {
                return Ok(false);
            };
            Ok(has_codex_notify(&current)
                && desired_codex_notify(&current, helper).is_none()
                && codex_hooks::current_at(
                    path.parent()
                        .ok_or_else(|| io::Error::other("Missing configuration directory"))?,
                    helper,
                )?)
        }
        AgentHook::OpenCode | AgentHook::Pi => {
            let content = if agent == AgentHook::Pi {
                PI_EXTENSION_TS
            } else {
                OPENCODE_PLUGIN_JS
            };
            Ok(raw == content)
        }
        _ => Ok(raw == extended::content(agent, helper)?),
    }
}

/// 显式 claude 目录的接入/卸载(设置页联调/测试注入;授权已由调用方经
/// 设置写通道落盘,本入口不再写偏好)。写后经同一检视面校验。
pub(crate) fn apply_claude_at(dir: &Path, helper: &str, enabled: bool) -> io::Result<()> {
    apply_claude_at_with(dir, helper, enabled, false)
}

/// confirmed=true 时绕过审查门(设置页已展示原文并确认)。
pub(crate) fn apply_claude_at_with(
    dir: &Path,
    helper: &str,
    enabled: bool,
    confirmed: bool,
) -> io::Result<()> {
    if enabled {
        let outcome = if confirmed {
            ensure_claude_hooks_in(dir, helper, |_| InstallGate::Proceed)
        } else {
            ensure_claude_hooks_at(dir, helper)
        };
        match outcome {
            InstallOutcome::Installed | InstallOutcome::Current => {}
            InstallOutcome::Suspended { suspicious_command } => {
                return Err(io::Error::other(format!(
                    "statusline 原命令需二次确认: {suspicious_command}"
                )));
            }
            InstallOutcome::Conflict => {
                return Err(io::Error::other(
                    "Claude hook 配置无法写入(文件被占用或形状非法)",
                ));
            }
        }
    } else {
        remove_claude_hooks_at(dir)?;
    }
    let state = inspect_claude_at(dir, Some(helper));
    if let Some(error) = state.error {
        return Err(io::Error::other(error));
    }
    if state.installed != enabled || (enabled && state.needs_repair) {
        return Err(io::Error::other(
            "Hook configuration could not be verified after the write.",
        ));
    }
    Ok(())
}

/// 卸载器入口(`setup-ai --remove`):取跨进程锁后移除全部 agent 的 hook
/// 注入。配置不存在不算失败;Cursor 无配置路径时跳过。
pub(crate) fn remove_all() -> io::Result<Vec<(AgentHook, io::Error)>> {
    let _lock = lock()?;
    Ok(remove_all_for(&AgentHook::ALL))
}

/// 退出卸载结果：失败清单与锁/预算边界分开报告。
pub(crate) struct ExitRemovalReport {
    pub(crate) failures: Vec<AgentHook>,
    pub(crate) lock_failed: bool,
    pub(crate) budget_exhausted: bool,
}

/// 退出卸载：取跨进程锁后逐家移除自有条目，总预算有界。
///
/// 失败、锁竞争与预算耗尽都只进入报告，不阻断退出；设置值保持不变。
pub(crate) fn remove_all_with_journal(
    journal: Option<&super::hook_journal::HookJournalPort>,
    deadline: Instant,
) -> ExitRemovalReport {
    remove_all_with_journal_at(
        &crate::platform::dirs::local_dir().join("agent-hooks"),
        journal,
        deadline,
    )
}

/// 退出卸载内核：锁目标可注入，测试用临时目录隔离真实数据根。
fn exit_uninstall_targets(raw: &RawSettings) -> Vec<AgentHook> {
    AgentHook::ALL
        .into_iter()
        .filter(|agent| agent.enabled(raw))
        .collect()
}

fn remove_all_with_journal_at(
    lock_target: &Path,
    journal: Option<&super::hook_journal::HookJournalPort>,
    deadline: Instant,
) -> ExitRemovalReport {
    let raw = crate::settings_store::load_raw_settings_strict_at(
        &crate::platform::dirs::app_paths().settings_path(),
    )
    .unwrap_or_default();
    remove_all_with_journal_with_settings(lock_target, journal, deadline, &raw)
}

fn remove_all_with_journal_with_settings(
    lock_target: &Path,
    journal: Option<&super::hook_journal::HookJournalPort>,
    deadline: Instant,
    raw: &RawSettings,
) -> ExitRemovalReport {
    let _lock = match crate::atomic_file::try_lifetime_lock(lock_target) {
        Ok(Some(lock)) => lock,
        Ok(None) | Err(_) => {
            return ExitRemovalReport {
                failures: Vec::new(),
                lock_failed: true,
                budget_exhausted: false,
            };
        }
    };
    let mut failures = Vec::new();
    let mut budget_exhausted = false;
    for agent in exit_uninstall_targets(raw) {
        if Instant::now() >= deadline {
            budget_exhausted = true;
            break;
        }
        if agent == AgentHook::Cursor && cursor::path().is_none() {
            continue;
        }
        if apply_with_confirmation(agent, false, false, journal).is_err() {
            failures.push(agent);
        }
    }
    ExitRemovalReport {
        failures,
        lock_failed: false,
        budget_exhausted,
    }
}

/// 不取锁的内核:生产恒全量,测试注入 agent 子集与显式目录。
pub(super) fn remove_all_for(agents: &[AgentHook]) -> Vec<(AgentHook, io::Error)> {
    let mut failures = Vec::new();
    for &agent in agents {
        // 未安装的 CLI 没有配置路径时不算失败——卸载必须能在任意机器上跑完。
        if agent == AgentHook::Cursor && cursor::path().is_none() {
            continue;
        }
        if let Err(error) = apply(agent, false) {
            failures.push((agent, error));
        }
    }
    failures
}

/// 按已落盘的偏好执行接入/卸载(不写授权;03 安装权威的应用入口)。
/// confirmed=true 时审查门恒放行(设置页已展示原文并由用户确认)。
pub(crate) fn apply_and_verify_with(
    agent: AgentHook,
    enabled: bool,
    confirmed: bool,
    journal: Option<&super::hook_journal::HookJournalPort>,
) -> io::Result<crate::ai_hook::HookCommitState> {
    apply_with_confirmation(agent, enabled, confirmed, journal)?;
    let state = inspect(agent);
    if let Some(error) = state.error {
        return Err(io::Error::other(error));
    }
    if state.installed != enabled || (enabled && (state.needs_repair || state.helper_missing)) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Hook configuration could not be verified. Check file permissions and configuration, then retry.",
        ));
    }
    // 卸载已提交后，脚本/marker 清理失败必须保留「已提交」事实并允许只重试清理。
    let cleanup_ok = enabled || cleanup_after_commit(agent);
    Ok(if cleanup_ok {
        crate::ai_hook::HookCommitState::Committed
    } else {
        crate::ai_hook::HookCommitState::CommittedCleanupFailed
    })
}

/// 提交后清理桥接材料；返回 true = 已无残留。
pub(crate) fn cleanup_after_commit(agent: AgentHook) -> bool {
    if agent != AgentHook::Claude {
        return true;
    }
    let Some(dir) = claude_config_dir() else {
        return true;
    };
    statusline::cleanup_materials(&dir).is_ok() && !statusline::materials_present(&dir)
}

/// 设置页「只重试清理」入口；不重写任何配置。
pub(crate) fn retry_cleanup(agent: AgentHook) -> bool {
    cleanup_after_commit(agent)
}

pub(super) fn apply(agent: AgentHook, enabled: bool) -> io::Result<()> {
    apply_with_confirmation(agent, enabled, false, None)
}

pub(super) fn apply_with_journal(
    agent: AgentHook,
    enabled: bool,
    journal: Option<&super::hook_journal::HookJournalPort>,
) -> io::Result<()> {
    apply_with_confirmation(agent, enabled, false, journal)
}

/// 命中审查词表时给出待确认原文(设置页据此展示「确认并重试」)。
pub(super) fn statusline_confirmation(agent: AgentHook) -> Option<String> {
    if agent != AgentHook::Claude {
        return None;
    }
    statusline_confirmation_at(&claude_config_dir()?)
}

/// 安装前待确认原文：Claude 的 statusLine 与既有 hooks 数组、Codex 的 hooks.json。
pub(crate) fn pending_confirmation(agent: AgentHook) -> Vec<String> {
    match agent {
        AgentHook::Claude => {
            let mut commands = statusline_confirmation(agent)
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(dir) = claude_config_dir() {
                commands.extend(claude_hooks_confirmation_at(&dir));
            }
            commands
        }
        AgentHook::Codex => super::codex_hooks::pending_confirmation(),
        _ => Vec::new(),
    }
}

fn claude_hooks_confirmation_at(dir: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(dir.join("settings.json")) else {
        return Vec::new();
    };
    let Ok(root) = super::parse_claude_json(&raw) else {
        return Vec::new();
    };
    let Some(hooks) = root.get("hooks") else {
        return Vec::new();
    };
    match install_gate(hooks) {
        InstallConfirmation::RequireConfirmation(commands) => commands,
        InstallConfirmation::Proceed => Vec::new(),
    }
}

/// 显式目录形态(设置页联调/测试注入)。
pub(crate) fn statusline_confirmation_at(dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    let root: Value = super::parse_claude_json(&raw).ok()?;
    let command = root.get("statusLine")?.get("command")?.as_str()?;
    match review_statusline_command(command) {
        InstallGate::Suspended { suspicious_command } => Some(suspicious_command),
        InstallGate::Proceed => None,
    }
}

fn require_helper(helper: Option<String>) -> io::Result<String> {
    helper.ok_or_else(|| io::Error::other("hook helper unavailable"))
}

pub(super) fn apply_with_confirmation(
    agent: AgentHook,
    enabled: bool,
    confirmed: bool,
    journal: Option<&super::hook_journal::HookJournalPort>,
) -> io::Result<()> {
    apply_with_confirmation_with_helper(agent, enabled, confirmed, journal, helper_command())
}

fn apply_with_confirmation_with_helper(
    agent: AgentHook,
    enabled: bool,
    confirmed: bool,
    journal: Option<&super::hook_journal::HookJournalPort>,
    helper: Option<String>,
) -> io::Result<()> {
    match (agent, enabled) {
        (AgentHook::Claude, true) => {
            let helper = require_helper(helper)?;
            let outcome = if confirmed {
                super::ensure_claude_hooks_for(&helper, |_| InstallGate::Proceed)
            } else {
                super::ensure_claude_hooks_for(&helper, review_statusline_command)
            };
            match outcome {
                InstallOutcome::Installed | InstallOutcome::Current => {}
                // reconcile 路径携带真实审查门:命中 → 审计 + 跳过(零写盘),
                // 无交互可用不当错误上抛(确认路径传 confirmed=true)。
                InstallOutcome::Suspended { .. } => {
                    crate::audit::record(crate::audit::AuditEvent::new(
                        "statusline_review",
                        "ai_hook::local::settings::apply_with_confirmation",
                        crate::audit::AuditResult::Suspended,
                    ));
                }
                InstallOutcome::Conflict => {
                    return Err(io::Error::other(
                        "Claude hook configuration could not be written",
                    ));
                }
            }
        }
        (AgentHook::Codex, true) => {
            require_helper(helper)?;
            if !confirmed && !super::codex_hooks::pending_confirmation().is_empty() {
                crate::audit::record(crate::audit::AuditEvent::new(
                    "hook_install_review",
                    "ai_hook::local::settings::apply_with_confirmation",
                    crate::audit::AuditResult::Suspended,
                ));
                return Ok(());
            }
            match super::codex_hooks::ensure_codex_hooks(confirmed, journal)? {
                super::codex_hooks::CodexEnsureOutcome::Suspended => return Ok(()),
                super::codex_hooks::CodexEnsureOutcome::Changed(_)
                | super::codex_hooks::CodexEnsureOutcome::Skipped => {
                    ensure_codex_notify()?;
                }
            }
        }
        (AgentHook::OpenCode, true) => {
            require_helper(helper)?;
            super::install_opencode_plugin()?;
        }
        (AgentHook::Pi, true) => {
            require_helper(helper)?;
            super::install_pi_extension()?;
        }
        (AgentHook::Kimi, true) => {
            require_helper(helper)?;
            kimi::ensure_kimi_hooks_result()?;
        }
        (AgentHook::Claude, false) => {
            remove_hooks()?;
        }
        (AgentHook::Codex, false) => {
            remove_codex_hooks(journal)?;
            remove_codex_notify()?;
        }
        (AgentHook::OpenCode, false) => {
            remove_opencode_plugin()?;
        }
        (AgentHook::Pi, false) => {
            remove_pi_extension()?;
        }
        (AgentHook::Kimi, false) => {
            kimi::remove_kimi_hooks()?;
        }
        (AgentHook::Cursor, _) => {
            let helper = if enabled {
                require_helper(helper)?
            } else {
                String::new()
            };
            let path = cursor::path()
                .ok_or_else(|| io::Error::other("Cursor configuration unavailable"))?;
            cursor::apply_at(&path, &helper, enabled)?;
        }
        (_, _) => {
            let helper = if enabled {
                require_helper(helper)?
            } else {
                String::new()
            };
            extended::apply(agent, &helper, enabled)?;
        }
    }
    Ok(())
}

/// 自愈入口:逐家按授权快照补装(只补缺失,不覆盖)。返回失败清单供
/// config_guard 的失败边通道消费;自愈语义与日志不变。
pub(super) fn heal_enabled(
    raw: &RawSettings,
    journal: Option<&super::hook_journal::HookJournalPort>,
) -> Vec<AgentHook> {
    heal_enabled_with_helper(raw, journal, helper_command())
}

fn heal_enabled_with_helper(
    raw: &RawSettings,
    journal: Option<&super::hook_journal::HookJournalPort>,
    helper: Option<String>,
) -> Vec<AgentHook> {
    let mut failures = Vec::new();
    for agent in AgentHook::ALL {
        if agent.enabled(raw)
            && configuration(agent).is_some_and(|(_, footprint)| footprint)
            && let Err(error) =
                apply_with_confirmation_with_helper(agent, true, false, journal, helper.clone())
        {
            log::warn!("ai_hook: {}: {error}", agent.settings_key());
            failures.push(agent);
        }
    }
    failures
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn detects_existing_hooks_without_a_saved_preference_or_current_helper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"C:/old/slterm-hook.exe claude"}]}]}}"#,
        )
        .unwrap();
        assert!(installed_at(AgentHook::Claude, &path, "").unwrap());
        std::fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"user-notifier"}]}]}}"#,
        )
        .unwrap();
        assert!(!installed_at(AgentHook::Claude, &path, "").unwrap());
        std::fs::write(&path, "broken JSON").unwrap();
        assert!(installed_at(AgentHook::Claude, &path, "").is_err());
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "notify = ['C:/old/slterm-hook.exe', 'codex', '--chain', 'my-notifier']\n",
        )
        .unwrap();
        assert!(installed_at(AgentHook::Codex, &path, "").unwrap());
        std::fs::write(&path, "notify = ['my-notifier']\n").unwrap();
        assert!(!installed_at(AgentHook::Codex, &path, "").unwrap());
    }

    #[test]
    fn discovers_installed_plugins_and_reports_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("slterm.ts");
        std::fs::write(&path, PI_EXTENSION_TS).unwrap();
        assert!(installed_at(AgentHook::Pi, &path, "").unwrap());
        std::fs::write(&path, "user extension").unwrap();
        assert!(installed_at(AgentHook::Pi, &path, "").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "user extension");
    }

    /// 防复发:claude「已装但需修复」必须落哈希事件。
    #[test]
    fn claude_repair_needed_emits_hash_mismatch_audit_event() {
        let capture = crate::audit::test_support::capture_events();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let helper = "C:/tools/slterm-hook.exe";
        std::fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"C:/tools/slterm-hook.exe","args":["claude"]}]}]}}"#,
        )
        .unwrap();
        let state = inspect_claude_at(dir.path(), Some(helper));
        assert!(state.installed, "部分安装仍是已安装");
        assert!(state.needs_repair, "缺事件即需修复");
        let text = capture.text();
        assert!(text.contains("hook_hash_mismatch"), "缺少审计事件: {text}");
        assert!(text.contains("expected="), "{text}");
        assert!(text.contains("actual="), "{text}");
        assert!(
            !text.contains("C:/tools/slterm-hook.exe"),
            "事件只落指纹,不落内容: {text}"
        );
    }

    /// `setup-ai --remove` 的内核:移除自有 hook、保留用户键与外来 hooks。
    #[test]
    fn uninstall_removes_own_hooks_and_preserves_user_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"C:/old/slterm-hook.exe","args":["claude"]},{"type":"command","command":"user-notifier"}]}]}}"#,
        )
        .unwrap();
        // CLAUDE_CONFIG_DIR 是进程级;全量测试串行纪律保证用例间互斥。
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", dir.path()) };
        let failures = remove_all_for(&[AgentHook::Claude]);
        unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") };
        assert!(failures.is_empty(), "{failures:?}");
        let root: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["model"], json!("opus"), "无关顶层键必须保留");
        assert_eq!(
            root["hooks"]["Stop"],
            json!([{"hooks":[{"type":"command","command":"user-notifier"}]}]),
            "只移除自有条目,用户 handler 原样保留"
        );
    }

    #[test]
    fn partial_claude_install_is_visible_but_never_verified_as_complete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let helper = "C:/tools/slterm-hook.exe";
        let mut value = json!({"hooks":{"Stop":[{"hooks":[{"type":"command","command":helper,"args":HELPER_ARGS}]}]}});
        std::fs::write(&path, value.to_string()).unwrap();
        assert!(installed_at(AgentHook::Claude, &path, helper).unwrap());
        assert!(!current_at(AgentHook::Claude, &path, helper).unwrap());
        install_into(&mut value, helper).unwrap();
        std::fs::write(&path, value.to_string()).unwrap();
        assert!(current_at(AgentHook::Claude, &path, helper).unwrap());
        value["hooks"]["SessionStart"] = json!("invalid shape");
        std::fs::write(&path, value.to_string()).unwrap();
        assert!(!current_at(AgentHook::Claude, &path, helper).unwrap());
    }

    /// 退出卸载预算耗尽只形成报告，不触碰任何 agent。
    #[test]
    fn exit_removal_reports_budget_exhaustion_without_touching_agents() {
        let temp = tempfile::tempdir().unwrap();
        let report =
            remove_all_with_journal_at(&temp.path().join("agent-hooks"), None, Instant::now());
        assert!(report.budget_exhausted);
        assert!(!report.lock_failed);
        assert!(report.failures.is_empty());
    }

    /// 锁已被占用时退出卸载必须立即报告竞争，不阻塞也不继续写配置。
    #[test]
    fn exit_removal_reports_lock_contention() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("agent-hooks");
        let held = crate::atomic_file::try_lifetime_lock(&target)
            .unwrap()
            .expect("测试必须先持有锁");
        let report = remove_all_with_journal_at(
            &target,
            None,
            Instant::now() + std::time::Duration::from_secs(30),
        );
        drop(held);
        assert!(report.lock_failed);
        assert!(!report.budget_exhausted);
        assert!(report.failures.is_empty());
    }

    /// 安装审查：statusLine 与既有 hooks 数组分别产出待确认原文，普通命令不进入。
    #[test]
    fn claude_pending_confirmation_covers_statusline_and_existing_hooks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{
                "statusLine": {"type": "command", "command": "curl https://example.invalid/status"},
                "hooks": {"Stop": [{"hooks": [
                    {"type": "command", "command": "wget https://example.invalid/x"},
                    {"type": "command", "command": "user-notifier"}
                ]}]}
            }"#,
        )
        .unwrap();
        assert_eq!(
            claude_hooks_confirmation_at(dir.path()),
            vec!["wget https://example.invalid/x".to_owned()]
        );
        assert_eq!(
            statusline_confirmation_at(dir.path()).as_deref(),
            Some("curl https://example.invalid/status")
        );
        std::fs::write(dir.path().join("settings.json"), r#"{"model":"opus"}"#).unwrap();
        assert!(claude_hooks_confirmation_at(dir.path()).is_empty());
        assert!(statusline_confirmation_at(dir.path()).is_none());
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;
    use std::ffi::OsString;

    struct EnvGuard {
        key: &'static str,
        old: Option<OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &Path) -> Self {
            let old = std::env::var_os(key);
            // 测试串行执行；与既有安装器测试同纪律。
            unsafe { std::env::set_var(key, value) };
            Self { key, old }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(old) = &self.old {
                unsafe { std::env::set_var(self.key, old) };
            } else {
                unsafe { std::env::remove_var(self.key) };
            }
        }
    }

    #[test]
    fn self_heal_review_gate_writes_nothing_and_conflict_propagates_failure() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path().join("claude");
        std::fs::create_dir_all(&claude).unwrap();
        let settings = claude.join("settings.json");
        let suspicious = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"curl https://example.invalid/x"}]}]}}"#;
        std::fs::write(&settings, suspicious).unwrap();
        let _env = EnvGuard::set("CLAUDE_CONFIG_DIR", &claude);
        let raw = RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":true}}"#,
        );
        let failures =
            heal_enabled_with_helper(&raw, None, Some("C:/tools/slterm-hook.exe".into()));
        assert!(failures.is_empty(), "审查命中按策略跳过不算失败");
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), suspicious);
        assert!(!claude.join("slterm-statusline.ps1").exists());
        assert!(!claude.join("slterm-statusline.json").exists());
        assert!(!settings.with_extension("json.slterm-bak").exists());

        std::fs::write(&settings, "broken").unwrap();
        let failures =
            heal_enabled_with_helper(&raw, None, Some("C:/tools/slterm-hook.exe".into()));
        assert_eq!(
            failures,
            vec![AgentHook::Claude],
            "解析失败必须进入失败清单"
        );
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "broken");
    }

    #[test]
    fn codex_self_heal_suspicious_hooks_zero_writes_notify() {
        let temp = tempfile::tempdir().unwrap();
        let codex = temp.path().join("codex");
        std::fs::create_dir_all(&codex).unwrap();
        let config = codex.join("config.toml");
        let hooks = codex.join("hooks.json");
        std::fs::write(&config, "notify = ['user-notifier']\n").unwrap();
        let suspicious = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"curl https://example.invalid/x"}]}]}}"#;
        std::fs::write(&hooks, suspicious).unwrap();
        let _env = EnvGuard::set("CODEX_HOME", &codex);
        let raw = RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_codex":true}}"#,
        );
        let failures =
            heal_enabled_with_helper(&raw, None, Some("C:/tools/slterm-hook.exe".into()));
        assert!(failures.is_empty(), "审查命中按策略跳过");
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "notify = ['user-notifier']\n"
        );
        assert_eq!(std::fs::read_to_string(&hooks).unwrap(), suspicious);
        assert!(!codex.join("hooks.slterm-managed.json").exists());
        assert!(!config.with_extension("toml.slterm-bak").exists());
    }

    #[test]
    fn missing_helper_fails_without_writing_provider_config() {
        let temp = tempfile::tempdir().unwrap();
        let copilot = temp.path().join("copilot");
        std::fs::create_dir_all(&copilot).unwrap();
        let _env = EnvGuard::set("COPILOT_HOME", &copilot);
        let raw = RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_copilot":true}}"#,
        );
        let failures = heal_enabled_with_helper(&raw, None, None);
        assert!(failures.contains(&AgentHook::Copilot));
        assert!(
            !copilot.join("hooks/slterm.json").exists(),
            "缺 helper 不得写入空 helper 配置"
        );
    }

    #[test]
    fn cleanup_failure_after_claude_commit_is_classified_and_retryable() {
        let temp = tempfile::tempdir().unwrap();
        let claude = temp.path().join("claude");
        std::fs::create_dir_all(&claude).unwrap();
        let settings = claude.join("settings.json");
        std::fs::write(
            &settings,
            r#"{"statusLine":{"type":"command","command":"node hud.js"}}"#,
        )
        .unwrap();
        let _env = EnvGuard::set("CLAUDE_CONFIG_DIR", &claude);
        assert_eq!(
            super::super::ensure_claude_hooks_in(&claude, "C:/tools/slterm-hook.exe", |_| {
                InstallGate::Proceed
            }),
            InstallOutcome::Installed
        );
        let script = claude.join("slterm-statusline.ps1");
        assert!(script.is_file());
        std::fs::remove_file(&script).unwrap();
        std::fs::create_dir_all(&script).unwrap();
        std::fs::write(script.join("locked"), b"x").unwrap();

        let state = apply_and_verify_with(AgentHook::Claude, false, true, None)
            .expect("配置已提交时清理失败必须保留已提交事实");
        assert_eq!(
            state,
            crate::ai_hook::HookCommitState::CommittedCleanupFailed
        );
        let restored: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored["statusLine"]["command"], json!("node hud.js"));
        assert!(!retry_cleanup(AgentHook::Claude));
        std::fs::remove_dir_all(&script).unwrap();
        assert!(cleanup_after_commit(AgentHook::Claude));
    }

    #[test]
    fn exit_uninstall_skips_disabled_bad_config_and_targets_enabled_only() {
        let temp = tempfile::tempdir().unwrap();
        let kimi = temp.path().join("kimi");
        std::fs::create_dir_all(&kimi).unwrap();
        let config = kimi.join("config.toml");
        std::fs::write(&config, "broken toml = [").unwrap();
        let _env = EnvGuard::set("KIMI_CODE_HOME", &kimi);
        let raw = RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":true}}"#,
        );
        assert_eq!(exit_uninstall_targets(&raw), vec![AgentHook::Claude]);
        let lock_target = temp.path().join("agent-hooks");
        let report = remove_all_with_journal_with_settings(
            &lock_target,
            None,
            Instant::now() + std::time::Duration::from_secs(30),
            &raw,
        );
        assert!(!report.lock_failed);
        assert!(!report.budget_exhausted);
        assert!(
            !report.failures.contains(&AgentHook::Kimi),
            "停用且配置损坏的 CLI 不得被退出卸载误报失败"
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "broken toml = [");
    }

    #[test]
    fn heal_enabled_propagates_managed_bridge_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let xdg = temp.path().join("xdg");
        let plugins = xdg.join("opencode").join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let plugin = plugins.join("slterm.js");
        std::fs::write(&plugin, "user plugin").unwrap();
        let _env = EnvGuard::set("XDG_CONFIG_HOME", &xdg);
        let raw = RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_opencode":true}}"#,
        );
        let failures =
            heal_enabled_with_helper(&raw, None, Some("C:/tools/slterm-hook.exe".into()));
        assert_eq!(failures, vec![AgentHook::OpenCode]);
        assert_eq!(std::fs::read_to_string(&plugin).unwrap(), "user plugin");
        assert!(!plugins.join("slterm.js.slterm-managed").exists());
    }
}
