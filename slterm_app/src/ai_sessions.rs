//! 发现本机的 AI CLI 历史会话(claude / codex),给命令面板的「恢复 AI
//! 会话」列表供数据。
//!
//! # 为什么只读文件头部
//!
//! 会话 jsonl 动辄几十 MB,整读会把面板打开卡成秒级。而标题几乎总在最前:
//! claude 压缩过的会话第一行就是 `{"type":"summary",...}`,新会话则是首条
//! user 消息;codex 的 rollout 第一行是 session_meta(带 cwd)。所以这里每个
//! 文件最多读 [`HEAD_BYTES`],而且只为真正要显示的前 N 条读。
//!
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use slterm_path::CanonicalPath;

use crate::ai_agents::{AgentKind, HistoryAdapter};
use crate::i18n::{Message, UiLanguage};

/// 每个会话文件最多读多少字节找标题。
pub const HEAD_BYTES: usize = 64 * 1024;
/// 会话标题的数据层上限；这不是 UI 的视觉截断阈值。
/// 列表会按标题真实可用宽度做 ellipsis,正常会话名不会在数据层提前丢失。
pub const TITLE_STORAGE_CHARS: usize = 512;
/// 全局历史扫描上限；超过上限显示截断提示，不提供分页。
pub(crate) const HISTORY_SCAN_LIMIT: usize = 500;

/// 一次历史扫描的结论：保留截断事实，视图不得把它伪装成完整列表。
#[derive(Debug, Clone, Default)]
pub(crate) struct HistoryScan {
    pub(crate) sessions: Vec<AiSession>,
    pub(crate) truncated: bool,
    /// 主目录不可用等扫描失败事实；无 CLI 目录不是失败。
    pub(crate) failed: bool,
}

#[derive(Debug, Clone)]
pub struct AiSession {
    pub source: AgentKind,
    /// resume 用的会话 id(claude:jsonl 文件名主干;codex:rollout 文件名末尾
    /// 的 uuid)。
    pub id: String,
    /// 列表主行。扫描阶段为空,[`scan`] 只为最终显示的那批读文件补齐。
    pub title: String,
    /// 副信息:claude 是项目目录(编码过);codex 是会话的 cwd。
    pub project: String,
    /// 会话记录的 cwd；缺失或非绝对路径时为 None，历史归属不得猜测。
    pub cwd: Option<CanonicalPath>,
    /// 分组根：cwd 最近的 `.git` 目录祖先；探测不到时等于 cwd。
    pub group_root: Option<CanonicalPath>,
    pub modified: SystemTime,
    path: PathBuf,
}

impl AiSession {
    /// 在终端里敲下去就能恢复这个会话的命令行。
    pub fn resume_command(&self) -> Option<String> {
        self.source.resume_command(&self.id)
    }

    /// 来源文件路径；删除隔离只消费扫描到的真实记录，不按标题猜测。
    pub(crate) fn source_path(&self) -> &Path {
        &self.path
    }

    /// 从这条历史会话创建独立分叉,不改变原会话。
    pub fn fork_command(&self) -> Option<String> {
        self.source.fork_command(&self.id)
    }

    /// hint 里的位置词。codex 有真实 cwd,取末段目录名;claude 只有编码过的
    /// 项目目录名(`D--temp-build-slTerminal`,分隔符和 `_` 都压成了 `-`,
    /// 不可逆),取最后一个 `-` 后的尾段——不完整但足够认出「是哪个项目」。
    pub fn place_label(&self) -> String {
        match self.source {
            AgentKind::Codex => Path::new(&self.project)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            AgentKind::Claude => self.project.rsplit('-').next().unwrap_or("").to_owned(),
            _ => Path::new(&self.project)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.project.clone()),
        }
    }

    fn fill_details(&mut self) {
        // claude 的项目目录就是 jsonl 的父目录名。
        if self.source == AgentKind::Claude && self.project.is_empty() {
            self.project = self
                .path
                .parent()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        let Ok(head) = read_head(&self.path, HEAD_BYTES) else {
            return;
        };
        match self.source {
            AgentKind::Claude => {
                if let Some(title) = claude_title(&head) {
                    self.title = title;
                }
                self.cwd = claude_cwd(&head);
            }
            AgentKind::Codex => {
                let (title, cwd) = codex_details(&head);
                if let Some(title) = title {
                    self.title = title;
                }
                if let Some(cwd) = cwd {
                    self.cwd = CanonicalPath::new(&cwd).ok();
                    self.project = cwd;
                }
            }
            _ => {}
        }
    }
}

