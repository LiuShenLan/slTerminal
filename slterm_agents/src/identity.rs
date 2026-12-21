use crate::catalog::{HistoryAdapter, HooksAdapter};

/// slTerminal 能作为一等终端负载识别的 AI 客户端。
/// slug 是跨域身份事实单源：hook 事件 source、设置页、恢复命令、目录表全部
/// 消费 slug，禁止第二份枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
    Gemini,
    Aider,
    Amp,
    OpenCode,
    Copilot,
    Cursor,
    Goose,
    Droid,
    Pi,
    Auggie,
    Hermes,
    Vibe,
    Antigravity,
    Grok,
    Qwen,
    OhMyPi,
    Cline,
    Devin,
    Kimi,
    Kiro,
    Kilo,
    Qoder,
    Maki,
    Trae,
    CodeBuddy,
}

/// 可执行名归一：去引号、取最后一段、小写并剥离常见脚本扩展名。
pub fn normalized_program_name(raw: &str) -> String {
    let raw = raw
        .trim()
        .trim_matches(['"', '\''])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".ps1", ".com", ".js"]
        .into_iter()
        .find_map(|suffix| raw.strip_suffix(suffix))
        .unwrap_or(&raw)
        .to_owned()
}

/// 单个内置 Agent 的全部身份事实，单表驱动 slug／显示名／别名／恢复命令与目录字段。
pub(crate) struct AgentRow {
    pub(crate) kind: AgentKind,
    pub(crate) slug: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) aliases: &'static [&'static str],
    /// resume/fork 命令的（前缀, 后缀）；None 表示该 CLI 无此能力。
    pub(crate) resume: Option<(&'static str, &'static str)>,
    pub(crate) fork: Option<(&'static str, &'static str)>,
    pub(crate) builtin_command: &'static str,
    pub(crate) history_adapter: Option<HistoryAdapter>,
    pub(crate) hooks_adapter: Option<HooksAdapter>,
    pub(crate) default_root: Option<&'static str>,
    pub(crate) root_id: &'static str,
}

macro_rules! agent_row {
    ($kind:ident, $slug:literal, $display:literal, $aliases:expr, $resume:expr, $fork:expr,
     $builtin:literal, $history:expr, $hooks:expr, $root:expr, $uuid:literal) => {
        AgentRow {
            kind: AgentKind::$kind,
            slug: $slug,
            display_name: $display,
            aliases: &$aliases,
            resume: $resume,
            fork: $fork,
            builtin_command: $builtin,
            history_adapter: $history,
            hooks_adapter: $hooks,
            default_root: $root,
            root_id: $uuid,
        }
    };
}

