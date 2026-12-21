use serde::{Deserialize, Serialize};

use crate::AgentKind;

/// 快照瞬间仍在 pane 前台运行的 AI CLI 对话身份。
/// 只保存来源、会话 ID 与原生会话文件，不保存正文或启动参数原文。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSession {
    /// hook 直报的 CLI 名；宽松落盘，恢复时严格归一。
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// 原生会话文件；只在所属 pane 环境内解释。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,
}

impl AgentSession {
    /// 只经 AgentCatalog 的能力与身份校验构造可恢复命令。
    pub fn resume_command(&self) -> Option<String> {
        let agent = AgentKind::parse(&self.source)?;
        if agent == AgentKind::Codex
            && let Some(id) = self.session_file.as_deref().and_then(codex_rollout_id)
        {
            return agent.resume_command(id);
        }
        match self.session_id.as_deref() {
            // Pi 的 pid- 前缀是进程身份，不是可恢复会话身份。
            Some(id) if agent == AgentKind::Pi && id.starts_with("pid-") => None,
            Some(id) => agent.resume_command(id),
            // 没有原生会话 ID 就没有可恢复对象：Claude 的 `--continue`
            // 恢复的是 cwd 最近会话，可能属于另一会话，禁止作为降级。
            None => None,
        }
    }
}

/// 同时校验 Windows 与来宾绝对路径，不访问文件系统。
pub fn valid_native_session_file(path: &str) -> bool {
    path.len() <= 4096
        && path.ends_with(".jsonl")
        && !path.chars().any(char::is_control)
        && (path.starts_with('/')
            || path.starts_with(r"\\")
            || (path.as_bytes().get(1) == Some(&b':')
                && path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && matches!(path.as_bytes().get(2), Some(b'/' | b'\\'))))
}

/// 从合法 codex rollout 文件名提取 `codex resume` 的线程 UUID。
pub fn codex_rollout_id(path: &str) -> Option<&str> {
    if !valid_native_session_file(path) {
        return None;
    }
    let filename = path.rsplit(['/', '\\']).next()?;
    let stem = filename.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let start = stem.len().checked_sub(36)?;
    let id = stem.get(start..)?;
    if start == 0 || stem.as_bytes().get(start - 1) != Some(&b'-') {
        return None;
    }
    id.bytes()
        .enumerate()
        .all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
        .then_some(id)
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn resume_commands_require_catalog_capability_and_safe_identity() {
        let agent = |source: &str, id: Option<&str>| AgentSession {
            source: source.to_owned(),
            session_id: id.map(str::to_owned),
            session_file: None,
        };
        assert_eq!(
            agent("claude", Some("abc-123")).resume_command().as_deref(),
            Some("claude --resume abc-123")
        );
        assert_eq!(
            agent("claude", None).resume_command(),
            None,
            "无原生会话 ID 时不得用 --continue 恢复 cwd 最近会话"
        );
        assert_eq!(
            agent("codex", Some("abc-123")).resume_command().as_deref(),
            Some("codex resume abc-123")
        );
        assert_eq!(agent("codex", None).resume_command(), None);
        assert_eq!(agent("aider", Some("abc")).resume_command(), None);
        assert_eq!(agent("unknown-cli", Some("abc")).resume_command(), None);
        assert_eq!(agent("pi", Some("pid-42")).resume_command(), None);
        for id in ["", "a b", "id\nnext", "abc;calc"] {
            assert_eq!(agent("claude", Some(id)).resume_command(), None);
        }
    }

    #[test]
    fn codex_resume_uses_only_a_valid_native_rollout_identity() {
        const THREAD: &str = "0199a213-c2a4-7cf5-8f6b-d746fbb6e86c";
        let agent = AgentSession {
            source: "codex".to_owned(),
            session_id: None,
            session_file: Some(format!(
                "C:/sessions/rollout-2026-09-21T10-00-00-{THREAD}.jsonl"
            )),
        };
        assert_eq!(
            agent.resume_command(),
            Some(format!("codex resume {THREAD}"))
        );
        for path in ["relative.jsonl", "C:/sessions/rollout-x;calc.jsonl"] {
            let agent = AgentSession {
                session_file: Some(path.to_owned()),
                ..agent.clone()
            };
            assert_eq!(agent.resume_command(), None);
        }
    }

    #[test]
    fn native_session_file_accepts_absolute_jsonl_paths_only() {
        for path in [
            r"C:\Users\user\.codex\sessions\2026\09\21\rollout-x.jsonl",
            "C:/Users/user/.claude/projects/p/x.jsonl",
            "/home/user/.codex/sessions/rollout-x.jsonl",
            r"\\wsl$\distro\home\user\x.jsonl",
        ] {
            assert!(valid_native_session_file(path), "{path}");
        }
        for path in [
            "relative/rollout-x.jsonl",
            "x.jsonl.txt",
            r"C:\Users\user\x.json",
            "",
        ] {
            assert!(!valid_native_session_file(path), "{path}");
        }
        assert!(
            !valid_native_session_file("C:/x/evil\n.jsonl"),
            "控制字符拒收"
        );
    }

    #[test]
    fn rollout_id_comes_only_from_a_well_shaped_filename_tail() {
        const THREAD: &str = "0199a213-c2a4-7cf5-8f6b-d746fbb6e86c";
        for root in [
            r"C:\Users\user\.codex\sessions",
            "/home/user/.codex/sessions",
        ] {
            let path = format!("{root}/2026/09/21/rollout-2026-09-21T10-00-00-{THREAD}.jsonl");
            assert_eq!(codex_rollout_id(&path), Some(THREAD));
        }
        for path in [
            format!("/sessions/rollout-{THREAD}.jsonl"),
            format!("/sessions/rollout-2026-09-21-{THREAD}extra.jsonl"),
            "/sessions/x.jsonl".to_owned(),
        ] {
            assert_eq!(codex_rollout_id(&path), None, "{path}");
        }
    }
}
