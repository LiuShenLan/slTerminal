//! git 执行体 facade(已裁「子进程统一」)。
//!
//! 旧栈 `src-tauri/src/git/` 是 git2(libgit2 vendored)封装;新世界不移植
//! git2,操作面统一走 git CLI 子进程(上游子进程形态)。本模块提供只读面:
//! 仓库根解析、HEAD 文件字节与 status;单一构造口 [`command`]
//! 保证每命令 `--no-optional-locks`(禁触发 index 锁与后台 gc),argv 不经
//! shell,Windows 挂 CREATE_NO_WINDOW。
//!
//! HEAD 不存在时,`UnbornBranch`(尚无提交)与「文件不在 HEAD tree」统一报
//! [`GitError::NotInHead`],消息含「HEAD 中不存在」;权限/损坏经
//! [`classify_git_failure`] 细分为 [`GitError::AccessDenied`]/
//! [`GitError::Corrupt`]。UI 占位文案归 i18n,不解析具体错误内容。
//! 只读消费面的仓库根短 TTL 缓存见 [`repository_root_cached`]。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use slterm_path::ResolvedPath;

mod facade;
mod repository;
#[cfg(test)]
mod repository_tests;
mod show;
#[cfg(test)]
mod show_tests;
#[cfg(test)]
mod status_tests;

mod system_open;
pub(crate) use system_open::{
    GitShowOpenMaterial, cleanup_expired_system_open, open_snapshot as open_gitshow_snapshot,
};

pub(crate) use facade::GitFacade;
pub(crate) use show::{GitShowContent, GitShowSnapshot};