#[rustfmt::skip]
const TABLE: [AgentRow; 27] = [
    agent_row!(Claude, "claude", "Claude Code", ["claude", "claude-code"], Some(("claude --resume ", "")), Some(("claude --resume ", " --fork-session")), "claude", Some(HistoryAdapter::Claude), Some(HooksAdapter::Claude), Some(".claude"), "019b76da-a800-7000-803c-0f1e69784b5a"),
    agent_row!(Codex, "codex", "Codex", ["codex", "codex-cli"], Some(("codex resume ", "")), Some(("codex fork ", "")), "codex", Some(HistoryAdapter::Codex), Some(HooksAdapter::Codex), Some(".codex"), "019b76da-a801-7007-811d-6c7f4e59a8bb"),
    agent_row!(Gemini, "gemini", "Gemini", ["gemini", "gemini-cli"], Some(("gemini --resume ", "")), None, "gemini", None, None, Some(".gemini"), "019b76da-a802-700e-8272-4d5cafbe8998"),
    agent_row!(Aider, "aider", "Aider", ["aider", "aider-chat"], None, None, "aider", None, None, Some(".aider"), "019b76da-a803-7015-8353-a2bd8c9feef9"),
    agent_row!(Amp, "amp", "Amp", ["amp", "amp-local"], Some(("amp threads continue ", "")), None, "amp", None, None, Some(".config/amp"), "019b76da-a804-701c-84b0-8392edfccfde"),
    agent_row!(OpenCode, "opencode", "OpenCode", ["opencode", "open-code"], Some(("opencode --session ", "")), Some(("opencode --session ", " --fork")), "opencode", None, Some(HooksAdapter::OpenCode), Some(".config/opencode"), "019b76da-a805-7023-8591-e0f3c2dd2c3f"),
    agent_row!(Copilot, "copilot", "GitHub Copilot", ["copilot", "github-copilot", "ghcs"], Some(("copilot --resume ", "")), None, "copilot", None, Some(HooksAdapter::Copilot), Some(".copilot"), "019b76da-a806-702a-86f6-c1d023320d1c"),
    agent_row!(Cursor, "cursor", "Cursor Agent", ["agent", "cursor", "cursor-agent"], Some(("agent --resume=", "")), None, "agent", None, Some(HooksAdapter::Cursor), Some(".cursor"), "019b76da-a807-7031-87d7-26310013627d"),
    agent_row!(Goose, "goose", "Goose", ["goose"], None, None, "goose", None, None, Some("AppData/Roaming/Block/goose/config"), "019b76da-a808-7038-8834-071661704352"),
    agent_row!(Droid, "droid", "Droid", ["droid"], None, None, "droid", None, None, Some(".factory"), "019b76da-a809-703f-8915-64774651a0b3"),
    agent_row!(Pi, "pi", "Pi", ["pi"], Some(("pi --session ", "")), Some(("pi --fork ", "")), "pi", None, Some(HooksAdapter::Pi), Some(".pi/agent"), "019b76da-a80a-7046-8a6a-4554a7b68190"),
    agent_row!(Auggie, "auggie", "Auggie", ["auggie"], None, None, "auggie", None, None, Some(".augment"), "019b76da-a80b-704d-8b4b-5ab58497e6f1"),
    agent_row!(Hermes, "hermes", "Hermes", ["hermes", "hermes-agent"], None, None, "hermes", None, None, Some(".hermes"), "019b76da-a80c-7054-8ca8-bb8ae5f4c7d6"),
    agent_row!(Vibe, "vibe", "Vibe", ["vibe", "vibe-acp"], None, None, "vibe", None, None, Some(".vibe"), "019b76da-a80d-705b-8d89-98ebfad52437"),
    agent_row!(Antigravity, "antigravity", "Antigravity", ["agy", "antigravity", "antigravity-cli"], None, None, "agy", None, None, Some(".gemini/antigravity-cli"), "019b76da-a80e-7062-8eee-f9c8db2a0514"),
    agent_row!(Grok, "grok", "Grok", ["grok", "grok-cli", "grok-build"], Some(("grok --resume ", "")), Some(("grok --resume ", " --fork-session")), "grok", None, Some(HooksAdapter::Grok), Some(".grok"), "019b76da-a80f-7069-8fcf-de29380b1a75"),
    agent_row!(Qwen, "qwen", "Qwen Code", ["qwen", "qwen-code"], None, None, "qwen", None, None, Some(".qwen"), "019b76da-a810-7070-902c-3f0e19687b4a"),
    agent_row!(OhMyPi, "omp", "Oh My Pi", ["omp", "oh-my-pi"], Some(("omp --resume ", "")), Some(("omp --fork ", "")), "omp", None, Some(HooksAdapter::OhMyPi), Some(".omp"), "019b76da-a811-7077-910d-1c6f7e4958ab"),
    agent_row!(Cline, "cline", "Cline", ["cline"], None, None, "cline", None, None, Some(".cline"), "019b76da-a812-707e-9262-7d4c5faeb988"),
    agent_row!(Devin, "devin", "Devin", ["devin", "devin-cli"], None, None, "devin", None, None, Some("AppData/Roaming/devin"), "019b76da-a813-7085-9343-52adbc8f9ee9"),
    agent_row!(Kimi, "kimi", "Kimi Code", ["kimi", "kimi-code"], Some(("kimi --session ", "")), Some(("kimi --fork ", "")), "kimi", None, Some(HooksAdapter::Kimi), Some(".kimi-code"), "019b76da-a814-708c-94a0-b3829decffce"),
    agent_row!(Kiro, "kiro", "Kiro", ["kiro", "kiro-cli"], None, None, "kiro", None, None, Some(".kiro"), "019b76da-a815-7093-9581-90e3f2cddc2f"),
    agent_row!(Kilo, "kilo", "Kilo Code", ["kilo", "kilo-code"], None, None, "kilo", None, None, Some(".config/kilo"), "019b76da-a816-709a-96e6-f1c0d3223d0c"),
    agent_row!(Qoder, "qodercli", "Qoder", ["qodercli", "qoderclicn", "qoder", "qodercn"], None, None, "qodercli", None, None, Some(".qoder"), "019b76da-a817-70a1-97c7-d6213003126d"),
    agent_row!(Maki, "maki", "Maki", ["maki"], None, None, "maki", None, None, Some("AppData/Roaming/maki"), "019b76da-a818-70a8-9824-370611607342"),
    agent_row!(Trae, "trae-cli", "Trae CLI", ["trae-cli"], None, None, "trae-cli", None, None, Some(".trae"), "019b76da-a819-70af-9905-1467764150a3"),
    agent_row!(CodeBuddy, "codebuddy", "CodeBuddy Code", ["codebuddy", "cbc", "codebuddy-code", "codebuddy-lowmem"], None, None, "codebuddy", None, None, Some(".codebuddy"), "019b76da-a81a-70b6-9a1a-754457a6b180"),
];

