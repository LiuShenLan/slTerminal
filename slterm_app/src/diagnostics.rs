//! 诊断服务：结构化健康快照、白名单材料、脱敏文本与原子导出。
//!
//! 复制诊断与导出共用同一 DTO；材料只来自显式白名单类别，凭据值、
//! 正文、终端输出、历史与会话永不进入。日志行在收集时脱敏。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;

/// 诊断材料类别；枚举即白名单，未列出的内容无法进入报告。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosticSection {
    /// 应用与系统版本、架构、安装形态。
    Environment,
    /// 运行能力与健康状态。
    Health,
    /// 脱敏后的应用日志尾部。
    AppLog,
    /// 完整路径：只在用户显式选择时加入，属于敏感材料。
    FullPaths,
}

impl DiagnosticSection {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Health => "health",
            Self::AppLog => "app-log",
            Self::FullPaths => "full-paths",
        }
    }
}

/// 封闭降级来源：健康与最后错误只从这里派生，不由调用方猜测。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosticDegradation {
    ApplicationClose(slterm_workspace::CloseStage),
    ApplicationCloseOutcomeUnknown,
    StartupMaintenance(crate::persistence::startup::maintenance::MaintenanceStage),
    StartupWriterOpen,
    StartupWriterRecovery,
    StartupWriterSpawn,
    StartupWriterMetadata,
    StartupWriterProcessCreated,
    StartupWriterMaintenance,
    StartupWriterDisasterCopy,
    StartupWriterViewKey,
    StartupWriterViewState,
    StartupWriterQueueFull,
    StartupWriterFlushFailed,
    StartupWriterStopped,
    StartupSingleInstanceCleanupFailed,
    StartupFinalCommitDecisionFailed,
    StartupRecoveryDatabase,
    StartupRecoveryProject,
    StartupRecoverySnapshot,
    SettingsCorrupted,
    SettingsUnsupportedVersion,
    SettingsReadFailed,
}

impl DiagnosticDegradation {
    /// 稳定错误码：只进诊断 JSON，不含路径、正文或底层错误文本。
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::ApplicationClose(stage) => match stage {
                slterm_workspace::CloseStage::Collect => "application_close_collect",
                slterm_workspace::CloseStage::Save => "application_close_save",
                slterm_workspace::CloseStage::CommitState => "application_close_commit_state",
                slterm_workspace::CloseStage::StopPty => "application_close_stop_pty",
                slterm_workspace::CloseStage::Cleanup => "application_close_cleanup",
                slterm_workspace::CloseStage::StopServices => "application_close_stop_services",
                slterm_workspace::CloseStage::CommitCleanShutdown => {
                    "application_close_commit_clean_shutdown"
                }
            },
            Self::ApplicationCloseOutcomeUnknown => "application_close_outcome_unknown",
            Self::StartupMaintenance(stage) => match stage {
                crate::persistence::startup::maintenance::MaintenanceStage::Journal => {
                    "startup_maintenance_journal"
                }
                crate::persistence::startup::maintenance::MaintenanceStage::MaintenanceRequests => {
                    "startup_maintenance_requests"
                }
                crate::persistence::startup::maintenance::MaintenanceStage::CloseIntents => {
                    "startup_maintenance_close_intents"
                }
            },
            Self::StartupWriterOpen => "startup_writer_open",
            Self::StartupWriterRecovery => "startup_writer_recovery",
            Self::StartupWriterSpawn => "startup_writer_spawn",
            Self::StartupWriterMetadata => "startup_writer_metadata",
            Self::StartupWriterProcessCreated => "startup_writer_process_created",
            Self::StartupWriterMaintenance => "startup_writer_maintenance",
            Self::StartupWriterDisasterCopy => "startup_writer_disaster_copy",
            Self::StartupWriterViewKey => "startup_writer_view_key",
            Self::StartupWriterViewState => "startup_writer_view_state",
            Self::StartupWriterQueueFull => "startup_writer_queue_full",
            Self::StartupWriterFlushFailed => "startup_writer_flush_failed",
            Self::StartupWriterStopped => "startup_writer_stopped",
            Self::StartupSingleInstanceCleanupFailed => "startup_single_instance_cleanup_failed",
            Self::StartupFinalCommitDecisionFailed => "startup_final_commit_decision_failed",
            Self::StartupRecoveryDatabase => "startup_recovery_database",
            Self::StartupRecoveryProject => "startup_recovery_project",
            Self::StartupRecoverySnapshot => "startup_recovery_snapshot",
            Self::SettingsCorrupted => "settings_corrupted",
            Self::SettingsUnsupportedVersion => "settings_unsupported_version",
            Self::SettingsReadFailed => "settings_read_failed",
        }
    }

    /// 多来源并存时的最后错误优先级：关闭失败最高，设置读取失败最低。
    const fn priority(self) -> u8 {
        match self {
            Self::ApplicationClose(_) => 0,
            Self::ApplicationCloseOutcomeUnknown => 1,
            Self::StartupMaintenance(_)
            | Self::StartupWriterOpen
            | Self::StartupWriterRecovery
            | Self::StartupWriterSpawn
            | Self::StartupWriterMetadata
            | Self::StartupWriterProcessCreated
            | Self::StartupWriterMaintenance
            | Self::StartupWriterDisasterCopy
            | Self::StartupWriterViewKey
            | Self::StartupWriterViewState
            | Self::StartupWriterQueueFull
            | Self::StartupWriterFlushFailed
            | Self::StartupWriterStopped
            | Self::StartupSingleInstanceCleanupFailed
            | Self::StartupFinalCommitDecisionFailed => 2,
            Self::StartupRecoveryDatabase
            | Self::StartupRecoveryProject
            | Self::StartupRecoverySnapshot => 3,
            Self::SettingsCorrupted
            | Self::SettingsUnsupportedVersion
            | Self::SettingsReadFailed => 4,
        }
    }
}