/// git 执行体错误。消息保持用户可读(经 i18n `{error}` 占位展示)。
#[derive(Debug)]
pub(crate) enum GitError {
    /// git 可执行文件缺失或无法启动。
    Unavailable(String),
    /// 路径不在任何 Git worktree 内。
    NotRepository(String),
    /// HEAD 不存在(尚无提交)或文件不在 HEAD tree 中;消息含「HEAD 中不存在」。
    NotInHead(String),
    /// 权限不足:文件系统拒绝读取仓库/对象(stderr 分类所得)。
    AccessDenied(String),
    /// 仓库/对象损坏:corrupt、bad/loose object、object file 等(stderr 分类所得)。
    Corrupt(String),
    /// 仓库绑定无法证明仍指向创建时的同一仓库。
    BindingUnavailable,
    /// 固定提交中的对象已不可用；不得回退其他版本。
    ObjectUnavailable,
    /// 有界 Git 读取超时或被调用方取消。
    Timeout,
    Cancelled,
    /// stdout 与 stderr 的合并输出超过预算。
    OutputLimit {
        limit: usize,
    },
    /// 其他命令失败(四方法执行复用此臂)。
    Command(String),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BindingUnavailable => formatter.write_str("仓库绑定不可用"),
            Self::ObjectUnavailable => formatter.write_str("固定版本对象不可用"),
            Self::Timeout => formatter.write_str("Git 读取超时"),
            Self::Cancelled => formatter.write_str("Git 读取已取消"),
            Self::OutputLimit { limit } => write!(formatter, "Git 输出超过 {limit} 字节上限"),
            Self::Unavailable(message)
            | Self::NotRepository(message)
            | Self::NotInHead(message)
            | Self::AccessDenied(message)
            | Self::Corrupt(message)
            | Self::Command(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for GitError {}

/// 子进程统一构造口:全局 flag 必须位于子命令之前。
///
/// `pub(crate)`:Explorer 的 git 状态快照复用本构造口
/// (子进程统一,无第二执行体)。
pub(crate) fn command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("--no-optional-locks").arg("-C").arg(cwd);
    // 禁网与凭据提示不变量：git 读取不得弹凭据、不得懒抓取缺失对象、
    // 不得使用任何传输协议；写操作同样不需要网络。
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "file");
    // 测试构建隔离开发机全局 Git 配置：签名、全局 hooks 与行尾转换不得影响夹具。
    #[cfg(test)]
    {
        let config =
            std::env::temp_dir().join(format!("slterm-git-test-config-{}", std::process::id()));
        if !config.exists() {
            // 只需确保空配置文件存在，内容与长度一律不动。
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .open(&config);
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            // 配置经环境注入，不改变 argv 前缀（argv 形状由测试锁定）。
            .env("GIT_CONFIG_COUNT", "3")
            .env("GIT_CONFIG_KEY_0", "commit.gpgsign")
            .env("GIT_CONFIG_VALUE_0", "false")
            .env("GIT_CONFIG_KEY_1", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_1", "")
            .env("GIT_CONFIG_KEY_2", "core.autocrlf")
            .env("GIT_CONFIG_VALUE_2", "false");
    }
    crate::platform::process::hidden_command(&mut command);
    command
}

/// 仓库根解析缓存的 TTL。
const REPOSITORY_ROOT_CACHE_TTL: Duration = Duration::from_millis(500);

/// 仓库根解析缓存容量上限:超出时先清过期,仍超则淘汰最早捕获项。
const REPOSITORY_ROOT_CACHE_CAPACITY: usize = 16;

/// 仓库根缓存条目(键为起始目录)。
struct RootCacheEntry {
    captured: Instant,
    root: PathBuf,
}

/// 路径所在 worktree 的根(`git rev-parse --show-toplevel`)。
///
/// `head_file` 经本函数实时解析工作树；gutter 等连续只读消费面用
/// [`repository_root_cached`]。
pub(crate) fn repository_root(path: &Path) -> Result<PathBuf, GitError> {
    resolve_repository_root(&repository_root_anchor(path))
}

/// 在给定起始目录上执行 `rev-parse`(缓存读取器与实时路径共用)。
fn resolve_repository_root(cwd: &Path) -> Result<PathBuf, GitError> {
    let mut rev_parse = repository::repository_command(cwd);
    rev_parse.args(["rev-parse", "--show-toplevel"]);
    let output = repository::run_repository(rev_parse)?;
    classify_repository_root_output(cwd, output)
}

fn classify_repository_root_output(
    cwd: &Path,
    output: crate::platform::process_output::ProcessOutput,
) -> Result<PathBuf, GitError> {
    let root = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || root.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(error) = classify_git_failure(&stderr) {
            return Err(error);
        }
        return Err(GitError::NotRepository(format!(
            "不在 Git 仓库内: {}",
            cwd.display()
        )));
    }
    Ok(PathBuf::from(root))
}

/// 仓库根解析的起始目录:目录路径原样,文件路径取父目录。
fn repository_root_anchor(path: &Path) -> PathBuf {
    if path.is_dir() {
        return path.to_path_buf();
    }
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// 仓库根解析的只读短 TTL 缓存。
///
/// 键 = 起始目录(见 [`repository_root_anchor`]);上限 16 条,过期与超限
/// 都清理。解析失败不写缓存,避免把一次瞬时失败固化成 TTL 内的错误答案。
pub(crate) fn repository_root_cached(path: &Path) -> Result<PathBuf, GitError> {
    repository_root_cached_with(path, Instant::now(), resolve_repository_root)
}

fn repository_root_cached_with<R>(path: &Path, now: Instant, reader: R) -> Result<PathBuf, GitError>
where
    R: FnOnce(&Path) -> Result<PathBuf, GitError>,
{
    let anchor = repository_root_anchor(path);
    let mut cache = repository_root_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = cache.get(&anchor)
        && now.saturating_duration_since(entry.captured) < REPOSITORY_ROOT_CACHE_TTL
    {
        return Ok(entry.root.clone());
    }
    let root = reader(&anchor)?;
    store_repository_root(
        &mut cache,
        anchor,
        RootCacheEntry {
            captured: now,
            root: root.clone(),
        },
    );
    Ok(root)
}

fn repository_root_cache() -> &'static Mutex<HashMap<PathBuf, RootCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, RootCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 写入前清理过期条目;仍超上限时移除最早捕获的一条。
fn store_repository_root(
    cache: &mut HashMap<PathBuf, RootCacheEntry>,
    anchor: PathBuf,
    entry: RootCacheEntry,
) {
    cache.retain(|_, cached| {
        entry.captured.saturating_duration_since(cached.captured) < REPOSITORY_ROOT_CACHE_TTL
    });
    while cache.len() >= REPOSITORY_ROOT_CACHE_CAPACITY {
        let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, cached)| cached.captured)
            .map(|(anchor, _)| anchor.clone())
        else {
            break;
        };
        cache.remove(&oldest);
    }
    cache.insert(anchor, entry);
}

/// 读取文件在工作树当前 HEAD 中的字节(上限 `limit`,溢出置 truncated)。
///
/// 只读数据面:不做写回,不碰 index。`limit + 1` 探到溢出后截断并终止
/// 子进程,避免把超大 blob 全量读进内存。对象存在性先用 `cat-file -e`
/// 预检:失败按 stderr 分类,权限/损坏不再误报「文件不在 HEAD」。
pub(crate) fn head_file(path: &Path, limit: usize) -> Result<(Vec<u8>, bool), GitError> {
    head_file_with_root(path, limit, repository_root)
}

