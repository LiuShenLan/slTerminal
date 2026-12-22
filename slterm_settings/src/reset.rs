//! 恢复默认设置的纯值投影：从原始值树删除注册表 resettable 键。
//! 未知键、用户手改段与授权类选择(agent_hooks 段)原样保留；备份、原子写与
//! 审计归 application 的设置写通道。
//!
//! 覆盖对账由 `keys` 注册表测试机械保证:from_raw 消费键集与 resettable
//! 集合全等,新增键忘了登记即红。

use std::io;

use crate::json::Value;
use crate::keys;

/// 纯函数:删除全部 resettable 已知键(段内移除),未知段/未知键/
/// agent_hooks 授权选择原样保留。段骨架保留(空段是「用户曾有过设置」
/// 的无害痕迹)。非对象根视为损坏文档，拒绝投影。
pub fn default_settings_tree(tree: &Value) -> io::Result<Value> {
    if !matches!(tree, Value::Object(_)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "设置文档根必须是对象",
        ));
    }
    let mut restored = tree.clone();
    for def in keys::KEYS.iter().filter(|def| def.resettable) {
        if let Some(section) = restored
            .object_mut()
            .and_then(|members| {
                members
                    .iter_mut()
                    .find(|(name, _)| name == def.domain.segment())
                    .map(|(_, value)| value)
            })
            .and_then(|section| section.object_mut())
        {
            section.retain(|(name, _)| name != def.key);
        }
    }
    // 退休键不再登记；恢复默认仍显式删除，避免旧值长期遗留。
    for (segment, key) in keys::RETIRED_KEYS {
        if let Some(section) = restored
            .object_mut()
            .and_then(|members| {
                members
                    .iter_mut()
                    .find(|(name, _)| name == segment)
                    .map(|(_, value)| value)
            })
            .and_then(|section| section.object_mut())
        {
            section.retain(|(name, _)| name != key);
        }
    }
    Ok(restored)
}

#[cfg(test)]
mod reset_tests {
    use super::*;
    use crate::json;
    use crate::{AgentHook, RawSettings, RuntimeSettings};

    fn raw(value: &Value) -> RawSettings {
        RawSettings::from_json_bytes(json::to_string_pretty(value).as_bytes())
    }

    /// 恢复默认同时删除已退休键，但保留真正未知的用户键。
    #[test]
    fn reset_removes_retired_ui_keys_and_keeps_unknown() {
        let tree = json::parse(
            br#"{
  "appearance": {"ui_font_family": "Arial", "ui_font_size": 18, "user_custom": 7},
  "interaction": {"ctrl_wheel_font_zoom": false, "ghost": false, "learn_commands": false}
}"#,
        )
        .unwrap();
        let mut restored = default_settings_tree(&tree).unwrap();
        let appearance = restored
            .object_mut()
            .and_then(|members| members.iter().find(|(name, _)| name == "appearance"))
            .map(|(_, value)| value)
            .unwrap();
        assert_eq!(appearance.get("ui_font_family"), None);
        assert_eq!(appearance.get("ui_font_size"), None);
        assert_eq!(
            appearance.get("user_custom"),
            Some(&Value::Number(7.0)),
            "未知用户键必须保留"
        );
        let interaction = restored
            .object_mut()
            .and_then(|members| members.iter().find(|(name, _)| name == "interaction"))
            .map(|(_, value)| value)
            .unwrap();
        assert_eq!(interaction.get("ctrl_wheel_font_zoom"), None);
        assert_eq!(interaction.get("ghost"), None);
        assert_eq!(interaction.get("learn_commands"), None);
    }

    #[test]
    fn reset_removes_known_keys_and_keeps_unknown_and_authorized_data() {
        let tree = json::parse(
            br##"{
  "appearance": {
    "theme": "Nord",
    "background_image": "C:/wallpapers/night.png",
    "background": "#101216",
    "custom_theme": "my-night",
    "font_size": 18
  },
  "scrolling": {
    "scrollback_lines": 100000,
    "scroll_speed": 4.0
  },
  "agent_hooks": {
    "slterm_ai_hooks": false,
    "slterm_ai_hooks_grok": true
  },
  "handmade_section": {
    "note": "keep"
  },
  "keybind": [
    { "combo": "ctrl+x", "action": "cut" }
  ]
}
"##,
        )
        .unwrap();
        let restored = default_settings_tree(&tree).unwrap();
        let settings = RuntimeSettings::from_raw(&raw(&restored));
        let defaults = RuntimeSettings::from_raw(&RawSettings::default());
        assert_eq!(settings.theme, defaults.theme);
        assert_eq!(settings.scrollback_lines, 10_000);
        assert_eq!(settings.scroll_speed, 1.0);
        assert_eq!(
            restored.get("appearance").unwrap().get("custom_theme"),
            None,
            "退休主题键必须随恢复默认移除"
        );
        assert_eq!(
            restored.get("appearance").unwrap().get("background_image"),
            None,
            "退休外观键必须随恢复默认移除"
        );
        assert_eq!(settings.font_size_px, None);
        // 授权类选择原样保留(resettable=false)。
        let hooks = restored.get("agent_hooks").unwrap();
        assert_eq!(hooks.get("slterm_ai_hooks").unwrap().as_bool(), Some(false));
        assert_eq!(
            hooks.get("slterm_ai_hooks_grok").unwrap().as_bool(),
            Some(true)
        );
        // 未知段与域外段原样保留。
        assert_eq!(
            restored
                .get("handmade_section")
                .unwrap()
                .get("note")
                .unwrap()
                .as_str(),
            Some("keep")
        );
        assert!(matches!(restored.get("keybind"), Some(Value::Array(_))));
    }

    #[test]
    fn reset_preserves_every_hooks_authorization_choice() {
        let tree = json::parse(
            br#"{"agent_hooks": {
                "slterm_ai_hooks": false,
                "slterm_ai_hooks_claude": false,
                "slterm_ai_hooks_codex": true,
                "slterm_ai_hooks_grok": true
            }}"#,
        )
        .unwrap();
        let before = raw(&tree);
        let after = raw(&default_settings_tree(&tree).unwrap());
        for agent in AgentHook::ALL {
            assert_eq!(agent.enabled(&before), agent.enabled(&after), "{agent:?}");
        }
    }

    #[test]
    fn reset_rejects_non_object_root() {
        for literal in ["[1, 2, 3]", "null", "\"text\"", "42"] {
            let tree = json::parse(literal.as_bytes()).unwrap();
            let error = default_settings_tree(&tree).expect_err("非对象根必须拒绝");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{literal}");
        }
    }
}