impl AgentKind {
    pub const ALL: [Self; 27] = [
        Self::Claude,
        Self::Codex,
        Self::Gemini,
        Self::Aider,
        Self::Amp,
        Self::OpenCode,
        Self::Copilot,
        Self::Cursor,
        Self::Goose,
        Self::Droid,
        Self::Pi,
        Self::Auggie,
        Self::Hermes,
        Self::Vibe,
        Self::Antigravity,
        Self::Grok,
        Self::Qwen,
        Self::OhMyPi,
        Self::Cline,
        Self::Devin,
        Self::Kimi,
        Self::Kiro,
        Self::Kilo,
        Self::Qoder,
        Self::Maki,
        Self::Trae,
        Self::CodeBuddy,
    ];

    pub(crate) fn row(self) -> &'static AgentRow {
        &TABLE[self as usize]
    }

    pub fn slug(self) -> &'static str {
        self.row().slug
    }

    pub fn display_name(self) -> &'static str {
        self.row().display_name
    }

    pub fn label(self) -> &'static str {
        self.slug()
    }

    /// 进程识别与设置页可执行文件发现共用同一组官方/兼容名称。
    pub fn aliases(self) -> &'static [&'static str] {
        self.row().aliases
    }

    /// 可执行名/程序标签归一为规范客户端身份。
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = normalized_program_name(raw);
        Self::ALL
            .into_iter()
            .find(|agent| agent.aliases().contains(&normalized.as_str()))
    }

    /// shell 安全的 resume 命令。session id 是不可信的 hook/文件输入，形状不
    /// 合法时返回 `None` 而不是加引号硬拼。
    pub fn resume_command(self, session_id: &str) -> Option<String> {
        valid_session_id(session_id)?;
        let (prefix, suffix) = self.row().resume?;
        Some(format!("{prefix}{session_id}{suffix}"))
    }

    /// shell 安全的 fork 命令，仅覆盖有实测 fork 语法的客户端。
    pub fn fork_command(self, session_id: &str) -> Option<String> {
        valid_session_id(session_id)?;
        let (prefix, suffix) = self.row().fork?;
        Some(format!("{prefix}{session_id}{suffix}"))
    }
}