fn head_file_with_root(
    path: &Path,
    limit: usize,
    resolve_root: impl FnOnce(&Path) -> Result<PathBuf, GitError>,
) -> Result<(Vec<u8>, bool), GitError> {
    let root = resolve_root(path)?;
    let relative = relative_to_root(&root, path)?;
    // HEAD 存在性是独立判定:unborn 仓与「文件不在 HEAD tree」在 UI 上
    // 同属占位文案,但前者连 show 的输入都没有。
    verify_head(&root)?;
    let spec = format!("HEAD:{relative}");
    // 预检只判对象存在性;识别不出原因时仍归「不在 HEAD」默认臂。
    let mut precheck = repository::repository_command(&root);
    precheck.args(["cat-file", "-e", &spec]);
    let precheck = repository::run_repository(precheck)?;
    if !precheck.status.success() {
        let stderr = String::from_utf8_lossy(&precheck.stderr);
        return Err(classify_git_failure(&stderr)
            .unwrap_or_else(|| GitError::NotInHead(format!("文件在 HEAD 中不存在: {relative}"))));
    }
    // 有界前缀读取：超限即终止子进程并返回前 limit 字节，blob 再大也不以
    // OutputLimit 失败，也不把完整对象读入内存。
    let mut show = repository::repository_command(&root);
    show.args(["show", &spec]);
    let output = repository::run_repository_prefix(show, limit)?;
    if output.stdout_truncated {
        return Ok((output.stdout, true));
    }
    if !output.status.is_some_and(|status| status.success()) {
        // 预检通过后 show 仍失败(如读取中途对象损坏):同一分类臂收口。
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(classify_git_failure(&stderr)
            .unwrap_or_else(|| GitError::NotInHead(format!("文件在 HEAD 中不存在: {relative}"))));
    }
    Ok((output.stdout, false))
}

/// HEAD 可解析性(尚无提交 = `UnbornBranch` 的 CLI 等价物)。
fn verify_head(root: &Path) -> Result<(), GitError> {
    let mut command = repository::repository_command(root);
    command.args(["rev-parse", "--verify", "--quiet", "HEAD"]);
    let output = repository::run_repository(command)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(GitError::NotInHead(
            "HEAD 中不存在：尚无提交记录".to_owned(),
        ))
    }
}

/// `git status --porcelain=v2 --branch -z` 解析结果；porcelain 解析只在本模块实现。
#[derive(Clone, Debug, Default)]
pub(crate) struct StatusSnapshot {
    pub branch: String,
    pub head: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub revision: [u8; 32],
    /// 应用层真实读取时绑定的 RepoRoot；纯解析输入没有路径事实。
    pub worktree_root: Option<ResolvedPath>,
    pub entries: Vec<StatusEntry>,
}

#[derive(Clone, Debug)]
pub(crate) struct StatusEntry {
    /// Git 原始路径身份(`/` 分隔,相对仓库根)。
    pub path: String,
    /// rename 的源路径(porcelain v2 `2` 记录后随 NUL 记录)。
    pub original: Option<String>,
    pub index: char,
    pub worktree: char,
    pub conflict: bool,
    pub ignored: bool,
}

impl StatusEntry {
    pub(crate) fn staged(&self) -> bool {
        !matches!(self.index, '.' | '?')
    }

    pub(crate) fn unstaged(&self) -> bool {
        self.worktree != '.'
    }
}

/// 读取索引中某路径的字节内容；用于未暂存 rename 的镜像确认。
pub(crate) fn index_bytes(root: &Path, repo_relative: &str) -> Result<Vec<u8>, GitError> {
    let mut command = repository::repository_command(root);
    command.arg("show").arg(format!(":{repo_relative}"));
    let output = repository::run_repository(command)?;
    if !output.status.success() {
        return Err(command_failure(root, "show", &output.stderr));
    }
    Ok(output.stdout)
}

/// 取消单路径暂存（索引回退到 HEAD）；只用于 staged added 删除的前置步骤。
///
/// 写操作只由 Commit 删除在后台调用，执行前必须由应用层完成状态与授权重检。
pub(crate) fn unstage_path(root: &Path, repo_relative: &str) -> Result<(), GitError> {
    let mut command = repository::repository_command(root);
    command.args(["reset", "--quiet", "--"]).arg(repo_relative);
    let output = repository::run_repository(command)?;
    if !output.status.success() {
        return Err(command_failure(root, "reset", &output.stderr));
    }
    Ok(())
}

/// 从当前索引恢复工作区路径；不重置索引，不切换 HEAD。
///
/// 写操作只由 Commit 回滚在后台调用，执行前必须由应用层完成状态与授权重检。
pub(crate) fn restore_from_index(root: &Path, paths: &[&str]) -> Result<(), GitError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut command = repository::repository_command(root);
    command.arg("checkout").arg("--");
    command.args(paths);
    let output = repository::run_repository(command)?;
    if !output.status.success() {
        return Err(command_failure(root, "checkout", &output.stderr));
    }
    Ok(())
}

