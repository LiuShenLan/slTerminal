//! AI 生命周期集成。依赖流向:
//! 传输 -> 协议/载荷 -> 类型化事件 -> 排序 -> pane 生命周期。
//!
//! UI 适配器渲染共享的生命周期并投递它的通知,绝不通过扫终端散文重新解释
//! 一条已完成的 hook。屏幕证据是对当前集成缺失能力的显式兜底。
//!
//! `SLTERM_HOOK_LOG` 诊断桥接投递而不记载荷;`GateVerdict` 在应用调试日志里
//! 解释每一条被拒事件。
//!
//! 落盘范围:协议/载荷/事件门/仲裁、安装权威与安装器、
//! 壳侧事件通道(命名管道线程 → 进程内 mpsc → GPUI foreground
//! 排水 → `AgentActivity` 的 pane 宿主)。
//!
//! 缝合点(不在本模块消费):设置页数据源消费 `integrations::inspect()` 归
//! 设置域;`config_guard` 随设置域启动链挂接;通知漏斗消费
//! TurnDone/NeedsAttention 两个状态边归 `notify`。

mod bridges;
/// Hooks 草稿 JSON 子树解析（重复键/坏 JSON/非法 UTF-8 拒绝）。
pub(crate) mod draft;
/// 按面板实例＋CLI＋层级隔离的 Hooks 草稿宿主。
pub(crate) mod draft_host;
/// 设置页 hooks 编辑域(轨二):用户/第三方 handler 可编辑,marker 认领组只读。
pub(crate) mod editor;
mod event;
mod exit;
pub(crate) mod installation;
pub(crate) mod integrations;
mod lifecycle;
mod local;

pub(crate) use local::is_protected_path;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// 安装器接管的共享 CLI 配置；进程级快照，随设置快照刷新。
static MANAGED_CLI_CONFIGS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
/// 词法键 → 规范父目录键的别名缓存；由后台探测任务填充，前台刷新只读。
static MANAGED_CLI_CANONICAL_KEYS: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();

fn managed_cli_key(path: &Path) -> String {
    // 纯词法归一：前台能力查询不得触发文件系统规范化 I/O。
    slterm_path::lexical_key(path)
}

/// 全部可能受保护的 CLI 配置路径（供后台别名缓存）。
pub(crate) fn all_cli_config_paths() -> Vec<std::path::PathBuf> {
    local::all_cli_config_paths()
}

/// 后台解析真实父目录并缓存规范别名键；前台刷新同时登记两套键。
pub(crate) fn cache_managed_cli_canonical_keys(paths: &[std::path::PathBuf]) {
    let mut cache = MANAGED_CLI_CANONICAL_KEYS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("受保护 CLI 配置别名锁不得中毒");
    for path in paths {
        let Some(parent) = path.parent() else {
            continue;
        };
        let Ok(canonical_parent) = dunce::canonicalize(parent) else {
            continue;
        };
        let Some(name) = path.file_name() else {
            continue;
        };
        let canonical_path = canonical_parent.join(name);
        cache.insert(managed_cli_key(path), managed_cli_key(&canonical_path));
    }
}

/// 按当前设置与磁盘安装事实重建受保护配置集合；返回集合是否变化，
/// 供已打开文档热刷新。
pub(crate) fn refresh_managed_cli_configs(
    raw: &slterm_settings::RawSettings,
    installed: &BTreeSet<slterm_settings::AgentHook>,
) -> bool {
    let paths = local::managed_cli_config_paths(raw, installed);
    let aliases = MANAGED_CLI_CANONICAL_KEYS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("受保护 CLI 配置别名锁不得中毒")
        .clone();
    let mut keys = BTreeSet::new();
    for path in &paths {
        let lexical = managed_cli_key(path);
        if let Some(canonical) = aliases.get(&lexical) {
            keys.insert(canonical.clone());
        }
        keys.insert(lexical);
    }
    let mut guard = MANAGED_CLI_CONFIGS
        .get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .expect("受保护 CLI 配置锁不得中毒");
    if *guard == keys {
        return false;
    }
    *guard = keys;
    true
}