/// 扫描 CLI 原生档案。
pub fn scan(limit: usize) -> HistoryScan {
    let Some(home) = crate::platform::dirs::home_dir() else {
        return HistoryScan {
            failed: true,
            ..HistoryScan::default()
        };
    };
    scan_at(&home, limit)
}

/// 历史适配器穷尽分派：新增适配器必须在这里接入扫描器。
pub(crate) fn history_adapters() -> Vec<HistoryAdapter> {
    AgentKind::ALL
        .into_iter()
        .filter_map(|kind| kind.catalog().history_adapter)
        .collect()
}

#[cfg(test)]
const fn adapter_kind(adapter: HistoryAdapter) -> AgentKind {
    match adapter {
        HistoryAdapter::Claude => AgentKind::Claude,
        HistoryAdapter::Codex => AgentKind::Codex,
    }
}

fn scan_adapter(home: &Path, adapter: HistoryAdapter) -> (Vec<AiSession>, bool) {
    match adapter {
        HistoryAdapter::Claude => scan_claude(home),
        HistoryAdapter::Codex => scan_codex(home),
    }
}

pub(crate) fn scan_at(home: &Path, limit: usize) -> HistoryScan {
    let mut all = Vec::new();
    let mut failed = false;
    for adapter in history_adapters() {
        let (mut sessions, adapter_failed) = scan_adapter(home, adapter);
        failed |= adapter_failed;
        all.append(&mut sessions);
    }
    all.sort_by_key(|session| std::cmp::Reverse(session.modified));
    let truncated = all.len() > limit;
    all.truncate(limit);
    for session in &mut all {
        session.fill_details();
    }
    let mut group_roots = std::collections::BTreeMap::new();
    for session in &mut all {
        let Some(cwd) = &session.cwd else {
            continue;
        };
        let key = slterm_path::lexical_key(cwd.as_path());
        let root = group_roots
            .entry(key)
            .or_insert_with(|| nearest_repo_root(cwd))
            .clone();
        session.group_root = Some(root);
    }
    HistoryScan {
        sessions: all,
        truncated,
        failed,
    }
}

/// 后台沿词法祖先探测最近的 `.git` 目录；不 spawn git，不访问网络。
pub(crate) fn nearest_repo_root(cwd: &CanonicalPath) -> CanonicalPath {
    for ancestor in cwd.as_path().ancestors() {
        if ancestor.join(".git").is_dir()
            && let Ok(root) = CanonicalPath::new(ancestor.to_path_buf())
        {
            return root;
        }
    }
    cwd.clone()
}

/// 相对时间档位；文案由视图按当前语言经 typed i18n 生成。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelativeTime {
    JustNow,
    Minutes(u64),
    Hours(u64),
    Days(u64),
    MonthDay {
        month: u32,
        day: u32,
    },
    YearMonthDay {
        year: i64,
        month: u32,
        day: u32,
    },
    /// 未来时间或纪元占位：明确显示占位，不猜测。
    Invalid,
}

/// 相对时间纯计算；日期档使用 UTC 日历，不引入本地时区副作用。
pub(crate) fn relative_time_at(modified: SystemTime, now: SystemTime) -> RelativeTime {
    let Ok(elapsed) = now.duration_since(modified) else {
        return RelativeTime::Invalid;
    };
    if modified <= UNIX_EPOCH {
        return RelativeTime::Invalid;
    }
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        return RelativeTime::JustNow;
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return RelativeTime::Minutes(minutes);
    }
    let hours = minutes / 60;
    if hours < 24 {
        return RelativeTime::Hours(hours);
    }
    let days = hours / 24;
    if days < 7 {
        return RelativeTime::Days(days);
    }
    let (now_year, _, _) = crate::time_format::utc_date(now);
    let (year, month, day) = crate::time_format::utc_date(modified);
    if year == now_year {
        RelativeTime::MonthDay { month, day }
    } else {
        RelativeTime::YearMonthDay { year, month, day }
    }
}