/// 采集仓库状态快照;每条命令都带 `--no-optional-locks`。
///
/// `--untracked-files=all`:未跟踪目录展开为单文件条目,单文件状态可从
/// 共享快照直接派生(不再为路径单独 spawn 一次 status)。
pub(crate) fn status(root: &Path) -> Result<StatusSnapshot, GitError> {
    let mut command = repository::repository_command(root);
    command.args([
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
    ]);
    let output = repository::run_repository(command)?;
    if !output.status.success() {
        return Err(command_failure(root, "status", &output.stderr));
    }
    let raw = String::from_utf8(output.stdout)
        .map_err(|_| GitError::Command("status 输出不是有效 UTF-8".to_owned()))?;
    parse_status(&raw).map_err(|code| GitError::Command(format!("status 解析失败: {code}")))
}

/// porcelain v2 `--branch -z` 解析(纯函数;截断/坏记录整体拒绝)。
pub(crate) fn parse_status(output: &str) -> Result<StatusSnapshot, &'static str> {
    if !output.ends_with('\0') {
        return Err("git_invalid_status");
    }
    let mut result = StatusSnapshot::default();
    let mut records = output.split_terminator('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            if let Some(value) = header.strip_prefix("branch.head ") {
                result.branch = value.into();
            } else if let Some(value) = header.strip_prefix("branch.oid ") {
                result.head = value.into();
            } else if let Some(value) = header.strip_prefix("branch.upstream ") {
                result.upstream = Some(value.into());
            } else if let Some(value) = header.strip_prefix("branch.ab ") {
                let (ahead, behind) = value.split_once(' ').ok_or("git_invalid_status")?;
                result.ahead = ahead
                    .strip_prefix('+')
                    .ok_or("git_invalid_status")?
                    .parse()
                    .map_err(|_| "git_invalid_status")?;
                result.behind = behind
                    .strip_prefix('-')
                    .ok_or("git_invalid_status")?
                    .parse()
                    .map_err(|_| "git_invalid_status")?;
            }
            continue;
        }
        if let Some(path) = record.strip_prefix("! ") {
            if path.is_empty() {
                return Err("git_invalid_status");
            }
            result.entries.push(StatusEntry {
                path: path.into(),
                original: None,
                index: '!',
                worktree: '!',
                conflict: false,
                ignored: true,
            });
            continue;
        }
        let kind = record
            .as_bytes()
            .first()
            .copied()
            .ok_or("git_invalid_status")?;
        let entry = if kind == b'?' {
            StatusEntry {
                path: record
                    .strip_prefix("? ")
                    .ok_or("git_invalid_status")?
                    .into(),
                original: None,
                index: '?',
                worktree: '?',
                conflict: false,
                ignored: false,
            }
        } else {
            let count = match kind {
                b'1' => 9,
                b'2' => 10,
                b'u' => 11,
                _ => return Err("git_invalid_status"),
            };
            let fields: Vec<_> = record.splitn(count, ' ').collect();
            if fields.len() != count || fields[1].len() != 2 || !fields[1].is_ascii() {
                return Err("git_invalid_status");
            }
            let xy = fields[1].as_bytes();
            StatusEntry {
                path: fields[count - 1].into(),
                original: if kind == b'2' {
                    Some(records.next().ok_or("git_invalid_status")?.into())
                } else {
                    None
                },
                index: xy[0] as char,
                worktree: xy[1] as char,
                conflict: kind == b'u',
                ignored: false,
            }
        };
        if entry.path.is_empty() || entry.original.as_ref().is_some_and(|path| path.is_empty()) {
            return Err("git_invalid_status");
        }
        result.entries.push(entry);
    }
    if result.branch.is_empty() || result.head.is_empty() {
        return Err("git_invalid_status");
    }
    result.revision = Sha256::digest(output.as_bytes()).into();
    Ok(result)
}

/// 纯函数:git stderr → 细分错误类别;识别不出返回 `None`。
///
/// 大小写不敏感。权限标记优先于损坏标记(同一 stderr 两者都出现时,权限
/// 是根因);`None` 由调用方走默认臂——`head_file` 归 `NotInHead`。
pub(crate) fn classify_git_failure(stderr: &str) -> Option<GitError> {
    let lowered = stderr.to_ascii_lowercase();
    let reason = stderr.lines().next().unwrap_or("").trim();
    let permission_markers = [
        "permission denied",
        "access is denied",
        "operation not permitted",
        "read-only file system",
    ];
    if permission_markers
        .iter()
        .any(|marker| lowered.contains(marker))
    {
        return Some(GitError::AccessDenied(format!("git 访问被拒绝: {reason}")));
    }
    let corrupt_markers = [
        "corrupt",
        "bad object",
        "loose object",
        "object file",
        "unable to read",
        "invalid object",
        "missing object",
        "broken object",
    ];
    if corrupt_markers
        .iter()
        .any(|marker| lowered.contains(marker))
    {
        return Some(GitError::Corrupt(format!("git 对象/仓库损坏: {reason}")));
    }
    None
}

