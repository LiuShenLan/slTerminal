//! 本地 pane 的 Agent 身份契约。
//!
//! 让 pane 里的任何进程——尤其是 Codex / Claude Code 这类 AI CLI——在不读源码、
//! 不扫进程的前提下回答三个问题:
//!
//! | 问题 | 变量 |
//! | --- | --- |
//! | 我在什么终端里? | `TERM_PROGRAM` / `TERM_PROGRAM_VERSION` |
//! | 我是哪个 pane? | `SLTERM_PANE_ID` |
//! | 当前可执行文件在哪里? | `SLTERM_CLI` / `SLTERM_BIN_DIR` / `PATH` |
//!
//! 前两行是**识别**,第三行是**可执行文件发现**;这些变量只描述事实,不承担工作流指导。
//!
//! # 只进本地 PTY
//!
//! 这些变量只注入本机 PTY。SSH/WSL 臂随平台裁剪整支不迁,`WSLENV` 合并
//! 与 `SLTERM_PANE_REMOTE` 常量不立:远程 pane 语义无对象。
//!
//! # 幂等
//!
//! 在 slTerminal 的 pane 里再开一个 slTerminal 是常规操作(嵌套 shell、
//! 测试用的隔离实例)。因此 `PATH` 前置按值判重:套多少层,环境块都不增长。

use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::path::{Path, PathBuf};

pub(crate) use crate::ai_hook::PANE_ENV;

/// `TERM_PROGRAM` 的取值。这是程序判断「我跑在哪个终端里」的事实标准入口,
/// 终端生态普遍使用同一个变量,所以第三方工具的既有识别逻辑不需要为
/// slTerminal 改代码。
pub const TERM_PROGRAM: &str = "slterm";

/// slTerminal 可执行文件的绝对路径。
///
/// 便携版(解压即用)不一定在 `PATH` 上,而 Agent 需要的是「现在就能执行」,
/// 不是「也许装过」。给精确路径就不必让模型去猜安装位置。
pub const CLI_ENV: &str = "SLTERM_CLI";

/// [`CLI_ENV`] 所在目录,同时被前置到 `PATH`,这样 `slterm` 裸命令也可用。
pub const BIN_DIR_ENV: &str = "SLTERM_BIN_DIR";

/// 当前 slTerminal 进程的 PID。和 pane id 一起构成进程归属,避免两个同时
/// 运行的实例各自的 pane 1 被身份探测混在一起。
pub const PROCESS_ENV: &str = "SLTERM_PROCESS_ID";

const TERM_PROGRAM_ENV: &str = "TERM_PROGRAM";
const TERM_PROGRAM_VERSION_ENV: &str = "TERM_PROGRAM_VERSION";
const PATH_ENV: &str = "PATH";

/// 把身份契约写进一个本地 PTY 的环境表。
///
/// 调用点必须在所有其它 `env` 写入之后:本函数以环境表里的 `PATH` 现值为基准
/// 前置 bin 目录,与调用顺序无关地保住已有条目。
pub fn apply(options: &mut slterm_terminal::tty::Options, pane_id: impl Display) {
    let env = &mut options.env;
    insert_env(env, PANE_ENV, pane_id.to_string());
    insert_env(env, PROCESS_ENV, std::process::id().to_string());
    insert_env(env, TERM_PROGRAM_ENV, TERM_PROGRAM);
    insert_env(env, TERM_PROGRAM_VERSION_ENV, env!("CARGO_PKG_VERSION"));

    if let Some(executable) = executable() {
        insert_env(env, CLI_ENV, executable.as_os_str());
        if let Some(directory) = executable.parent() {
            insert_env(env, BIN_DIR_ENV, directory.as_os_str());
            if let Some(path) = prepended_path(directory, env_value(env, PATH_ENV)) {
                insert_env(env, PATH_ENV, path);
            }
        }
    }
}

fn env_value<'a>(env: &'a slterm_terminal::tty::Environment, name: &str) -> Option<&'a OsStr> {
    env.get(name)
}

fn insert_env(env: &mut slterm_terminal::tty::Environment, name: &str, value: impl AsRef<OsStr>) {
    env.insert(name, value);
}

/// 当前运行的 slTerminal 可执行文件。
///
/// 优先 `current_exe()` 而不是继承来的 [`CLI_ENV`]:嵌套启动时,继承值指向
/// 外层那个二进制，可能已经是旧版本或另一个便携副本;PTY 应当指向**当前
/// 终端实例**的进程。
pub fn executable() -> Option<PathBuf> {
    preferred_executable(
        std::env::current_exe().ok(),
        std::env::var_os(CLI_ENV).map(PathBuf::from),
    )
}