/// 该路径当前是否由安装器接管（通用编辑器与 CRUD 硬只读）。
pub(crate) fn is_managed_cli_config(path: &Path) -> bool {
    MANAGED_CLI_CONFIGS.get().is_some_and(|set| {
        set.lock()
            .expect("受保护 CLI 配置锁不得中毒")
            .contains(&managed_cli_key(path))
    })
}

#[cfg(test)]
pub(crate) fn set_managed_cli_configs_for_test(paths: &[std::path::PathBuf]) {
    let keys = paths.iter().map(|path| managed_cli_key(path)).collect();
    *MANAGED_CLI_CONFIGS
        .get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .expect("受保护 CLI 配置锁不得中毒") = keys;
}
mod native_events;
mod ordering;
mod payload;
mod protocol;
mod windows;

// re-export 面是壳侧、工作区与通知域的缝合点(事件排水、pane 宿主、通知漏斗)。
pub(crate) use event::CodexHookMode;
pub use event::{
    AiBackgroundTasks, AiHookEvent, AiHookKind, AiPermissionMode, AiTurnOutcome, AttentionContext,
};
#[allow(unused_imports)] // 能力表消费点归通知漏斗 / runtime 快照。
pub use event::{AiHookCapabilities, capabilities_for};
/// 设置域启动链持有该守卫；失败边只经封闭类别回到壳前台呈现。
pub(crate) use exit::{HookExitPort, HookExitReport, ProductionHookExit};
pub(crate) use lifecycle::AgentActivity;
pub(crate) use local::config_guard::{HookFailureKind, spawn_config_guard_with};
pub(crate) use local::hook_journal::{
    HOOK_JOURNAL_DIR, HOOKS_INSTALL_KIND, HOOKS_UNINSTALL_KIND, HookJournalPort,
    HooksJournalRecoverer,
};
pub(crate) use local::statusline::{ContextUsage, signal_path as statusline_signal_path};
pub use ordering::GateVerdict;
pub(crate) use ordering::{accept_for_pane, reorder_batch};
pub(crate) use protocol::parse_envelope;

#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod tests;

/// 把本实例管道名带进子 shell 的环境变量(ConPTY 会合并当前进程环境,在首个
/// PTY spawn 之前进程级 set 即覆盖全部 pane)。
pub const PIPE_ENV: &str = "SLTERM_NOTIFY_PIPE";
/// 每 pane 身份,注入各 pane 的 PTY 环境。
pub const PANE_ENV: &str = "SLTERM_PANE_ID";
/// `slterm-hook.exe` 的绝对路径,导出给 opencode Bun 插件(它自己解析不出
/// slterm.exe 的安装目录,只能 shell out 到这座桥)。作用域同 [`PIPE_ENV`]。
pub const HOOK_EXE_ENV: &str = "SLTERM_HOOK_EXE";

/// 仅用于阻止未知 notify 包装器再次套娃;子串不能作为修改/删除的归属依据。
fn contains_helper(value: &str) -> bool {
    value.contains("slterm-hook")
}

/// 幂等认领完整自有命令(安装器用)。
fn is_helper_executable(value: &str) -> bool {
    let filename = value.rsplit(['/', '\\']).next().unwrap_or_default();
    let absolute = value.starts_with('/')
        || value.starts_with("\\\\")
        || (value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && value.as_bytes().get(1) == Some(&b':')
            && matches!(value.as_bytes().get(2), Some(b'/' | b'\\')));
    // cmd / PowerShell 即使双引号内仍会解释 `%`、`$`、反引号、`!` 等展开与
    // 转义语法;任何元字符都意味着命令不是安装器产生的纯路径调用。
    const SHELL_META: &[char] = &[
        '"', '\'', '\r', '\n', '\0', '%', '$', '`', '^', '!', '&', '|', '<', '>', ';', '(', ')',
        '{', '}',
    ];
    (value == filename || absolute)
        && !value.chars().any(char::is_control)
        && !value.contains(SHELL_META)
        && ["slterm-hook.exe", "slterm-hook"]
            .iter()
            .any(|name| filename.eq_ignore_ascii_case(name))
}