/// 命令失败的统一错误:stderr 首行进消息,便于 i18n `{error}` 展示。
fn command_failure(root: &Path, operation: &str, stderr: &[u8]) -> GitError {
    let text = String::from_utf8_lossy(stderr);
    let reason = text.lines().next().unwrap_or("unknown error");
    if text.contains("not a git repository") {
        GitError::NotRepository(format!("不在 Git 仓库内: {}", root.display()))
    } else {
        GitError::Command(format!("git {operation} 失败: {reason}"))
    }
}

/// 绝对路径 → 仓库根相对路径(`/` 分隔,git tree 路径形态)。
fn relative_to_root(root: &Path, path: &Path) -> Result<String, GitError> {
    let relative = match path.strip_prefix(root) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => {
            // 8.3 短名/长名或大小写差异:规范化后再比一次(旧 git2 资产同因)。
            let root = std::fs::canonicalize(root).map_err(|error| {
                GitError::Command(format!("无法规范化仓库根 {}: {error}", root.display()))
            })?;
            let path = std::fs::canonicalize(path)
                .map_err(|error| GitError::Command(format!("无法规范化路径: {error}")))?;
            path.strip_prefix(&root)
                .map_err(|_| GitError::NotInHead(format!("文件不在仓库根内: {}", path.display())))?
                .to_path_buf()
        }
    };
    if relative.as_os_str().is_empty() {
        return Err(GitError::NotInHead(
            "文件在 HEAD 中不存在: 路径为空".to_owned(),
        ));
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod git_tests {
    use super::*;
    use std::cell::Cell;
    use std::path::Path;

    /// 命令形态守卫:每条 git 都带 `--no-optional-locks`(边界条 7 不可谈判)。
    #[test]
    fn every_command_disables_optional_locks() {
        let command = command(Path::new("D:/repo"));
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            ["--no-optional-locks", "-C", "D:/repo"],
            "全局 flag 必须先于子命令"
        );
    }

    /// 仓库根解析:子目录路径上溯到 worktree 根。
    #[test]
    fn repository_root_resolves_the_worktree_top() {
        let repository = test_repository();
        let nested = repository.path().join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let root = repository_root(&nested).expect("子目录必须解析出仓库根");
        assert_eq!(
            canonical(&root),
            canonical(repository.path()),
            "必须上溯到 worktree 根"
        );
    }

    /// 仓库根缓存(注入时钟):同一起始目录 TTL 内只解析一次。
    #[test]
    fn repository_root_cache_shares_reads_within_ttl_and_refreshes_after() {
        let file = Path::new("D:/slterm-test/root-cache/nested/file.txt");
        let start = Instant::now();
        let calls = Cell::new(0u32);
        let read = |anchor: &Path| {
            calls.set(calls.get() + 1);
            Ok(anchor.join("..").join("root"))
        };

        let first = repository_root_cached_with(file, start, read).expect("首次解析");
        let second = repository_root_cached_with(file, start + Duration::from_millis(400), read)
            .expect("TTL 内");
        assert_eq!(calls.get(), 1, "TTL 内必须共享一次 rev-parse");
        assert_eq!(first, second);

        let third = repository_root_cached_with(file, start + Duration::from_millis(600), read)
            .expect("过期");
        assert_eq!(calls.get(), 2, "过期后必须重新解析");
        assert_eq!(third, first);
    }

    /// 解析失败不写缓存:下一次读取必须能重新尝试并成功。
    #[test]
    fn repository_root_failure_is_not_cached() {
        let file = Path::new("D:/slterm-test/root-failure/file.txt");
        let start = Instant::now();
        let calls = Cell::new(0u32);
        let failing = |_: &Path| {
            calls.set(calls.get() + 1);
            Err(GitError::NotRepository("不在仓库内".to_owned()))
        };
        assert!(
            repository_root_cached_with(file, start, failing).is_err(),
            "首次解析失败"
        );
        let succeeding = |_: &Path| {
            calls.set(calls.get() + 1);
            Ok(PathBuf::from("D:/slterm-test/resolved-root"))
        };
        let root = repository_root_cached_with(file, start, succeeding).expect("失败不得固化");
        assert_eq!(root, PathBuf::from("D:/slterm-test/resolved-root"));
        assert_eq!(calls.get(), 2, "失败后必须重新解析");
    }

    /// 超限清理:先清过期条目,仍满则淘汰最早捕获项。
    #[test]
    fn repository_root_cache_prunes_expired_and_caps_entries() {
        let start = Instant::now();
        let mut expired = HashMap::new();
        expired.insert(
            PathBuf::from("D:/slterm-test/root-cap/stale"),
            RootCacheEntry {
                captured: start,
                root: PathBuf::from("D:/root"),
            },
        );
        store_repository_root(
            &mut expired,
            PathBuf::from("D:/slterm-test/root-cap/fresh"),
            RootCacheEntry {
                captured: start + REPOSITORY_ROOT_CACHE_TTL,
                root: PathBuf::from("D:/root"),
            },
        );
        assert_eq!(expired.len(), 1, "过期条目必须清理");
        assert!(expired.contains_key(Path::new("D:/slterm-test/root-cap/fresh")));

        let mut full = HashMap::new();
        for index in 0..REPOSITORY_ROOT_CACHE_CAPACITY {
            full.insert(
                PathBuf::from(format!("D:/slterm-test/root-cap/{index:02}")),
                RootCacheEntry {
                    captured: start + Duration::from_millis(index as u64),
                    root: PathBuf::from("D:/root"),
                },
            );
        }
        store_repository_root(
            &mut full,
            PathBuf::from("D:/slterm-test/root-cap/new"),
            RootCacheEntry {
                captured: start + Duration::from_millis(REPOSITORY_ROOT_CACHE_CAPACITY as u64),
                root: PathBuf::from("D:/root"),
            },
        );
        assert_eq!(full.len(), REPOSITORY_ROOT_CACHE_CAPACITY, "容量上限");
        assert!(
            !full.contains_key(Path::new("D:/slterm-test/root-cap/00")),
            "最早捕获项必须被淘汰"
        );
        assert!(full.contains_key(Path::new("D:/slterm-test/root-cap/new")));
    }

    /// 共享 status 必须展开未跟踪目录:快照含目录内单文件条目。
    #[test]
    fn status_snapshot_expands_untracked_directories_to_files() {
        let repository = test_repository();
        let root = repository.path();
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/one.txt"), b"one\n").unwrap();
        std::fs::write(root.join("nested/two.txt"), b"two\n").unwrap();

        let snapshot = status(root).unwrap();
        assert!(
            snapshot
                .entries
                .iter()
                .any(|entry| entry.path == "nested/one.txt" && entry.index == '?'),
            "目录内文件必须单列: {:?}",
            snapshot.entries
        );
        assert!(
            !snapshot.entries.iter().any(|entry| entry.path == "nested/"),
            "不得折叠为目录条目"
        );
    }

    /// 所有 git 子进程统一禁网：不等待凭据提示、不懒抓取缺失对象、
    /// 不允许任何传输协议。
    #[test]
    fn every_git_command_disables_prompts_lazy_fetch_and_network() {
        let command = command(Path::new("."));
        let environment: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for expected in [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", "file"),
        ] {
            assert!(
                environment.contains(&(expected.0.to_owned(), Some(expected.1.to_owned()))),
                "git 子进程必须设置 {}: {environment:?}",
                expected.0
            );
        }
        // 测试构建不得读取开发机的全局/系统 Git 配置与 hooks。
        assert!(
            environment.contains(&("GIT_CONFIG_NOSYSTEM".to_owned(), Some("1".to_owned()))),
            "测试 Git 必须隔离系统配置: {environment:?}"
        );
        let expected_global =
            std::env::temp_dir().join(format!("slterm-git-test-config-{}", std::process::id()));
        assert!(
            environment.iter().any(|(key, value)| {
                key == "GIT_CONFIG_GLOBAL"
                    && value.as_deref() == Some(expected_global.to_string_lossy().as_ref())
            }),
            "测试 Git 必须使用进程专属空全局配置: {environment:?}"
        );
    }

    /// HEAD 字节 ≠ 工作区字节:gitshow 数据面读的是已提交内容。
    #[test]
    fn head_file_returns_the_committed_blob_not_the_worktree_copy() {
        let repository = test_repository();
        let path = repository.path().join("tracked.txt");
        std::fs::write(&path, "worktree edit\n").unwrap();
        let (bytes, truncated) = head_file(&path, 1024 * 1024).expect("已提交文件必须可读");
        assert_eq!(bytes, b"tracked\n");
        assert!(!truncated);
    }

    /// 上限截断:只读前 limit 字节并置 truncated。
    #[test]
    fn head_file_bounds_reads_and_reports_truncation() {
        let repository = test_repository();
        let path = repository.path().join("tracked.txt");
        let (bytes, truncated) = head_file(&path, 4).expect("HEAD 读取");
        assert_eq!(bytes, b"trac");
        assert!(truncated);
    }

    /// UnbornBranch:尚无提交 → 错误消息含「HEAD 中不存在」。
    #[test]
    fn unborn_repository_reports_head_missing() {
        let directory = tempfile::tempdir().unwrap();
        assert!(
            git(directory.path(), ["init", "--initial-branch=main"])
                .status
                .success()
        );
        std::fs::write(directory.path().join("new.txt"), "new\n").unwrap();
        let error = head_file(&directory.path().join("new.txt"), 1024).expect_err("尚无提交");
        assert!(matches!(error, GitError::NotInHead(_)));
        assert!(
            error.to_string().contains("HEAD 中不存在"),
            "UI 占位契约: {}",
            error
        );
    }

    /// 文件在 HEAD tree 中不存在 → 同一错误契约(消息含相对路径)。
    #[test]
    fn files_absent_from_head_report_the_same_contract() {
        let repository = test_repository();
        let path = repository.path().join("untracked.txt");
        std::fs::write(&path, "untracked\n").unwrap();
        let error = head_file(&path, 1024).expect_err("未跟踪文件不在 HEAD");
        assert!(matches!(error, GitError::NotInHead(_)));
        let message = error.to_string();
        assert!(message.contains("HEAD 中不存在"), "{message}");
        assert!(message.contains("untracked.txt"), "{message}");
    }

    /// 超过 limit + 1MiB 的 blob 仍返回前 limit 字节与 truncated，不得报 OutputLimit。
    #[test]
    fn head_file_truncates_blobs_larger_than_repository_output_limit() {
        let repository = test_repository();
        let big = vec![b'a'; 1024 * 1024 + 128];
        std::fs::write(repository.path().join("big.txt"), &big).unwrap();
        assert!(git(repository.path(), ["add", "big.txt"]).status.success());
        let commit = git(
            repository.path(),
            [
                "-c",
                "user.name=slTerminal Test",
                "-c",
                "user.email=slterm@example.invalid",
                "commit",
                "-m",
                "big",
            ],
        );
        assert!(commit.status.success());
        let (bytes, truncated) =
            head_file(&repository.path().join("big.txt"), 4).expect("大 blob 必须截断成功");
        assert_eq!(bytes, b"aaaa");
        assert!(truncated);
    }

    #[test]
    fn repository_root_failure_is_classified_by_stderr() {
        let failed_status = || {
            if cfg!(windows) {
                Command::new("cmd")
                    .args(["/d", "/c", "exit 1"])
                    .status()
                    .expect("cmd exit status")
            } else {
                Command::new("sh")
                    .args(["-c", "exit 1"])
                    .status()
                    .expect("sh exit status")
            }
        };
        let cwd = Path::new("D:/repo");
        let output =
            |stdout: &[u8], stderr: &[u8]| crate::platform::process_output::ProcessOutput {
                status: failed_status(),
                stdout: stdout.to_vec(),
                stderr: stderr.to_vec(),
            };
        assert!(matches!(
            classify_repository_root_output(
                cwd,
                output(b"", b"fatal: cannot open '.git': Permission denied"),
            ),
            Err(GitError::AccessDenied(_))
        ));
        assert!(matches!(
            classify_repository_root_output(
                cwd,
                output(b"", b"fatal: loose object abcd is corrupt"),
            ),
            Err(GitError::Corrupt(_))
        ));
        assert!(matches!(
            classify_repository_root_output(cwd, output(b"", b"fatal: not a git repository"),),
            Err(GitError::NotRepository(_))
        ));
    }

    #[test]
    fn head_file_propagates_repository_root_classification() {
        for error in [
            GitError::AccessDenied("denied".to_owned()),
            GitError::Corrupt("corrupt".to_owned()),
            GitError::Timeout,
            GitError::OutputLimit { limit: 4 },
        ] {
            let expected = match error {
                GitError::AccessDenied(_) => "access",
                GitError::Corrupt(_) => "corrupt",
                GitError::Timeout => "timeout",
                GitError::OutputLimit { .. } => "limit",
                _ => unreachable!(),
            };
            let result = head_file_with_root(Path::new("D:/repo/file.txt"), 4, |_| Err(error));
            let actual = result.expect_err("根解析失败必须原样传播");
            let matched = matches!(
                (expected, &actual),
                ("access", GitError::AccessDenied(_))
                    | ("corrupt", GitError::Corrupt(_))
                    | ("timeout", GitError::Timeout)
                    | ("limit", GitError::OutputLimit { .. })
            );
            assert!(matched, "错误分类必须原样传播: {actual:?}");
        }
    }

    #[test]
    fn repository_subprocess_budget_enforces_timeout_limit_and_cancellation() {
        let ping = || {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", "ping -n 20 127.0.0.1 >nul"]);
            command
        };
        assert!(matches!(
            repository::run_bounded_command(ping(), Duration::from_millis(50), 1024, &|| false),
            Err(GitError::Timeout)
        ));
        let mut large = Command::new("cmd.exe");
        large.args(["/d", "/c", "echo too-long-output"]);
        assert!(matches!(
            repository::run_bounded_command(large, Duration::from_secs(2), 2, &|| false),
            Err(GitError::OutputLimit { limit: 2 })
        ));
        let checks = Cell::new(0);
        assert!(matches!(
            repository::run_bounded_command(ping(), Duration::from_secs(5), 1024, &|| {
                checks.set(checks.get() + 1);
                checks.get() > 1
            }),
            Err(GitError::Cancelled)
        ));
    }

    /// 非仓库路径:NotRepository(不 panic、不误报 HEAD)。
    #[test]
    fn paths_outside_a_worktree_are_not_repositories() {
        let directory = tempfile::tempdir().unwrap();
        let ghost = directory.path().join("ghost").join("file.txt");
        let error = repository_root(&ghost).expect_err("非仓库目录");
        assert!(matches!(error, GitError::NotRepository(_)));
    }

    /// porcelain v2:rename 身份、部分暂存与中文/换行文件名都按 NUL 记录原样保留。
    #[test]
    fn status_parser_preserves_rename_identity_and_partial_staging() {
        let status = parse_status(
            "# branch.oid abc\0# branch.head main\0# branch.ab +2 -1\0\
             2 RM N... 100644 100644 100644 abc def R100 新 name\n.txt\0old name.txt\0? -new.txt\0",
        )
        .expect("合法 porcelain v2");
        assert_eq!(status.branch, "main");
        assert_eq!(status.ahead, 2);
        assert_eq!(status.behind, 1);
        assert_eq!(status.entries.len(), 2);
        let renamed = &status.entries[0];
        assert_eq!(renamed.path, "新 name\n.txt");
        assert_eq!(renamed.original.as_deref(), Some("old name.txt"));
        assert!(renamed.staged() && renamed.unstaged());
        assert_eq!(status.entries[1].path, "-new.txt");
    }

    /// 截断/坏记录必须整体拒绝,不能产出半份状态。
    #[test]
    fn status_parser_rejects_truncated_or_malformed_output() {
        assert!(parse_status("# branch.oid abc\0# branch.head main").is_err());
        assert!(parse_status("? file\0").is_err(), "缺分支头");
        assert!(parse_status("# branch.oid abc\0# branch.head main\0? \0").is_err());
    }

    /// stderr 分类:权限/损坏各自归位;普通失败与空 stderr 返回 None。
    #[test]
    fn git_failure_classification_separates_permission_corruption_and_unknown() {
        let permission =
            classify_git_failure("fatal: cannot open '.git/objects/ab/cd': Permission denied")
                .expect("权限失败必须分类");
        assert!(
            matches!(permission, GitError::AccessDenied(_)),
            "{permission:?}"
        );
        assert!(permission.to_string().contains("Permission denied"));

        let windows = classify_git_failure("error: Access is denied.").expect("Windows 权限拒绝");
        assert!(matches!(windows, GitError::AccessDenied(_)), "{windows:?}");

        for stderr in [
            "fatal: loose object 5d9f is corrupt",
            "fatal: bad object HEAD",
            "error: object file .git/objects/ab/cd is empty",
            "fatal: unable to read tree 1234",
        ] {
            let corrupt = classify_git_failure(stderr).expect(stderr);
            assert!(
                matches!(corrupt, GitError::Corrupt(_)),
                "{stderr}: {corrupt:?}"
            );
        }

        assert!(
            classify_git_failure("fatal: path 'missing.txt' exists on disk, but not in 'HEAD'")
                .is_none(),
            "普通失败交给调用方默认臂"
        );
        assert!(classify_git_failure("").is_none(), "空 stderr 不得误分类");
    }

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    fn test_repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("create repository directory");
        assert!(
            git(directory.path(), ["init", "--initial-branch=main"])
                .status
                .success()
        );
        // 字节级回滚断言依赖仓库自身配置:全局 autocrlf 不得改写检出字节。
        assert!(
            git(directory.path(), ["config", "core.autocrlf", "false"])
                .status
                .success()
        );
        std::fs::write(directory.path().join("tracked.txt"), "tracked\n").expect("write tracked");
        assert!(
            git(directory.path(), ["add", "tracked.txt"])
                .status
                .success()
        );
        let commit = git(
            directory.path(),
            [
                "-c",
                "user.name=slTerminal Test",
                "-c",
                "user.email=slterm@example.invalid",
                "commit",
                "-m",
                "initial",
            ],
        );
        assert!(
            commit.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&commit.stderr)
        );
        directory
    }

    fn git<const N: usize>(cwd: &Path, args: [&str; N]) -> std::process::Output {
        // 复用生产构造口:测试构建同时隔离用户/系统全局 Git 配置与 hooks。
        let mut command = super::command(cwd);
        command.args(["-c", "core.autocrlf=false"]).args(args);
        command.output().expect("run git")
    }
}