/// 相对时间文案：全部经 typed i18n；日期档使用语言无关的数值格式。
pub(crate) fn relative_time_text(relative: RelativeTime, language: UiLanguage) -> String {
    match relative {
        RelativeTime::JustNow => language.text(Message::AgentHistoryJustNow).to_owned(),
        RelativeTime::Minutes(minutes) => language.format(
            Message::AgentHistoryMinutesAgo,
            &[("count", &minutes.to_string())],
        ),
        RelativeTime::Hours(hours) => language.format(
            Message::AgentHistoryHoursAgo,
            &[("count", &hours.to_string())],
        ),
        RelativeTime::Days(days) => language.format(
            Message::AgentHistoryDaysAgo,
            &[("count", &days.to_string())],
        ),
        RelativeTime::MonthDay { month, day } => format!("{month:02}-{day:02}"),
        RelativeTime::YearMonthDay { year, month, day } => {
            format!("{year:04}-{month:02}-{day:02}")
        }
        RelativeTime::Invalid => "-".to_owned(),
    }
}

fn modified_of(path: &Path) -> SystemTime {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// 历史适配器对应的原生会话目录；扫描与监听共用同一映射。
pub(crate) fn watch_dir(home: &Path, adapter: HistoryAdapter) -> std::path::PathBuf {
    match adapter {
        HistoryAdapter::Claude => home.join(".claude").join("projects"),
        HistoryAdapter::Codex => home.join(".codex").join("sessions"),
    }
}

/// `~/.claude/projects/<编码目录>/<uuid>.jsonl`,一个文件一个会话。
fn scan_claude(home: &Path) -> (Vec<AiSession>, bool) {
    let root = watch_dir(home, HistoryAdapter::Claude);
    let projects = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Vec::new(), false);
        }
        Err(_) => return (Vec::new(), true),
    };
    let mut out = Vec::new();
    let mut failed = false;
    for project in projects {
        let project = match project {
            Ok(project) => project,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        let project_label = project.file_name().to_string_lossy().into_owned();
        let files = match std::fs::read_dir(project.path()) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        for file in files {
            let file = match file {
                Ok(file) => file,
                Err(_) => {
                    failed = true;
                    continue;
                }
            };
            let path = file.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "jsonl")
            {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
            else {
                continue;
            };
            out.push(AiSession {
                source: AgentKind::Claude,
                cwd: None,
                group_root: None,
                id,
                title: String::new(),
                project: project_label.clone(),
                modified: modified_of(&path),
                path,
            });
        }
    }
    (out, failed)
}

/// `~/.codex/sessions/YYYY/MM/DD/rollout-<时间戳>-<uuid>.jsonl`。
fn scan_codex(home: &Path) -> (Vec<AiSession>, bool) {
    let root = watch_dir(home, HistoryAdapter::Codex);
    let mut out = Vec::new();
    let mut failed = false;
    // 目录按年/月/日三层嵌套;有限深度的手写递归比引一个 walkdir 轻。
    let mut stack = vec![(root, 0u8)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                failed = true;
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    failed = true;
                    continue;
                }
            };
            let path = entry.path();
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if path
                .extension()
                .is_none_or(|extension| extension != "jsonl")
            {
                continue;
            }
            let Some(id) = path
                .to_str()
                .and_then(crate::session::codex_rollout_id)
                .map(str::to_owned)
            else {
                continue;
            };
            out.push(AiSession {
                source: AgentKind::Codex,
                cwd: None,
                group_root: None,
                id,
                title: String::new(),
                project: String::new(),
                modified: modified_of(&path),
                path,
            });
        }
    }
    (out, failed)
}

fn read_head(path: &Path, limit: usize) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut buffer = vec![0u8; limit];
    let mut filled = 0;
    // read 不保证填满:读到 EOF 或缓冲满为止。
    loop {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
        if filled == buffer.len() {
            break;
        }
    }
    buffer.truncate(filled);
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

fn truncate_title(text: &str) -> String {
    let text = text.trim().replace(['\r', '\n'], " ");
    let mut out: String = text.chars().take(TITLE_STORAGE_CHARS).collect();
    if text.chars().count() > TITLE_STORAGE_CHARS {
        out.push('…');
    }
    out
}

