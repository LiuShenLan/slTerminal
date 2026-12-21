//! 每 CLI 的 hook 接入偏好段。缺键继承全局兜底开关,全部挂在
//! settings.json 的 `agent_hooks` 段内(段嵌套形态)。
//!
//! 安装权威(`ensure_*_hooks` 族)读 `enabled` 做接入/卸载决策;
//! 值形态 = 真布尔(不再是 txt 时代的 "1"/"0" 字符串)。

use crate::RawSettings;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentHook {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Copilot,
    Grok,
    OhMyPi,
    Cursor,
    Kimi,
}

impl AgentHook {
    /// 默认仅开启。
    pub const DEFAULT: [Self; 2] = [Self::Claude, Self::Codex];

    pub const ALL: [Self; 9] = [
        Self::Claude,
        Self::Codex,
        Self::OpenCode,
        Self::Pi,
        Self::Copilot,
        Self::Grok,
        Self::OhMyPi,
        Self::Cursor,
        Self::Kimi,
    ];

    /// 全局兜底键(历史全局开关语义,挂 agent_hooks 段内)。
    pub const GLOBAL_SETTINGS_KEY: &'static str = "slterm_ai_hooks";

    pub const fn settings_key(self) -> &'static str {
        match self {
            Self::Claude => "slterm_ai_hooks_claude",
            Self::Codex => "slterm_ai_hooks_codex",
            Self::OpenCode => "slterm_ai_hooks_opencode",
            Self::Pi => "slterm_ai_hooks_pi",
            Self::Copilot => "slterm_ai_hooks_copilot",
            Self::Grok => "slterm_ai_hooks_grok",
            Self::OhMyPi => "slterm_ai_hooks_omp",
            Self::Cursor => "slterm_ai_hooks_cursor",
            Self::Kimi => "slterm_ai_hooks_kimi",
        }
    }

    /// 稳定 CLI slug（与 `AgentKind` 的持久 slug 同形）。
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Copilot => "copilot",
            Self::Grok => "grok",
            Self::OhMyPi => "omp",
            Self::Cursor => "cursor",
            Self::Kimi => "kimi",
        }
    }

    /// 设置页短显示名；不得用作身份。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::Copilot => "Copilot",
            Self::Grok => "Grok",
            Self::OhMyPi => "Oh My Pi",
            Self::Cursor => "Cursor",
            Self::Kimi => "Kimi",
        }
    }

    /// slug → 设置域 hook 身份；未知 slug 返回 None。
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.slug() == slug)
    }

    /// 每 agent 独立键 → 全局键兜底 → 默认。
    pub fn enabled(self, raw: &RawSettings) -> bool {
        let legacy_default = Self::DEFAULT.contains(&self);
        raw.bool_on(self.settings_key())
            .unwrap_or_else(|| legacy_default && raw.bool_or_default(Self::GLOBAL_SETTINGS_KEY))
    }
}

#[cfg(test)]
mod agent_hooks_tests {
    use super::*;

    fn raw(text: &str) -> RawSettings {
        RawSettings::from_json_bytes(text.as_bytes())
    }

    #[test]
    fn individual_keys_override_and_fall_back_to_the_global_switch() {
        for agent in AgentHook::ALL {
            assert_eq!(
                agent.enabled(&RawSettings::default()),
                AgentHook::DEFAULT.contains(&agent)
            );
            assert!(!agent.enabled(&raw(r#"{"agent_hooks": {"slterm_ai_hooks": false}}"#)));
        }
        // 独立键优先于全局键;类型不符的键视为未设置。
        let settings = raw(r#"{"agent_hooks": {
                "slterm_ai_hooks": false,
                "slterm_ai_hooks_codex": true,
                "slterm_ai_hooks_kimi": "invalid"
            }}"#);
        assert!(AgentHook::Codex.enabled(&settings));
        assert!(!AgentHook::Claude.enabled(&settings));
        assert!(!AgentHook::Kimi.enabled(&settings), "类型不符回全局兜底");
    }
}