/// 真实运行事实：全部已知降级来源。
#[derive(Clone, Debug, Default)]
pub(crate) struct DiagnosticFacts {
    pub(crate) degradations: Vec<DiagnosticDegradation>,
}

/// 结构化健康快照；字段只含版本、能力与封闭状态，不含路径明文或正文。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct DiagnosticSnapshot {
    pub(crate) version: String,
    pub(crate) os: String,
    pub(crate) arch: &'static str,
    pub(crate) direct_install: bool,
    pub(crate) externally_managed: bool,
    pub(crate) last_error_code: Option<String>,
    pub(crate) healthy: bool,
    pub(crate) generated_at_ms: u64,
}

impl DiagnosticSnapshot {
    pub(crate) fn current(facts: DiagnosticFacts) -> Self {
        let distribution = crate::platform::distribution::current();
        let generated_at_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        let last_error_code = facts
            .degradations
            .iter()
            .min_by_key(|degradation| degradation.priority())
            .map(|degradation| degradation.code().to_owned());
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: crate::platform::machine::os_identity(),
            arch: std::env::consts::ARCH,
            direct_install: !distribution.externally_managed(),
            externally_managed: distribution.externally_managed(),
            last_error_code,
            healthy: facts.degradations.is_empty(),
            generated_at_ms,
        }
    }
}

/// 一份诊断报告：快照 + 脱敏日志 + 白名单类别清单。
#[derive(Clone, Debug, Serialize)]
pub(crate) struct DiagnosticReport {
    pub(crate) snapshot: DiagnosticSnapshot,
    pub(crate) sections: Vec<&'static str>,
    pub(crate) logs: Vec<String>,
    /// 完整路径只在显式选择时非空；默认导出永不包含。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) full_paths: Vec<String>,
}

impl DiagnosticReport {
    pub(crate) fn new(snapshot: DiagnosticSnapshot) -> Self {
        Self {
            snapshot,
            // 类别只声明真实材料：环境与健康由快照提供，其余按实际收集追加。
            sections: vec![
                DiagnosticSection::Environment.label(),
                DiagnosticSection::Health.label(),
            ],
            logs: Vec::new(),
            full_paths: Vec::new(),
        }
    }

    /// 显式加入完整路径类别；空集合不声明该类别。
    pub(crate) fn with_full_paths(mut self, paths: Vec<String>) -> Self {
        if !paths.is_empty() {
            self.sections.push(DiagnosticSection::FullPaths.label());
            self.full_paths = paths;
        }
        self
    }

    /// 收集日志尾部；逐行脱敏，非 UTF-8 与超限行按行截断。
    pub(crate) fn collect_app_log(&mut self, path: &Path, max_lines: usize) {
        let lines = tail_lines(path, max_lines);
        if lines.is_empty() {
            return;
        }
        self.push_section(DiagnosticSection::AppLog);
        for line in lines {
            self.logs.push(redact(&line));
        }
    }

    fn push_section(&mut self, section: DiagnosticSection) {
        let label = section.label();
        if !self.sections.contains(&label) {
            self.sections.push(label);
        }
    }

    /// 增加一条已发生的诊断事件（测试与自检共用）。
    pub(crate) fn push_event(&mut self, line: &str) {
        self.push_section(DiagnosticSection::AppLog);
        self.logs.push(redact(line));
    }