/// 只接受安装器产生的单条调用;echo、管道和追加命令仍属于用户。
///
/// POSIX sh 的单引号转义形态随 unix/remote 整支裁剪:Windows hook 命令
/// 只认双引号包裹,单引号路径直接判非自有。
fn is_helper_shell_command(command: &str, source: &str) -> bool {
    let Some(path) = command
        .trim()
        .strip_suffix(source)
        .and_then(|s| s.strip_suffix(' '))
    else {
        return false;
    };
    let path = path.trim_end();
    let executable = if let Some(quoted) = path.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
    {
        if quoted.contains('"') {
            return false;
        }
        quoted
    } else {
        if path.chars().any(char::is_whitespace)
            || path.contains([
                '"', '\'', ';', '&', '|', '<', '>', '%', '$', '`', '^', '!', '(', ')', '{', '}',
            ])
        {
            return false;
        }
        path
    };
    is_helper_executable(executable)
}

/// hook 条目的 argv 尾。`claude` 是 `slterm-hook` 从 `args[0]` 读的 source
/// 判别符,必须作为真实参数传递:若改成拼进命令字符串,就得由某个 shell
/// 重解析整行——那正是上游 #80 炸掉的形态。
const HELPER_ARGS: [&str; 1] = ["claude"];

/// 我们订阅的 claude hook 事件与编辑器完整目录；白名单单源在 `slterm_hooks`。
pub(crate) use slterm_hooks::{CLAUDE_EVENT_CATALOG, CLAUDE_EVENTS};

/// 卸载器入口(`setup-ai --remove`):移除全部 AI CLI 的 hook 注入。
pub(crate) use local::claude_config_dir;
pub(crate) use local::settings::remove_all as remove_all_hooks;

pub(crate) use windows::prepare_process_environment;
/// 命名管道服务入口；生产由启动链持有，测试使用同一实现。
pub use windows::spawn_gpui_server;

#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn helper_ownership_judges_only_complete_own_commands() {
        // 带空格路径的双引号包裹(上游 #80 教训)。
        assert!(is_helper_shell_command(
            r#""C:\Program Files\slTerminal\slterm-hook.exe" claude"#,
            "claude"
        ));
        assert!(is_helper_shell_command("slterm-hook claude", "claude"));
        // echo/管道/追加命令仍属于用户;单引号形态在 Windows 不是合法引用。
        for command in [
            r#"C:\slTerminal\slterm-hook.exe claude && echo done"#,
            r#"echo C:\slTerminal\slterm-hook.exe claude"#,
            "'C:\\slTerminal\\slterm-hook.exe' claude",
            r#"C:\slTerminal\slterm-hook.exe claude | more"#,
            r#"C:\slTerminal\other-hook.exe claude"#,
            r#""C:\dir\%USERPROFILE%\slterm-hook.exe" claude"#,
            r#""C:\dir\$env:TEMP\slterm-hook.exe" claude"#,
            "\"C:\\dir\\`whoami\\slterm-hook.exe\" claude",
            r#""C:\dir\!PATH!\slterm-hook.exe" claude"#,
            r#""C:\dir\^calc\slterm-hook.exe" claude"#,
            r#""C:\dir\(x)\slterm-hook.exe" claude"#,
            r#""C:\dir\{a}\slterm-hook.exe" claude"#,
        ] {
            assert!(!is_helper_shell_command(command, "claude"), "{command}");
        }
        assert!(is_helper_executable(r"C:\slTerminal\SLTERM-HOOK.EXE"));
        assert!(!is_helper_executable("slterm-hook.exe; calc"));
        assert!(!is_helper_executable(
            r"C:\dir\%USERPROFILE%\slterm-hook.exe"
        ));
        assert!(!is_helper_executable(r"C:\dir\$env:x\slterm-hook.exe"));
        assert!(!is_helper_executable("C:\\dir\\`x\\slterm-hook.exe"));
        assert!(!is_helper_executable(r"C:\dir\!PATH!\slterm-hook.exe"));
        assert!(!is_helper_executable(r"C:\dir\^x\slterm-hook.exe"));
        assert!(contains_helper(
            "--previous-notify C:/x/slterm-hook.exe codex"
        ));
        assert!(!contains_helper("--previous-notify C:/x/notify.exe codex"));
    }
}