fn preferred_executable(current: Option<PathBuf>, inherited: Option<PathBuf>) -> Option<PathBuf> {
    current.or(inherited)
}

/// 把 `directory` 挪到 `PATH` 首位,返回新值;已经在首位时返回 `None`。
///
/// 先移除所有等值项再前置,所以重复调用是稳定的——否则每层嵌套都会给环境块
/// 多加一份同样的目录。
fn prepended_path(directory: &Path, current: Option<&OsStr>) -> Option<OsString> {
    let current = match current {
        Some(value) => value.to_os_string(),
        None => std::env::var_os(PATH_ENV).unwrap_or_default(),
    };
    let mut entries: Vec<PathBuf> = std::env::split_paths(&current).collect();
    if entries
        .first()
        .is_some_and(|first| same_directory(first, directory))
    {
        return None;
    }
    entries.retain(|entry| !same_directory(entry, directory));
    entries.insert(0, directory.to_path_buf());
    // `join_paths` 在某条目自带分隔符时失败。那种 `PATH` 本来就已经坏了,
    // 保留原值比写回一个被截断的列表安全。
    std::env::join_paths(entries).ok()
}

fn same_directory(left: &Path, right: &Path) -> bool {
    // 词法键先归一分隔符、尾斜杠与 Windows 大小写；存在路径再按真实目录
    // 身份比较 junction / 8.3 短名等别名。
    if slterm_path::lexical_key(left) == slterm_path::lexical_key(right) {
        return true;
    }
    match (dunce::canonicalize(left), dunce::canonicalize(right)) {
        (Ok(left), Ok(right)) => {
            slterm_path::lexical_key(&left) == slterm_path::lexical_key(&right)
        }
        _ => false,
    }
}

#[cfg(test)]
mod env_contract_tests {
    use super::*;
    use slterm_terminal::tty;

    fn applied_options(pane_id: u64) -> tty::Options {
        let mut options = tty::Options::default();
        apply(&mut options, pane_id);
        options
    }

    fn applied(pane_id: u64) -> tty::Environment {
        applied_options(pane_id).env
    }

    #[test]
    fn identity_group_is_exact_and_legacy_names_are_absent() {
        let env = applied(17);
        let executable = executable().expect("测试二进制的 current_exe 一定存在");
        let bin_dir = executable.parent().expect("可执行文件必有父目录");
        assert_eq!(env.get(PANE_ENV), Some(OsStr::new("17")));
        let process_id = std::process::id().to_string();
        assert_eq!(env.get(PROCESS_ENV), Some(OsStr::new(&process_id)));
        assert_eq!(env.get(CLI_ENV), Some(executable.as_os_str()));
        assert_eq!(env.get(BIN_DIR_ENV), Some(bin_dir.as_os_str()));
        assert_eq!(env.get(TERM_PROGRAM_ENV), Some(OsStr::new(TERM_PROGRAM)));
        assert_eq!(
            env.get(TERM_PROGRAM_VERSION_ENV),
            Some(OsStr::new(env!("CARGO_PKG_VERSION")))
        );
        // 旧品牌名与远程 pane 常量不立,环境组不许多出任何身份键。
        for legacy in [
            "NEBULA_PANE_ID",
            "NEBULA_CLI",
            "NEBULA_BIN_DIR",
            "PEBREL_CLI",
            "SLTERM_PANE_REMOTE",
        ] {
            assert!(!env.contains_key(legacy), "{legacy} 不应存在");
        }
        let expected: Vec<&str> = vec![
            PANE_ENV,
            PROCESS_ENV,
            CLI_ENV,
            BIN_DIR_ENV,
            TERM_PROGRAM_ENV,
            TERM_PROGRAM_VERSION_ENV,
        ];
        for key in expected {
            assert!(env.contains_key(key), "{key} 缺失");
        }
    }

    #[test]
    fn cli_directory_leads_path() {
        let env = applied(1);
        let bin_dir = PathBuf::from(env.get(BIN_DIR_ENV).expect("bin dir"));
        let path = env.get(PATH_ENV).expect("PATH 缺少 bin 目录时应被重写");
        let first = std::env::split_paths(path)
            .next()
            .expect("first PATH entry");
        assert!(
            same_directory(&first, &bin_dir),
            "{first:?} should lead PATH"
        );
    }