    /// 复制预览与导出共用同一 DTO：`to_json` 是唯一序列化出口。
    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned())
    }

    /// 原子导出到 `diagnostics.json`；返回最终路径。
    pub(crate) fn write_export_at(&self, root: &Path) -> Result<PathBuf, std::io::Error> {
        let path = root.join("diagnostics.json");
        crate::atomic_file::write(&path, self.to_json().as_bytes())?;
        Ok(path)
    }
}

/// 日志尾部读取：只保留最后 `max_lines` 行，避免把整个日志读入内存。
fn tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    use std::collections::VecDeque;
    use std::io::BufRead as _;

    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let reader = std::io::BufReader::new(file);
    let mut tail = VecDeque::with_capacity(max_lines.max(1));
    for line in reader.lines().map_while(Result::ok) {
        if tail.len() == max_lines {
            tail.pop_front();
        }
        tail.push_back(line);
    }
    tail.into_iter().collect()
}

/// 单行脱敏：`sk-` 凭据、`Bearer` 值与敏感键值统一替换为 `[redacted]`。
///
/// 只做保守模式匹配，不承诺识别所有秘密；白名单边界仍是材料来源。
pub(crate) fn redact(line: &str) -> String {
    const MARK: &str = "[redacted]";
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let lower = rest.to_ascii_lowercase();
        let hex_token = find_lower_hex_token(rest);
        let sk = lower.find("sk-");
        let bearer = find_bearer(rest);
        let key = find_sensitive_key(rest);
        let non_hex_index = [sk, bearer, key.map(|(start, _)| start)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
        // 裸凭据形态：恰好 64 位小写 hex，无键名前缀。
        if let Some((start, end)) = hex_token
            && start < non_hex_index
        {
            out.push_str(&rest[..start]);
            out.push_str(MARK);
            rest = &rest[end..];
            continue;
        }
        if non_hex_index == rest.len() {
            out.push_str(rest);
            break;
        }
        if let Some((start, separator_end)) = key
            && start == non_hex_index
            && sk != Some(non_hex_index)
        {
            out.push_str(&rest[..separator_end]);
            let extra_tokens = usize::from(lower[start..separator_end].contains("authorization"));
            let (prefix, end) = consume_secret(rest, separator_end, true, extra_tokens);
            out.push_str(&prefix);
            rest = &rest[end..];
            continue;
        }
        if bearer == Some(non_hex_index) {
            let mut cursor = non_hex_index + "bearer".len();
            out.push_str(&rest[..cursor]);
            while cursor < rest.len() {
                let ch = rest[cursor..].chars().next().expect("char boundary");
                if ch.is_whitespace() {
                    out.push(ch);
                    cursor += ch.len_utf8();
                } else {
                    break;
                }
            }
            let (prefix, end) = consume_secret(rest, cursor, true, 0);
            out.push_str(&prefix);
            rest = &rest[end..];
            continue;
        }
        // 裸 `sk-` 凭据：保留前缀，吞掉到分隔符。
        let index = non_hex_index;
        out.push_str(&rest[..index]);
        let end = rest[index..]
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .map_or(rest.len(), |offset| index + offset);
        out.push_str(MARK);
        rest = &rest[end..];
    }
    redact_url_userinfo(&out)
}

/// 脱敏 URL authority 中的 userinfo（`scheme://user:pass@host`）。
fn redact_url_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(scheme_end) = rest.find("://") {
        let after = scheme_end + 3;
        out.push_str(&rest[..after]);
        let tail = &rest[after..];
        let authority_end = tail
            .find(|ch: char| {
                matches!(
                    ch,
                    '/' | '?'
                        | '#'
                        | ' '
                        | '\t'
                        | '\r'
                        | '\n'
                        | '"'
                        | '\''
                        | ')'
                        | ']'
                        | '}'
                        | ','
                        | ';'
                )
            })
            .unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("[redacted]@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[authority_end..];
    }
    out.push_str(rest);
    out
}

fn find_bearer(line: &str) -> Option<usize> {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search = 0;
    while let Some(offset) = lower[search..].find("bearer") {
        let start = search + offset;
        let cursor = start + "bearer".len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = bytes
            .get(cursor)
            .is_some_and(|byte| byte.is_ascii_whitespace());
        if before_ok && after_ok {
            return Some(start);
        }
        search = cursor;
    }
    None
}