/// CLI 自动注入的指令/上下文块——JSONL 里挂在 user 名下,看着像「第一条
/// 用户消息」,实际没有一个字是用户敲的。拿它们当标题,列表里就是一排
/// 「# AGENTS.md instructions <INSTRUCTIONS>…」(用户 08-02 截图的现场)。
fn looks_injected(text: &str) -> bool {
    text.starts_with('<')
        || text.starts_with("Caveat:")
        || text.starts_with("# AGENTS.md")
        || text.starts_with("# CLAUDE.md")
        || text.starts_with("[Request interrupted")
}

/// claude 会话的标题:优先 `summary` 行(压缩过的会话第一行就是),否则
/// 首条 user 消息的文本。头部截断出的半行 JSON 解析失败即跳过,天然安全。
fn claude_title(head: &str) -> Option<String> {
    for line in head.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match value.get("type").and_then(|kind| kind.as_str()) {
            Some("summary") => {
                if let Some(summary) = value.get("summary").and_then(|summary| summary.as_str())
                    && !summary.trim().is_empty()
                {
                    return Some(truncate_title(summary));
                }
            }
            Some("user") => {
                let content = value.pointer("/message/content");
                let text = match content {
                    Some(serde_json::Value::String(text)) => Some(text.clone()),
                    Some(serde_json::Value::Array(parts)) => parts.iter().find_map(|part| {
                        (part.get("type").and_then(|kind| kind.as_str()) == Some("text"))
                            .then(|| part.get("text").and_then(|text| text.as_str()))
                            .flatten()
                            .map(str::to_owned)
                    }),
                    _ => None,
                };
                if let Some(text) = text {
                    let text = text.trim();
                    // isMeta 是 CLI 打在注入行上的标记(/clear 回显、上下文
                    // 快照等)——内容再像人话也不是用户说的;没打标记的再过
                    // 一遍 `looks_injected` 的形态筛。
                    let meta = value
                        .get("isMeta")
                        .and_then(|meta| meta.as_bool())
                        .unwrap_or(false);
                    if !meta && !text.is_empty() && !looks_injected(text) {
                        return Some(truncate_title(text));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// claude jsonl 顶层 `cwd` 是归属的唯一来源；编码过的项目目录名不可逆推。
fn claude_cwd(head: &str) -> Option<CanonicalPath> {
    for line in head.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if let Some(cwd) = value.get("cwd").and_then(|cwd| cwd.as_str())
            && let Ok(path) = CanonicalPath::new(cwd)
        {
            return Some(path);
        }
    }
    None
}

/// codex rollout 的 (标题, cwd):session_meta 行给 cwd,首条 user 输入给标题。
fn codex_details(head: &str) -> (Option<String>, Option<String>) {
    let mut title = None;
    let mut cwd = None;
    for line in head.lines() {
        if title.is_some() && cwd.is_some() {
            break;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(payload) = value.get("payload") else {
            continue;
        };
        if cwd.is_none()
            && let Some(dir) = payload.get("cwd").and_then(|cwd| cwd.as_str())
        {
            cwd = Some(dir.to_owned());
        }
        if title.is_none()
            && payload.get("role").and_then(|role| role.as_str()) == Some("user")
            && let Some(parts) = payload
                .get("content")
                .and_then(|content| content.as_array())
        {
            let text = parts.iter().find_map(|part| {
                (part.get("type").and_then(|kind| kind.as_str()) == Some("input_text"))
                    .then(|| part.get("text").and_then(|text| text.as_str()))
                    .flatten()
                    .map(str::to_owned)
            });
            if let Some(text) = text {
                let text = text.trim();
                if !text.is_empty() && !looks_injected(text) {
                    title = Some(truncate_title(text));
                }
            }
        }
    }
    (title, cwd)
}

#[cfg(test)]
mod session_scan_tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    struct FileRestoreGuard {
        path: PathBuf,
        original: Option<Vec<u8>>,
    }

    impl FileRestoreGuard {
        fn replace(path: PathBuf, contents: &str) -> Self {
            let original = std::fs::read(&path).ok();
            std::fs::write(&path, contents).unwrap();
            Self { path, original }
        }
    }

    impl Drop for FileRestoreGuard {
        fn drop(&mut self) {
            match &self.original {
                Some(contents) => {
                    let _ = std::fs::write(&self.path, contents);
                }
                None => {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
    }

    fn session(source: AgentKind, id: &str, project: &str, seconds: u64) -> AiSession {
        AiSession {
            source,
            id: id.to_owned(),
            title: String::new(),
            project: project.to_owned(),
            cwd: None,
            group_root: None,
            modified: UNIX_EPOCH + Duration::from_secs(seconds),
            path: PathBuf::from("native.jsonl"),
        }
    }

    #[test]
    fn a_compacted_claude_session_titles_from_its_summary_line() {
        let head = r#"{"type":"summary","summary":"修复编辑器身份条","leafUuid":"x"}
{"type":"user","message":{"content":"继续"}}"#;
        assert_eq!(claude_title(head), Some("修复编辑器身份条".to_owned()));
    }

    #[test]
    fn a_fresh_claude_session_titles_from_the_first_user_message() {
        let head = r#"{"type":"file-history-snapshot","messageId":"m1"}
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"帮我查一下这个 panic 的根因"}]}}"#;
        assert_eq!(
            claude_title(head),
            Some("帮我查一下这个 panic 的根因".to_owned())
        );
    }

    #[test]
    fn injected_system_blocks_never_become_titles() {
        // 首条 user 是 <system-reminder> 注入时要跳过它取下一条真人消息。
        let head = r#"{"type":"user","message":{"content":"<system-reminder>ctx</system-reminder>"}}
{"type":"user","message":{"content":"真正的问题"}}"#;
        assert_eq!(claude_title(head), Some("真正的问题".to_owned()));
    }

    #[test]
    fn injected_instructions_and_meta_lines_never_become_titles() {
        // 用户 08-02 截图:列表里一排「# AGENTS.md instructions…」。这类
        // 注入块(还有打了 isMeta 的 /clear 回显)都挂在 user 名下,必须
        // 跳过去取后面第一条真人消息。
        let head = r##"{"type":"user","message":{"content":[{"type":"text","text":"# AGENTS.md instructions <INSTRUCTIONS> 【基础环境与规范】"}]}}
{"type":"user","isMeta":true,"message":{"content":"看着像人话的注入行"}}
{"type":"user","message":{"content":"Caveat: The messages below were generated..."}}
{"type":"user","message":{"content":"真正的第一句"}}"##;
        assert_eq!(claude_title(head), Some("真正的第一句".to_owned()));
    }

    #[test]
    fn all_five_injected_shapes_are_filtered() {
        for text in [
            "<system-reminder>ctx</system-reminder>",
            "Caveat: The messages below were generated",
            "# AGENTS.md instructions",
            "# CLAUDE.md project rules",
            "[Request interrupted by user]",
        ] {
            assert!(looks_injected(text), "{text}");
        }
        assert!(!looks_injected("正常用户输入"));
    }

    #[test]
    fn codex_agents_md_injection_is_skipped() {
        let head = r##"{"timestamp":"t","type":"session_meta","payload":{"id":"abc","cwd":"D:\\proj"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n【基础环境与规范】"}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"帮我看个 bug"}]}}"##;
        let (title, cwd) = codex_details(head);
        assert_eq!(title, Some("帮我看个 bug".to_owned()));
        assert_eq!(cwd, Some(r"D:\proj".to_owned()));
    }

    #[test]
    fn place_labels_shorten_to_something_recognizable() {
        let codex = session(
            AgentKind::Codex,
            "x",
            &Path::new("projects").join("slTerminal").to_string_lossy(),
            0,
        );
        assert_eq!(codex.place_label(), "slTerminal");
        let claude = AiSession {
            source: AgentKind::Claude,
            project: "D--temp-build-slTerminal".into(),
            ..codex
        };
        assert_eq!(claude.place_label(), "slTerminal");
    }

    #[test]
    fn a_truncated_trailing_line_is_ignored_not_fatal() {
        let head = "{\"type\":\"summary\",\"summary\":\"标题\"}\n{\"type\":\"user\",\"mess";
        assert_eq!(claude_title(head), Some("标题".to_owned()));
    }

    #[test]
    fn codex_rollout_yields_cwd_and_first_user_text() {
        let head = r#"{"timestamp":"t","type":"session_meta","payload":{"id":"abc","cwd":"D:\\proj"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"打包发布"}]}}"#;
        let (title, cwd) = codex_details(head);
        assert_eq!(title, Some("打包发布".to_owned()));
        assert_eq!(cwd, Some(r"D:\proj".to_owned()));
    }

    #[test]
    fn codex_ids_come_from_the_uuid_tail_only() {
        let path = Path::new(
            "/sessions/rollout-2026-08-01T12-30-00-0199a213-c2a4-7cf5-8f6b-d746fbb6e86c.jsonl",
        );
        assert_eq!(
            path.to_str().and_then(crate::session::codex_rollout_id),
            Some("0199a213-c2a4-7cf5-8f6b-d746fbb6e86c")
        );
        assert_eq!(
            Path::new("rollout-notes.jsonl")
                .to_str()
                .and_then(crate::session::codex_rollout_id),
            None
        );
    }

    #[test]
    fn resume_commands_match_each_clis_syntax() {
        let claude = session(AgentKind::Claude, "abc-123", "", 0);
        assert_eq!(
            claude.resume_command().as_deref(),
            Some("claude --resume abc-123")
        );
        assert_eq!(
            claude.fork_command().as_deref(),
            Some("claude --resume abc-123 --fork-session")
        );
        let codex = AiSession {
            source: AgentKind::Codex,
            ..claude
        };
        assert_eq!(
            codex.resume_command().as_deref(),
            Some("codex resume abc-123")
        );
        assert_eq!(codex.fork_command().as_deref(), Some("codex fork abc-123"));
    }

    /// 扫描分派必须与 catalog 的历史适配器集合一致，且真实产出对应来源。
    #[test]
    fn history_scan_dispatches_every_catalog_adapter() {
        use std::collections::BTreeSet;

        let catalog = AgentKind::ALL
            .into_iter()
            .filter(|kind| kind.catalog().history_adapter.is_some())
            .collect::<BTreeSet<_>>();
        let dispatched = history_adapters()
            .into_iter()
            .map(adapter_kind)
            .collect::<BTreeSet<_>>();
        assert_eq!(dispatched, catalog, "扫描分派必须与 catalog 适配器集合一致");

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let claude = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join("catalog-claude.jsonl"),
            "{\"type\":\"summary\",\"summary\":\"claude\"}\n",
        )
        .unwrap();
        let day = home
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("08")
            .join("01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-2026-08-01T12-30-00-0199a213-c2a4-7cf5-8f6b-d746fbb6e86c.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"s\",\"cwd\":\"D:/proj\"}}\n",
        )
        .unwrap();

        let sources = scan_at(&home, 8)
            .sessions
            .into_iter()
            .map(|session| session.source)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            sources, catalog,
            "扫描结果来源集合必须等于 catalog 适配器集合"
        );
    }

    /// 扫描超过上限必须截断并保留截断事实，供视图提示。
    #[test]
    fn history_scan_reports_truncation_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let claude = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&claude).unwrap();
        for name in ["first.jsonl", "second.jsonl"] {
            std::fs::write(
                claude.join(name),
                "{\"type\":\"summary\",\"summary\":\"历史\"}\n",
            )
            .unwrap();
        }

        let limited = scan_at(&home, 1);
        assert_eq!(limited.sessions.len(), 1, "扫描结果不得超过上限");
        assert!(limited.truncated, "超过上限必须回报截断");
        let full = scan_at(&home, 8);
        assert_eq!(full.sessions.len(), 2);
        assert!(!full.truncated, "未超过上限不得回报截断");
    }

    /// 全局历史扫描上限是视图与扫描器共用的契约值。
    #[test]
    fn history_scan_limit_is_five_hundred() {
        assert_eq!(HISTORY_SCAN_LIMIT, 500);
    }

    /// 分组根取最近的 `.git` 目录；探测不到时回退会话 cwd。
    #[test]
    fn session_group_root_prefers_the_nearest_git_directory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let deep = repo.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(
            nearest_repo_root(&canonical(&deep)),
            canonical(&repo),
            "向上探测必须命中最近仓库根"
        );

        let plain = dir.path().join("plain").join("child");
        std::fs::create_dir_all(&plain).unwrap();
        let plain = canonical(&plain);
        assert_eq!(nearest_repo_root(&plain), plain, "无仓库根时回退会话 cwd");
    }

    /// 扫描行为每个带 cwd 的会话附上分组根，供路径分组消费。
    #[test]
    fn scanned_sessions_carry_their_group_root() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let claude = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&claude).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let cwd = repo.join("src");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            claude.join("grouped.jsonl"),
            format!(
                "{{\"type\":\"summary\",\"summary\":\"分组\",\"cwd\":{}}}\n",
                serde_json::json!(cwd.to_str().unwrap())
            ),
        )
        .unwrap();

        let sessions = scan_at(&home, 8).sessions;
        let session = sessions
            .iter()
            .find(|session| session.id == "grouped")
            .expect("扫描必须发现会话");
        assert_eq!(session.group_root, Some(canonical(&repo)));
    }

    fn canonical(path: &Path) -> CanonicalPath {
        CanonicalPath::new(path.to_path_buf()).unwrap()
    }

    #[test]
    fn native_scan_ignores_the_retired_session_registry() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let project = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("native-session.jsonl"),
            r#"{"type":"summary","summary":"原生历史"}"#,
        )
        .unwrap();
        // 测试构建的本地数据根位于进程临时根;假文件覆盖旧生产解析路径。
        let registry = crate::platform::dirs::local_dir().join("ai_sessions.json");
        assert!(
            registry.starts_with(std::env::temp_dir()),
            "测试注册表必须位于临时数据根"
        );
        let retired = r#"{"version":1,"sessions":[{"source":"claude","id":"retired-only","title":"旧注册表","last_seen":999}]}"#;
        let registry_file = FileRestoreGuard::replace(registry, retired);

        let sessions = scan_at(&home, 8).sessions;
        assert_eq!(
            sessions
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            ["native-session"]
        );
        assert_eq!(sessions[0].title, "原生历史");
        assert_eq!(
            std::fs::read_to_string(&registry_file.path).unwrap(),
            retired
        );
    }

    #[test]
    fn titles_collapse_newlines_and_cap_length() {
        let long = "第一行\n第二行".to_owned() + &"字".repeat(TITLE_STORAGE_CHARS + 80);
        let title = truncate_title(&long);
        assert!(title.starts_with("第一行 第二行"));
        assert!(title.ends_with('…'));
        assert!(title.chars().count() <= TITLE_STORAGE_CHARS + 1);
    }

    #[test]
    fn only_the_head_of_a_large_transcript_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.jsonl");
        let mut text = String::from("{\"type\":\"summary\",\"summary\":\"头部标题\"}\n");
        text.push_str(&"x".repeat(HEAD_BYTES * 2));
        text.push_str("\n{\"type\":\"summary\",\"summary\":\"尾部标题\"}\n");
        std::fs::write(&path, text).unwrap();

        let head = read_head(&path, HEAD_BYTES).unwrap();
        assert!(head.len() <= HEAD_BYTES, "超过 64KB 头部预算");
        assert_eq!(claude_title(&head), Some("头部标题".to_owned()));
        assert!(!head.contains("尾部标题"));
    }

    /// 历史归属必须使用会话记录的真实 cwd，而不是编码过的目录名。
    #[test]
    fn native_scan_reads_the_recorded_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let project = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("native-cwd.jsonl"),
            "{\"type\":\"summary\",\"summary\":\"带目录\",\"cwd\":\"C:/work/app\"}