/// 注入以用户级设置文件提交为边界的三种结果。
///
/// 提交后清理失败必须保留「已提交」事实并提供只清理的重试；提交前失败
/// 已回滚准备材料，只能重新安装，不得伪装为部分成功。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HookCommitState {
    Committed,
    CommittedCleanupFailed,
}

/// Hooks 草稿写前重读结论。
///
/// 只有基线（草稿进入编辑时观察到的文件指纹）与当前指纹一致才允许写入；
/// 外部修改、删除或外部新建都保留草稿并要求重新加载，绝不自动合并。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftWriteGuard {
    Write,
    ExternalModified,
}

/// 指纹为文件内容 SHA-256；`None` 表示文件不存在。
pub(crate) fn draft_write_guard(
    baseline: Option<[u8; 32]>,
    current: Option<[u8; 32]>,
) -> DraftWriteGuard {
    if baseline == current {
        DraftWriteGuard::Write
    } else {
        DraftWriteGuard::ExternalModified
    }
}

#[cfg(test)]
mod draft_guard_tests {
    use super::{DraftWriteGuard, draft_write_guard};

    /// 写前重读：基线缺失、外部新建、修改与删除都拒绝写入并保留草稿。
    #[test]
    fn hooks_external_modification_guard() {
        let a = [0x11_u8; 32];
        let b = [0x22_u8; 32];
        assert_eq!(
            draft_write_guard(None, None),
            DraftWriteGuard::Write,
            "文件不存在时按空配置创建"
        );
        assert_eq!(draft_write_guard(Some(a), Some(a)), DraftWriteGuard::Write);
        assert_eq!(
            draft_write_guard(Some(a), Some(b)),
            DraftWriteGuard::ExternalModified,
            "外部修改必须保留草稿"
        );
        assert_eq!(
            draft_write_guard(Some(a), None),
            DraftWriteGuard::ExternalModified,
            "外部删除必须保留草稿"
        );
        assert_eq!(
            draft_write_guard(None, Some(a)),
            DraftWriteGuard::ExternalModified,
            "外部新建不得被覆盖"
        );
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod managed_cli_config_tests {
    use super::*;

    /// 保护集按真实路径大小写不敏感匹配；停用刷新后立即放开。
    #[test]
    fn managed_cli_configs_match_lowercased_real_paths() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("settings.json");
        std::fs::write(&config, "{}").unwrap();
        set_managed_cli_configs_for_test(std::slice::from_ref(&config));
        assert!(is_managed_cli_config(&config));
        assert!(!is_managed_cli_config(&temp.path().join("other.json")));
        let raw = slterm_settings::RawSettings::default();
        refresh_managed_cli_configs(&raw, &BTreeSet::new());
        assert!(
            !is_managed_cli_config(&config),
            "刷新后必须按当前接入设置重建集合"
        );
        set_managed_cli_configs_for_test(&[]);
    }

    #[cfg(windows)]
    #[test]
    fn installed_agent_stays_protected_after_disable_and_junction_alias_matches() {
        use slterm_settings::AgentHook;

        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real-claude");
        let alias = temp.path().join("alias-claude");
        std::fs::create_dir_all(&real).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(&real)
            .status()
            .expect("必须调用 cmd 创建 junction");
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
        let alias_config = alias.join("settings.json");
        let canonical_config = real.join("settings.json");
        std::fs::write(&canonical_config, "{}").unwrap();
        let old = std::env::var_os("CLAUDE_CONFIG_DIR");
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &alias) };