    #[test]
    fn path_prepend_is_idempotent_and_does_not_duplicate_entries() {
        let directory = Path::new(r"D:\slTerminal\bin");
        let base = std::env::join_paths([r"D:\tools", r"D:\Windows"]).expect("join");

        let once = prepended_path(directory, Some(base.as_os_str())).expect("首次调用改写 PATH");
        // 已在首位 → 不再重写,嵌套启动因此不会让环境块增长。
        assert_eq!(prepended_path(directory, Some(once.as_os_str())), None);

        // 目录在中段时移到首位,且不留下重复项。
        let middle =
            std::env::join_paths([r"D:\tools", r"D:\SLTERMINAL\BIN", r"D:\Windows"]).expect("join");
        let moved =
            prepended_path(directory, Some(middle.as_os_str())).expect("非首位条目应被前移");
        let entries: Vec<PathBuf> = std::env::split_paths(&moved).collect();
        assert!(same_directory(&entries[0], directory));
        assert_eq!(
            entries
                .iter()
                .filter(|entry| same_directory(entry, directory))
                .count(),
            1
        );
    }

    #[test]
    fn apply_preserves_non_unicode_path_entries() {
        use std::os::windows::ffi::OsStringExt;

        let non_unicode = OsString::from_wide(&[u16::from(b'X'), 0xD800, u16::from(b'Y')]);
        let current = std::env::join_paths([non_unicode.clone(), OsString::from(r"C:\Windows")])
            .expect("join PATH");
        let mut options = tty::Options::default();
        options.env.insert("PATH", current);

        apply(&mut options, 9);

        let path = options.env.get(PATH_ENV).expect("PATH");
        let entries: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert!(
            entries
                .iter()
                .any(|entry| entry.as_os_str() == non_unicode.as_os_str()),
            "PATH 前置不得改写非 Unicode 条目"
        );
    }

    #[test]
    fn apply_twice_keeps_the_environment_block_stable() {
        let mut options = tty::Options::default();
        apply(&mut options, 4);
        let once = options.env.get(PATH_ENV).map(OsStr::to_os_string);
        let keys = options.env.len();
        apply(&mut options, 4);
        assert_eq!(
            options.env.get(PATH_ENV).map(OsStr::to_os_string),
            once,
            "PATH 不应重复增长"
        );
        assert_eq!(options.env.len(), keys, "重复 apply 不新增键");
        assert!(options.inherited_env_exclusions.is_empty());
    }

    #[test]
    fn windows_path_spelling_is_normalized_before_deduplication() {
        if !cfg!(windows) {
            return;
        }
        let directory = Path::new(r"C:\Tools\slTerminal");
        let base = std::env::join_paths([
            r"C:\a",
            r"C:\TOOLS\SLTERMINAL",
            "c:/tools/slterminal/",
            r"C:\b",
        ])
        .expect("join");
        let moved = prepended_path(directory, Some(base.as_os_str())).expect("应前移");
        let entries: Vec<PathBuf> = std::env::split_paths(&moved).collect();
        assert_eq!(entries.len(), 3, "大小写/分隔符/尾斜杠等值目录只留一份");
        assert!(same_directory(&entries[0], directory));
    }

    #[cfg(windows)]
    #[test]
    fn junction_alias_is_deduped_like_the_real_directory() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real-bin");
        let alias = temp.path().join("alias-bin");
        std::fs::create_dir(&real).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(&real)
            .status()
            .expect("调用 cmd 创建 junction");
        assert!(status.success(), "Windows 必须能创建临时目录 junction");

        assert!(
            same_directory(&real, &alias),
            "junction 别名必须与真实目录判等"
        );
        let base =
            std::env::join_paths([std::path::Path::new(r"C:\Windows"), &alias]).expect("join");
        let moved = prepended_path(&real, Some(base.as_os_str()))
            .expect("junction 项应被移除并前置真实目录");
        let entries: Vec<PathBuf> = std::env::split_paths(&moved).collect();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| same_directory(entry, &real))
                .count(),
            1,
            "junction 与真实目录不得同时留在 PATH"
        );
        assert!(same_directory(&entries[0], &real));
        let _ = std::fs::remove_dir(&alias);
    }

    #[test]
    fn current_exe_wins_over_an_inherited_cli_path() {
        let current = PathBuf::from(r"D:\slTerminal\slterm.exe");
        let inherited = PathBuf::from(r"D:\old-copy\slterm.exe");
        assert_eq!(
            preferred_executable(Some(current.clone()), Some(inherited)),
            Some(current)
        );
        assert_eq!(
            preferred_executable(None, Some(PathBuf::from(r"D:\old-copy\slterm.exe"))),
            Some(PathBuf::from(r"D:\old-copy\slterm.exe"))
        );
        assert_eq!(preferred_executable(None, None), None);
    }
}