",
        )
        .unwrap();

        let sessions = scan_at(&home, 8).sessions;
        let session = sessions
            .iter()
            .find(|session| session.id == "native-cwd")
            .expect("扫描必须发现原生会话");
        assert_eq!(
            session.cwd,
            Some(CanonicalPath::new("C:/work/app").unwrap())
        );
    }

    #[test]
    fn codex_scan_reads_cwd_from_session_meta() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let day = home
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("08")
            .join("01");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-2026-08-01T12-30-00-0199a213-c2a4-7cf5-8f6b-d746fbb6e86c.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"s\",\"cwd\":\"D:/proj\"}}
",
        )
        .unwrap();

        let sessions = scan_at(&home, 8).sessions;
        let session = sessions
            .iter()
            .find(|session| session.source == AgentKind::Codex)
            .expect("扫描必须发现 codex 会话");
        assert_eq!(session.cwd, Some(CanonicalPath::new("D:/proj").unwrap()));
    }

    #[test]
    fn relative_time_tiers_cover_six_buckets_and_calendar_dates() {
        // 2026-11-29T12:00:00Z。
        let now = UNIX_EPOCH + Duration::from_secs(1_795_953_600);
        for (seconds, expected) in [
            (0, RelativeTime::JustNow),
            (59, RelativeTime::JustNow),
            (60, RelativeTime::Minutes(1)),
            (59 * 60, RelativeTime::Minutes(59)),
            (60 * 60, RelativeTime::Hours(1)),
            (1439 * 60, RelativeTime::Hours(23)),
            (1440 * 60, RelativeTime::Days(1)),
            (6 * 1440 * 60, RelativeTime::Days(6)),
            (8 * 1440 * 60, RelativeTime::MonthDay { month: 11, day: 21 }),
            (
                400 * 1440 * 60,
                RelativeTime::YearMonthDay {
                    year: 2025,
                    month: 10,
                    day: 25,
                },
            ),
        ] {
            let modified = now - Duration::from_secs(seconds);
            assert_eq!(relative_time_at(modified, now), expected, "{seconds}s");
        }
        assert_eq!(
            relative_time_at(now + Duration::from_secs(1), now),
            RelativeTime::Invalid,
            "未来时间视为无效"
        );
        assert_eq!(
            relative_time_at(UNIX_EPOCH, now),
            RelativeTime::Invalid,
            "纪元占位视为无效"
        );
    }

    /// 相对时间全部经 typed i18n，英文界面不得出现中文。
    #[test]
    fn relative_time_text_is_typed_i18n_without_chinese_in_english() {
        use crate::i18n::UiLanguage;

        fn contains_cjk(text: &str) -> bool {
            text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        }

        for (relative, en, zh) in [
            (RelativeTime::JustNow, "just now", "刚刚"),
            (RelativeTime::Minutes(3), "3 min ago", "3 分钟前"),
            (RelativeTime::Hours(2), "2 h ago", "2 小时前"),
            (RelativeTime::Days(5), "5 d ago", "5 天前"),
            (
                RelativeTime::MonthDay { month: 11, day: 21 },
                "11-21",
                "11-21",
            ),
            (
                RelativeTime::YearMonthDay {
                    year: 2025,
                    month: 10,
                    day: 25,
                },
                "2025-10-25",
                "2025-10-25",
            ),
            (RelativeTime::Invalid, "-", "-"),
        ] {
            assert_eq!(relative_time_text(relative, UiLanguage::EnUs), en);
            assert_eq!(relative_time_text(relative, UiLanguage::ZhCn), zh);
            assert!(
                !contains_cjk(&relative_time_text(relative, UiLanguage::EnUs)),
                "{relative:?} 英文文案不得含中文"
            );
        }
    }

    /// 无标题会话保持空标题，兜底标题由视图按当前语言生成。
    #[test]
    fn untitled_sessions_leave_the_title_empty_for_render_localization() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let claude = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(claude.join("untitled.jsonl"), "{}\n").unwrap();

        let sessions = scan_at(&home, 8).sessions;
        let session = sessions
            .iter()
            .find(|session| session.id == "untitled")
            .expect("扫描必须发现会话");
        assert!(
            session.title.is_empty(),
            "扫描不得写死兜底标题：{:?}",
            session.title
        );
    }

    /// 会话来源目录不存在属于空列表；目录不可读（含根被普通文件占用）标记失败，
    /// 且失败不得丢弃其他来源已扫描到的会话。
    #[test]
    fn history_scan_distinguishes_missing_roots_from_unreadable_roots() {
        let missing = tempfile::tempdir().unwrap();
        let empty = scan_at(&missing.path().join("home"), 8);
        assert!(empty.sessions.is_empty());
        assert!(!empty.failed, "目录不存在不是扫描失败");

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let claude = home.join(".claude").join("projects").join("D--project");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join("readable.jsonl"),
            "{\"type\":\"summary\",\"summary\":\"保留\"}\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex").join("sessions"), b"not a directory").unwrap();
        let partial = scan_at(&home, 8);
        assert!(partial.failed, "不可读的 Codex 会话根必须标记扫描失败");
        assert_eq!(partial.sessions.len(), 1, "失败不得丢弃其他来源结果");
        assert_eq!(partial.sessions[0].id, "readable");

        let claude_root_file = tempfile::tempdir().unwrap();
        let home = claude_root_file.path().join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude").join("projects"), b"not a directory").unwrap();
        let unreadable = scan_at(&home, 8);
        assert!(unreadable.failed, "不可读的 Claude 会话根必须标记扫描失败");
        assert!(unreadable.sessions.is_empty());
    }
}