        cache_managed_cli_canonical_keys(std::slice::from_ref(&alias_config));
        let enabled = slterm_settings::RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":true}}"#,
        );
        refresh_managed_cli_configs(&enabled, &BTreeSet::new());
        assert!(is_managed_cli_config(&alias_config));
        assert!(
            is_managed_cli_config(&canonical_config),
            "规范父目录别名必须命中保护集"
        );

        let disabled = slterm_settings::RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":false}}"#,
        );
        let installed = BTreeSet::from([AgentHook::Claude]);
        refresh_managed_cli_configs(&disabled, &installed);
        assert!(
            is_managed_cli_config(&canonical_config),
            "停用但磁盘仍安装时保护不得撤销"
        );
        refresh_managed_cli_configs(&disabled, &BTreeSet::new());
        assert!(
            !is_managed_cli_config(&canonical_config),
            "卸载确认后才移出保护集"
        );

        match old {
            Some(old) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", old) },
            None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
        }
        let _ = std::fs::remove_dir(&alias);
        set_managed_cli_configs_for_test(&[]);
    }

    #[cfg(windows)]
    #[test]
    fn managed_cli_config_stays_protected_after_file_is_created_later() {
        use slterm_settings::AgentHook;

        struct EnvRestore(Option<std::ffi::OsString>);
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", value) },
                    None => unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") },
                }
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real-claude-missing");
        let alias = temp.path().join("alias-claude-missing");
        std::fs::create_dir_all(&real).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(&real)
            .status()
            .expect("调用 cmd 创建 junction");
        assert!(status.success(), "Windows 必须能创建临时目录 junction");
        let _restore = EnvRestore(std::env::var_os("CLAUDE_CONFIG_DIR"));
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &alias) };

        let alias_config = alias.join("settings.json");
        let canonical_config = real.join("settings.json");
        assert!(!canonical_config.exists());
        cache_managed_cli_canonical_keys(std::slice::from_ref(&alias_config));
        let enabled = slterm_settings::RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":true}}"#,
        );
        refresh_managed_cli_configs(&enabled, &BTreeSet::new());
        assert!(is_managed_cli_config(&alias_config));
        assert!(
            is_managed_cli_config(&canonical_config),
            "文件尚未创建时规范别名也必须进入保护集"
        );

        std::fs::write(&canonical_config, "{}").unwrap();
        assert!(
            is_managed_cli_config(&canonical_config),
            "文件创建后保护不得失效"
        );
        let alternate_spelling = std::path::PathBuf::from(
            canonical_config
                .to_string_lossy()
                .replace('\\', "/")
                .to_uppercase(),
        );
        assert!(
            is_managed_cli_config(&alternate_spelling),
            "同路径不同拼写必须命中保护集"
        );
        refresh_managed_cli_configs(&enabled, &BTreeSet::from([AgentHook::Claude]));
        assert!(is_managed_cli_config(&canonical_config));
        let disabled = slterm_settings::RawSettings::from_json_bytes(
            br#"{"agent_hooks":{"slterm_ai_hooks":false,"slterm_ai_hooks_claude":false}}"#,
        );
        refresh_managed_cli_configs(&disabled, &BTreeSet::new());
        assert!(!is_managed_cli_config(&canonical_config));
        let _ = std::fs::remove_dir(&alias);
        set_managed_cli_configs_for_test(&[]);
    }
}