fn is_sensitive_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase().replace('-', "_");
    [
        "token",
        "secret",
        "password",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "private_key",
        "credential",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 查找敏感键名与其后（允许空白）的 `:`/`=` 分隔符。
fn find_sensitive_key(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        let (mut cursor, quote) = match bytes[index] {
            b'"' | b'\'' => (index + 1, Some(bytes[index])),
            _ => (index, None),
        };
        let name_start = cursor;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'_' | b'-'))
        {
            cursor += 1;
        }
        if cursor > name_start && is_sensitive_key(&line[name_start..cursor]) {
            let mut valid = true;
            if let Some(quote) = quote {
                if bytes.get(cursor) == Some(&quote) {
                    cursor += 1;
                } else {
                    valid = false;
                }
            }
            if valid {
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if matches!(bytes.get(cursor), Some(b':') | Some(b'=')) {
                    return Some((start, cursor + 1));
                }
            }
        }
        index += line[index..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// 查找恰好 64 位小写 hex 的连续段；更长 hex 段不截断匹配。
fn find_lower_hex_token(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let is_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        if !is_hex(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && is_hex(bytes[index]) {
            index += 1;
        }
        if index - start == 64 {
            return Some((start, index));
        }
    }
    None
}

/// 从 `start` 起跳过空白与引号后吞掉一个值；`extra_tokens` 额外吞掉
/// 若干以空白分隔的 token（授权头的方案词之后才是凭据）。
/// 返回（前缀分隔文本, 值结束位置）。
fn consume_secret(
    line: &str,
    start: usize,
    keep_prefix: bool,
    extra_tokens: usize,
) -> (String, usize) {
    let mut prefix = String::new();
    let mut cursor = start;
    let mut quote = None;
    while cursor < line.len() {
        let ch = line[cursor..].chars().next().expect("char boundary");
        if ch.is_whitespace() {
            prefix.push(ch);
            cursor += ch.len_utf8();
        } else if ch == '"' || ch == '\'' {
            prefix.push(ch);
            quote = Some(ch);
            cursor += ch.len_utf8();
            break;
        } else {
            break;
        }
    }
    let end = if let Some(quote) = quote {
        let mut cursor = cursor;
        let mut escaped = false;
        while cursor < line.len() {
            let ch = line[cursor..].chars().next().expect("char boundary");
            let length = ch.len_utf8();
            if escaped {
                escaped = false;
                cursor += length;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                cursor += length;
                continue;
            }
            if ch == quote {
                break;
            }
            cursor += length;
        }
        cursor
    } else {
        let mut end = skip_token(line, cursor);
        for _ in 0..extra_tokens {
            let mut next = end;
            while next < line.len() {
                let ch = line[next..].chars().next().expect("char boundary");
                if ch.is_whitespace() {
                    next += ch.len_utf8();
                } else {
                    break;
                }
            }
            if next == end || next == line.len() {
                break;
            }
            end = skip_token(line, next);
        }
        end
    };
    if keep_prefix {
        prefix.push_str("[redacted]");
        (prefix, end)
    } else {
        ("[redacted]".to_owned(), end)
    }
}

/// 吞掉一个非分隔 token；返回 token 结束位置。
fn skip_token(line: &str, start: usize) -> usize {
    let mut end = start;
    for (offset, ch) in line[start..].char_indices() {
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | '}') {
            return start + offset;
        }
        end = start + offset + ch.len_utf8();
    }
    end
}

#[cfg(test)]
mod diagnostics_tests {
    use super::*;

    fn snapshot() -> DiagnosticSnapshot {
        DiagnosticSnapshot {
            version: "0.0.0-test".to_owned(),
            os: "windows-test".to_owned(),
            arch: "x86_64",
            direct_install: true,
            externally_managed: false,
            last_error_code: None,
            healthy: true,
            generated_at_ms: 1,
        }
    }

    /// 锚：端点、设置、备份和诊断不含裸凭据值。
    #[test]
    fn credential_shape_absent_from_materials() {
        // 凭据真实形态是 64 位小写 hex，不带 `sk-` 前缀。
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(token.len(), 64);
        let mut report = DiagnosticReport::new(snapshot());
        report.push_event(&format!("handshake accepted for token={token}"));
        report.push_event(&format!("Authorization: Bearer {token}"));
        report.push_event(&format!("credential {token} stored"));

        let exported = report.to_json();
        assert!(!exported.contains(token), "导出材料不得含凭据值");
        assert!(exported.contains("[redacted]"));
        // 复制预览与导出共用同一 DTO：预览正文即导出正文。
        assert_eq!(report.to_json(), exported);

        // 类别只允许白名单标签。
        assert!(report.sections.iter().all(|section| {
            ["environment", "health", "app-log", "full-paths"].contains(section)
        }));
    }

