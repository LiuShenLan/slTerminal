//! 每 CLI 的 hook 接入偏好段。缺键继承全局兜底开关,全部挂在
//! settings.json 的 `agent_hooks` 段内(段嵌套形态)。
//!
//! 安装权威(`ensure_*_hooks` 族)读 `enabled` 做接入/卸载决策;
//! 值形态 = 真布尔(不再是 txt 时代的 "1"/"0" 字符串)。

use crate::RawSettings;

macro_rules! agent_hook_table {
    ($($variant:ident => ($settings_key:literal, $slug:literal, $label:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum AgentHook {
            $( $variant, )+
        }

        impl AgentHook {
            pub const ALL: [Self; [$(stringify!($variant)),+].len()] = [ $( Self::$variant, )+ ];

            const fn fields(self) -> (&'static str, &'static str, &'static str) {
                match self {
                    $( Self::$variant => ($settings_key, $slug, $label), )+
                }
            }

            pub const fn settings_key(self) -> &'static str {
                self.fields().0
            }

            /// 稳定 CLI slug（与 `AgentKind` 的持久 slug 同形）。
            pub const fn slug(self) -> &'static str {
                self.fields().1
            }

            /// 设置页短显示名；不得用作身份。
            pub const fn label(self) -> &'static str {
                self.fields().2
            }

            /// slug → 设置域 hook 身份；未知 slug 返回 None。
            pub fn from_slug(slug: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|agent| agent.slug() == slug)
            }
        }
    };
}

agent_hook_table! {
    Claude => ("slterm_ai_hooks_claude", "claude", "Claude"),
    Codex => ("slterm_ai_hooks_codex", "codex", "Codex"),
    OpenCode => ("slterm_ai_hooks_opencode", "opencode", "OpenCode"),
    Pi => ("slterm_ai_hooks_pi", "pi", "Pi"),
    Copilot => ("slterm_ai_hooks_copilot", "copilot", "Copilot"),
    Grok => ("slterm_ai_hooks_grok", "grok", "Grok"),
    OhMyPi => ("slterm_ai_hooks_omp", "omp", "Oh My Pi"),
    Cursor => ("slterm_ai_hooks_cursor", "cursor", "Cursor"),
    Kimi => ("slterm_ai_hooks_kimi", "kimi", "Kimi"),
}

impl AgentHook {
    /// 默认仅开启。
    pub const DEFAULT: [Self; 2] = [Self::Claude, Self::Codex];

    /// 全局兜底键(历史全局开关语义,挂 agent_hooks 段内)。
    pub const GLOBAL_SETTINGS_KEY: &'static str = "slterm_ai_hooks";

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