pub(crate) fn valid_session_id(id: &str) -> Option<()> {
    (!id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then_some(())
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn aliases_resolve_to_canonical_agents() {
        assert_eq!(
            AgentKind::parse(r"C:\tools\CLAUDE.EXE"),
            Some(AgentKind::Claude)
        );
        assert_eq!(AgentKind::parse("cursor-agent"), Some(AgentKind::Cursor));
        assert_eq!(AgentKind::parse("grok-cli.cmd"), Some(AgentKind::Grok));
        assert_eq!(AgentKind::parse("cargo"), None);
    }

    #[test]
    fn normalized_program_name_matches_agent_parse_inputs() {
        assert_eq!(
            normalized_program_name(r#""C:\Tools\CLAUDE.EXE""#),
            "claude"
        );
        assert_eq!(normalized_program_name("cursor-agent.cmd"), "cursor-agent");
        assert_eq!(normalized_program_name("grok-cli.cmd"), "grok-cli");
        assert_eq!(normalized_program_name("cargo"), "cargo");
    }

    #[test]
    fn all_twenty_seven_agents_are_registered_once() {
        assert_eq!(AgentKind::ALL.len(), 27);
        let mut slugs: Vec<&str> = AgentKind::ALL.iter().map(|agent| agent.slug()).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), 27, "slug 是跨域身份事实单源，不许撞名");
    }

    #[test]
    fn every_registered_agent_parses_its_slug_and_aliases() {
        for agent in AgentKind::ALL {
            assert_eq!(AgentKind::parse(agent.slug()), Some(agent));
            for alias in agent.aliases() {
                assert_eq!(
                    AgentKind::parse(alias),
                    Some(agent),
                    "{} alias {alias}",
                    agent.slug()
                );
            }
        }
    }

    #[test]
    fn trae_cli_identity_does_not_guess_session_commands() {
        for command in ["trae-cli", r"C:\tools\TRAE-CLI.EXE", "/usr/bin/trae-cli"] {
            assert_eq!(AgentKind::parse(command), Some(AgentKind::Trae));
        }
        assert_eq!(AgentKind::parse("trae-cli-helper"), None);
        assert_eq!(AgentKind::Trae.resume_command("session-1"), None);
        assert_eq!(AgentKind::Trae.fork_command("session-1"), None);
    }

    #[test]
    fn codebuddy_entry_points_identify_the_cli_without_claiming_its_helper() {
        for command in [
            "codebuddy",
            "cbc",
            "codebuddy-code",
            "codebuddy-lowmem",
            r"C:\tools\CODEBUDDY.CMD",
            "/usr/bin/cbc",
        ] {
            assert_eq!(
                AgentKind::parse(command),
                Some(AgentKind::CodeBuddy),
                "{command}"
            );
        }
        assert_eq!(AgentKind::parse("cbc-prewarm"), None);
        assert_eq!(AgentKind::parse("codebuddy-helper"), None);
        assert_eq!(AgentKind::CodeBuddy.resume_command("session-1"), None);
        assert_eq!(AgentKind::CodeBuddy.fork_command("session-1"), None);
    }

    #[test]
    fn commands_are_exact_and_injection_safe() {
        assert_eq!(
            AgentKind::Claude.resume_command("abc-123").as_deref(),
            Some("claude --resume abc-123")
        );
        assert_eq!(
            AgentKind::Codex.fork_command("abc-123").as_deref(),
            Some("codex fork abc-123")
        );
        assert_eq!(
            AgentKind::OpenCode.fork_command("abc-123").as_deref(),
            Some("opencode --session abc-123 --fork")
        );
        assert_eq!(
            AgentKind::Cursor.resume_command("abc-123").as_deref(),
            Some("agent --resume=abc-123")
        );
        assert_eq!(
            AgentKind::Pi.fork_command("abc-123").as_deref(),
            Some("pi --fork abc-123")
        );
        assert_eq!(
            AgentKind::OhMyPi.resume_command("abc-123").as_deref(),
            Some("omp --resume abc-123")
        );
        assert_eq!(
            AgentKind::Kimi.resume_command("abc-123").as_deref(),
            Some("kimi --session abc-123")
        );
        assert_eq!(
            AgentKind::Kimi.fork_command("abc-123").as_deref(),
            Some("kimi --fork abc-123")
        );
        assert_eq!(AgentKind::Claude.resume_command("x; calc"), None);
        assert_eq!(AgentKind::Aider.resume_command("abc"), None);
    }

    #[test]
    fn session_ids_never_render_as_cli_options() {
        for agent in AgentKind::ALL {
            for hostile in ["--dangerously-skip-permissions", "-x", "--yolo", "-"] {
                assert_eq!(agent.resume_command(hostile), None, "{agent:?} resume");
                assert_eq!(agent.fork_command(hostile), None, "{agent:?} fork");
            }
        }
        assert_eq!(
            AgentKind::Claude.resume_command("abc-123").as_deref(),
            Some("claude --resume abc-123")
        );
    }
}