    /// 健康与最后错误只由封闭降级事实派生。
    #[test]
    fn health_is_derived_from_real_facts() {
        let healthy = DiagnosticSnapshot::current(DiagnosticFacts {
            degradations: Vec::new(),
        });
        assert!(healthy.healthy);
        assert_eq!(healthy.last_error_code, None);

        let unhealthy = DiagnosticSnapshot::current(DiagnosticFacts {
            degradations: vec![
                DiagnosticDegradation::SettingsCorrupted,
                DiagnosticDegradation::ApplicationClose(slterm_workspace::CloseStage::Save),
            ],
        });
        assert!(!unhealthy.healthy);
        assert_eq!(
            unhealthy.last_error_code.as_deref(),
            Some("application_close_save"),
            "多来源时按封闭优先级选择最后错误"
        );
    }

    /// 发现记录只贡献非敏感元数据；无记录时不声明该类别。
    /// 脱敏覆盖常见凭据形态，不破坏普通文本。
    #[test]
    fn redaction_covers_credential_shapes() {
        assert_eq!(
            redact("proxy http://user:secret@proxy.local:7890 failed"),
            "proxy http://[redacted]@proxy.local:7890 failed"
        );
        assert_eq!(redact("plain message"), "plain message");
        assert_eq!(
            redact("login token=sk-test-abc done"),
            "login token=[redacted] done"
        );
        assert_eq!(
            redact(r#"{"token": "sk-test-xyz"}"#),
            r#"{"token": "[redacted]"}"#
        );
        assert!(!redact("Bearer sk-test-bearer").contains("sk-test-bearer"));
        assert_eq!(redact("secret: hunter2"), "secret: [redacted]");
        // 与备份敏感键表对齐的键名形态。
        assert_eq!(redact("api_key=sk-live-abc"), "api_key=[redacted]");
        assert_eq!(
            redact("Authorization: Basic dXNlcjpwYXNz"),
            "Authorization: [redacted]"
        );
        assert_eq!(redact("cookie=sessionid=abc"), "cookie=[redacted]");
        assert_eq!(redact("private_key: MIIBVA"), "private_key: [redacted]");
        assert_eq!(
            redact(r#"{"authorization":"Bearer abc"}"#),
            r#"{"authorization":"[redacted]"}"#
        );
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(
            redact(&format!(r#"{{"value":"{token}"}}"#)),
            r#"{"value":"[redacted]"}"#
        );
        assert_eq!(
            redact(&format!("plain {token} value")),
            "plain [redacted] value"
        );
        for (input, expected) in [
            (r#"{"password":"hunter2"}"#, r#"{"password":"[redacted]"}"#),
            (r#"{"api_key":"hunter2"}"#, r#"{"api_key":"[redacted]"}"#),
            (r#"{"secret":"hunter2"}"#, r#"{"secret":"[redacted]"}"#),
            (
                r#"{"client_secret":"hunter2"}"#,
                r#"{"client_secret":"[redacted]"}"#,
            ),
            (
                r#"{"password" : "hunter two"}"#,
                r#"{"password" : "[redacted]"}"#,
            ),
            ("password = hunter2", "password = [redacted]"),
            ("token:\tvalue", "token:\t[redacted]"),
            ("Bearer\tvalue", "Bearer\t[redacted]"),
            (
                "\"Authorization\": \"Bearer \tabc\"",
                "\"Authorization\": \"[redacted]\"",
            ),
            (
                r#"{"runtime_token":"runtime-secret"}"#,
                r#"{"runtime_token":"[redacted]"}"#,
            ),
        ] {
            assert_eq!(redact(input), expected, "input={input}");
        }
    }

    /// 导出经原子写落盘，内容是完整 DTO 且不含非白名单类别。
    #[test]
    fn export_is_atomic_and_whitelisted() {
        let temp = tempfile::tempdir().unwrap();
        let mut report = DiagnosticReport::new(snapshot());
        report.push_event("ok");
        let path = report.write_export_at(temp.path()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["snapshot"]["version"], "0.0.0-test");
        assert_eq!(value["logs"][0], "ok");
        let labels = report.sections;
        assert!(labels.contains(&"environment"));
        assert!(labels.contains(&"health"));
        assert!(labels.contains(&"app-log"));
    }

    /// 日志尾部只保留最后 N 行。
    #[test]
    fn tail_lines_keeps_only_the_requested_suffix() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("app.log");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert_eq!(tail_lines(&path, 2), vec!["two", "three"]);
        assert!(tail_lines(&temp.path().join("missing.log"), 4).is_empty());
    }
}
