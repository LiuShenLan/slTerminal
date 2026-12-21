//! AgentCatalog 统一目录：每个 CLI 的内置命令、历史适配器与 Hooks 适配器标识。
//!
//! slug、显示名与别名仍由 [`AgentKind`] 提供；本模块只声明跨域消费的目录事实，
//! 让 UI、恢复流程与 Runtime 共用同一张表而不是各自维护 CLI 清单。

use crate::identity::AgentKind;
use slterm_settings::AgentRootId;

/// 原生历史适配器标识：只有声明适配器的 CLI 才允许展示扫描记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HistoryAdapter {
    Claude,
    Codex,
}

/// Hooks 适配器标识：对应已声明的 CLI 注入适配（见 `design/hooks.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HooksAdapter {
    Claude,
    Codex,
    OpenCode,
    Cursor,
    Kimi,
    Pi,
    OhMyPi,
    Copilot,
    Grok,
}

/// 目录条目：只承载 [`AgentKind`] 之外的跨域事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentCatalogEntry {
    pub kind: AgentKind,
    /// 启动 CLI 的官方入口名；必须属于该 kind 已声明的别名。
    pub builtin_command: &'static str,
    pub history_adapter: Option<HistoryAdapter>,
    pub hooks_adapter: Option<HooksAdapter>,
    /// 内置 AgentRoot 相对 home 的路径；沙箱放行集与设置页目录表共用此值。
    pub default_root: Option<&'static str>,
}

impl AgentKind {
    /// 目录条目：全表显式声明，slug 改动不会静默改变启动命令、适配能力或默认根。
    pub fn catalog(self) -> AgentCatalogEntry {
        let row = self.row();
        AgentCatalogEntry {
            kind: row.kind,
            builtin_command: row.builtin_command,
            history_adapter: row.history_adapter,
            hooks_adapter: row.hooks_adapter,
            default_root: row.default_root,
        }
    }

    /// 内置 AgentRoot 的稳定身份；固定 UUIDv7 表，跨重启不变。
    pub fn builtin_root_id(self) -> AgentRootId {
        self.row()
            .root_id
            .parse()
            .expect("内置根身份必须是合法 UUIDv7")
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentKind, HistoryAdapter, HooksAdapter};

    /// 每个 CLI 恰好一个目录条目，slug 在全表唯一。
    #[test]
    fn catalog_covers_every_agent_kind() {
        let mut slugs = std::collections::HashSet::new();
        for kind in AgentKind::ALL {
            let entry = kind.catalog();
            assert_eq!(entry.kind, kind);
            assert!(
                slugs.insert(entry.kind.slug()),
                "slug 必须唯一：{}",
                entry.kind.slug()
            );
        }
        assert_eq!(slugs.len(), AgentKind::ALL.len());
    }

