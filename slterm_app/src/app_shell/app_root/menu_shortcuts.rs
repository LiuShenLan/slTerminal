//! 菜单标签的快捷键提示：有效绑定追加到文案末尾，解绑后只显示菜单文案。

use gpui::SharedString;

use super::command_registry::CommandId;
use super::keybind_config::KeybindConfig;
use super::settings_shortcuts_page::display_keystroke;
use crate::i18n::{Message, UiLanguage};

/// 菜单标签 = 文案 + 首个有效组合键；无有效绑定只返回文案。
pub(super) fn shortcut_label(
    language: UiLanguage,
    message: Message,
    keybinds: &KeybindConfig,
    id: CommandId,
) -> SharedString {
    let label = match keybinds
        .effective_combos(id)
        .first()
        .map(|combo| display_keystroke(combo))
    {
        Some(shortcut) => format!("{}    {shortcut}", language.text(message)),
        None => language.text(message).to_owned(),
    };
    SharedString::from(label)
}