    /// 内置命令与别名共享 Windows 大小写规则的唯一命名空间，且别名形状合法。
    #[test]
    fn catalog_alias_namespace_is_unique_and_valid() {
        let mut owners = std::collections::HashMap::new();
        for kind in AgentKind::ALL {
            for name in std::iter::once(kind.slug()).chain(kind.aliases().iter().copied()) {
                assert!(!name.is_empty(), "{kind:?} 存在空名称");
                assert!(name.len() <= 32, "{name} 超过 32 字符");
                assert!(!name.starts_with('-'), "{name} 不得以 - 开头");
                assert!(
                    !name
                        .chars()
                        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '`')),
                    "{name} 含空白、引号或反引号"
                );
                if let Some(previous) = owners.insert(name.to_ascii_lowercase(), kind) {
                    assert_eq!(
                        previous, kind,
                        "别名 {name} 跨 CLI 冲突：{previous:?} 与 {kind:?}"
                    );
                }
            }
        }
    }

    /// 启动命令必须是该 CLI 已声明的官方别名，不引入第二套可执行名。
    #[test]
    fn catalog_builtin_command_is_declared_alias() {
        for kind in AgentKind::ALL {
            let entry = kind.catalog();
            assert!(
                kind.aliases().contains(&entry.builtin_command),
                "{kind:?} 的内置命令不属于官方别名：{}",
                entry.builtin_command
            );
        }
    }

    /// 内置 AgentRoot 相对 home 的路径是安全边界（沙箱放行集），逐项钉死。
    #[test]
    fn catalog_default_roots_are_pinned() {
        let expected = [
            ("claude", ".claude"),
            ("codex", ".codex"),
            ("gemini", ".gemini"),
            ("aider", ".aider"),
            ("amp", ".config/amp"),
            ("opencode", ".config/opencode"),
            ("copilot", ".copilot"),
            ("cursor", ".cursor"),
            ("goose", "AppData/Roaming/Block/goose/config"),
            ("droid", ".factory"),
            ("pi", ".pi/agent"),
            ("auggie", ".augment"),
            ("hermes", ".hermes"),
            ("vibe", ".vibe"),
            ("antigravity", ".gemini/antigravity-cli"),
            ("grok", ".grok"),
            ("qwen", ".qwen"),
            ("omp", ".omp"),
            ("cline", ".cline"),
            ("devin", "AppData/Roaming/devin"),
            ("kimi", ".kimi-code"),
            ("kiro", ".kiro"),
            ("kilo", ".config/kilo"),
            ("qodercli", ".qoder"),
            ("maki", "AppData/Roaming/maki"),
            ("trae-cli", ".trae"),
            ("codebuddy", ".codebuddy"),
        ];
        let actual = AgentKind::ALL
            .into_iter()
            .map(|kind| (kind.slug(), kind.catalog().default_root))
            .collect::<Vec<_>>();
        assert_eq!(actual.len(), expected.len());
        for ((slug, root), (expected_slug, expected_root)) in actual.iter().zip(expected) {
            assert_eq!(*slug, expected_slug);
            assert_eq!(*root, Some(expected_root), "{slug} 默认根被意外改动");
        }
    }

    /// 内置 AgentRoot 身份全表唯一且为合法 UUIDv7；跨重启稳定。
    #[test]
    fn catalog_builtin_root_ids_are_unique_v7() {
        let mut seen = std::collections::HashSet::new();
        for kind in AgentKind::ALL {
            let id = kind.builtin_root_id();
            assert_eq!(id.as_bytes()[6] >> 4, 7, "{kind:?} 内置根身份不是 UUIDv7");
            assert!(seen.insert(id), "{kind:?} 内置根身份重复");
        }
        assert_eq!(seen.len(), AgentKind::ALL.len());
    }

    /// 历史适配器只接入 Claude／Codex；Hooks 适配器与 slterm_hook 能力集一致。
    #[test]
    fn catalog_declares_history_and_hooks_adapters() {
        for kind in AgentKind::ALL {
            let entry = kind.catalog();
            let has_history = matches!(kind, AgentKind::Claude | AgentKind::Codex);
            assert_eq!(
                entry.history_adapter.is_some(),
                has_history,
                "{kind:?} 历史适配器声明与接入清单不符"
            );
            if has_history {
                assert!(matches!(
                    entry.history_adapter,
                    Some(HistoryAdapter::Claude | HistoryAdapter::Codex)
                ));
            }
            let has_hooks = matches!(
                kind,
                AgentKind::Claude
                    | AgentKind::Codex
                    | AgentKind::OpenCode
                    | AgentKind::Cursor
                    | AgentKind::Kimi
                    | AgentKind::Pi
                    | AgentKind::OhMyPi
                    | AgentKind::Copilot
                    | AgentKind::Grok
            );
            assert_eq!(
                entry.hooks_adapter.is_some(),
                has_hooks,
                "{kind:?} Hooks 适配器声明与注入适配清单不符"
            );
            if has_hooks {
                assert!(matches!(
                    entry.hooks_adapter,
                    Some(
                        HooksAdapter::Claude
                            | HooksAdapter::Codex
                            | HooksAdapter::OpenCode
                            | HooksAdapter::Cursor
                            | HooksAdapter::Kimi
                            | HooksAdapter::Pi
                            | HooksAdapter::OhMyPi
                            | HooksAdapter::Copilot
                            | HooksAdapter::Grok
                    )
                ));
            }
        }
    }

    /// 全表身份快照：slug、显示名、别名、resume/fork 模板、目录与根身份逐字保真。
    #[test]
    fn identity_table_snapshot_is_pinned_for_every_agent() {
        use std::fmt::Write as _;

        let mut actual = String::new();
        for kind in AgentKind::ALL {
            let entry = kind.catalog();
            writeln!(
                actual,
                "{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{}",
                kind.slug(),
                kind.display_name(),
                kind.aliases().join(","),
                kind.resume_command("sid").unwrap_or_default(),
                kind.fork_command("sid").unwrap_or_default(),
                entry.builtin_command,
                entry.history_adapter,
                entry.hooks_adapter,
                entry.default_root,
                kind.builtin_root_id(),
            )
            .unwrap();
        }
        let expected = r#"claude|Claude Code|claude,claude-code|claude --resume sid|claude --resume sid --fork-session|claude|Some(Claude)|Some(Claude)|Some(".claude")|019b76da-a800-7000-803c-0f1e69784b5a
codex|Codex|codex,codex-cli|codex resume sid|codex fork sid|codex|Some(Codex)|Some(Codex)|Some(".codex")|019b76da-a801-7007-811d-6c7f4e59a8bb
gemini|Gemini|gemini,gemini-cli|gemini --resume sid||gemini|None|None|Some(".gemini")|019b76da-a802-700e-8272-4d5cafbe8998
aider|Aider|aider,aider-chat|||aider|None|None|Some(".aider")|019b76da-a803-7015-8353-a2bd8c9feef9
amp|Amp|amp,amp-local|amp threads continue sid||amp|None|None|Some(".config/amp")|019b76da-a804-701c-84b0-8392edfccfde
opencode|OpenCode|opencode,open-code|opencode --session sid|opencode --session sid --fork|opencode|None|Some(OpenCode)|Some(".config/opencode")|019b76da-a805-7023-8591-e0f3c2dd2c3f
copilot|GitHub Copilot|copilot,github-copilot,ghcs|copilot --resume sid||copilot|None|Some(Copilot)|Some(".copilot")|019b76da-a806-702a-86f6-c1d023320d1c
cursor|Cursor Agent|agent,cursor,cursor-agent|agent --resume=sid||agent|None|Some(Cursor)|Some(".cursor")|019b76da-a807-7031-87d7-26310013627d
goose|Goose|goose|||goose|None|None|Some("AppData/Roaming/Block/goose/config")|019b76da-a808-7038-8834-071661704352
droid|Droid|droid|||droid|None|None|Some(".factory")|019b76da-a809-703f-8915-64774651a0b3
pi|Pi|pi|pi --session sid|pi --fork sid|pi|None|Some(Pi)|Some(".pi/agent")|019b76da-a80a-7046-8a6a-4554a7b68190
auggie|Auggie|auggie|||auggie|None|None|Some(".augment")|019b76da-a80b-704d-8b4b-5ab58497e6f1
hermes|Hermes|hermes,hermes-agent|||hermes|None|None|Some(".hermes")|019b76da-a80c-7054-8ca8-bb8ae5f4c7d6
vibe|Vibe|vibe,vibe-acp|||vibe|None|None|Some(".vibe")|019b76da-a80d-705b-8d89-98ebfad52437
antigravity|Antigravity|agy,antigravity,antigravity-cli|||agy|None|None|Some(".gemini/antigravity-cli")|019b76da-a80e-7062-8eee-f9c8db2a0514
grok|Grok|grok,grok-cli,grok-build|grok --resume sid|grok --resume sid --fork-session|grok|None|Some(Grok)|Some(".grok")|019b76da-a80f-7069-8fcf-de29380b1a75
qwen|Qwen Code|qwen,qwen-code|||qwen|None|None|Some(".qwen")|019b76da-a810-7070-902c-3f0e19687b4a
omp|Oh My Pi|omp,oh-my-pi|omp --resume sid|omp --fork sid|omp|None|Some(OhMyPi)|Some(".omp")|019b76da-a811-7077-910d-1c6f7e4958ab
cline|Cline|cline|||cline|None|None|Some(".cline")|019b76da-a812-707e-9262-7d4c5faeb988
devin|Devin|devin,devin-cli|||devin|None|None|Some("AppData/Roaming/devin")|019b76da-a813-7085-9343-52adbc8f9ee9
kimi|Kimi Code|kimi,kimi-code|kimi --session sid|kimi --fork sid|kimi|None|Some(Kimi)|Some(".kimi-code")|019b76da-a814-708c-94a0-b3829decffce
kiro|Kiro|kiro,kiro-cli|||kiro|None|None|Some(".kiro")|019b76da-a815-7093-9581-90e3f2cddc2f
kilo|Kilo Code|kilo,kilo-code|||kilo|None|None|Some(".config/kilo")|019b76da-a816-709a-96e6-f1c0d3223d0c
qodercli|Qoder|qodercli,qoderclicn,qoder,qodercn|||qodercli|None|None|Some(".qoder")|019b76da-a817-70a1-97c7-d6213003126d
maki|Maki|maki|||maki|None|None|Some("AppData/Roaming/maki")|019b76da-a818-70a8-9824-370611607342
trae-cli|Trae CLI|trae-cli|||trae-cli|None|None|Some(".trae")|019b76da-a819-70af-9905-1467764150a3
codebuddy|CodeBuddy Code|codebuddy,cbc,codebuddy-code,codebuddy-lowmem|||codebuddy|None|None|Some(".codebuddy")|019b76da-a81a-70b6-9a1a-754457a6b180"#;
        assert_eq!(actual.trim_end(), expected);
    }
}
