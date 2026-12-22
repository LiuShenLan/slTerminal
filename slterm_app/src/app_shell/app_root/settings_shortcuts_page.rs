//! 设置中心快捷键页：目录行、录制、覆盖、解绑、冲突与坏值修复。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;

use super::command_registry::{CommandId, CommandRegistry, ShortcutGroup};
use super::keybind_config::{KeybindRecording, KeybindRuntime, RecordingError, display_keystroke};
use super::settings_overlay::SettingsView;
use super::settings_overlay::widgets;
use crate::i18n::Message;

const fn group_slug(group: ShortcutGroup) -> &'static str {
    match group {
        ShortcutGroup::Global => "global",
        ShortcutGroup::Terminal => "terminal",
        ShortcutGroup::Layout => "layout",
        ShortcutGroup::Sidebar => "sidebar",
        ShortcutGroup::Editor => "editor",
        ShortcutGroup::Files => "files",
    }
}

impl SettingsView {
    pub(super) fn render_shortcuts_page(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let runtime = cx
            .try_global::<KeybindRuntime>()
            .cloned()
            .unwrap_or_default();
        let recording = cx
            .try_global::<KeybindRecording>()
            .cloned()
            .unwrap_or_default();
        let theme = cx.theme().clone();
        let mut rows = div()
            .id("settings-shortcuts")
            .debug_selector(|| "settings-shortcuts".to_owned())
            .flex()
            .flex_col()
            .gap_3();

        let invalid = runtime.config.invalid();
        if !invalid.is_empty() {
            let mut repair = div()
                .id("settings-shortcut-repair")
                .debug_selector(|| "settings-shortcut-repair".to_owned())
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(ui::px(4.0))
                .border_1()
                .border_color(theme.danger)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(language.text(Message::SettingsShortcutsRepairInvalid)),
                );
            for (index, item) in invalid.iter().enumerate() {
                let (combo, action) = (item.combo.clone(), item.action.clone());
                let line = format!("{} · {}", display_keystroke(&combo), action);
                repair = repair.child(
                    div()
                        .id(("settings-shortcut-invalid", index))
                        .debug_selector(move || format!("settings-shortcut-invalid-{index}"))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_xs()
                        .child(line)
                        .child(
                            widgets::action_trigger(
                                cx,
                                format!("settings-shortcut-invalid-reset-{index}"),
                                language.text(Message::SettingsInteractionKeybindReset),
                                move |view, _window, cx| {
                                    cx.stop_propagation();
                                    view.remove_invalid_shortcut(&combo, &action, cx);
                                },
                            )
                            .px_1()
                            .text_xs()
                            .text_color(theme.primary)
                            .into_any_element(),
                        ),
                );
            }
            repair = repair.child(
                widgets::action_trigger(
                    cx,
                    "settings-shortcut-repair-all",
                    language.text(Message::SettingsShortcutsRepairInvalid),
                    |view, _window, cx| {
                        cx.stop_propagation();
                        view.repair_invalid_shortcuts(cx);
                    },
                )
                .w_full()
                .text_xs()
                .text_color(theme.primary)
                .into_any_element(),
            );
            rows = rows.child(repair);
        }

        if !runtime.conflicts.is_empty() {
            let names = runtime
                .conflicts
                .iter()
                .filter_map(|command| command.label_message())
                .map(|message| language.text(message))
                .collect::<Vec<_>>()
                .join(" · ");
            rows = rows.child(
                widgets::colored_xs(
                    theme.warning,
                    language.format(Message::SettingsShortcutsConflict, &[("commands", &names)]),
                )
                .debug_selector(|| "settings-shortcut-conflict".to_owned()),
            );
        }
        if let Some(error) = runtime.recording_error {
            let combo = display_keystroke(&runtime.recording_error_combo);
            let message = match error {
                RecordingError::Reserved => language.format(
                    Message::SettingsInteractionKeybindReservedError,
                    &[("combo", &combo)],
                ),
                RecordingError::Invalid => language.format(
                    Message::SettingsInteractionKeybindInvalidError,
                    &[("combo", &combo)],
                ),
            };
            rows = rows.child(
                widgets::colored_xs(theme.danger, message)
                    .debug_selector(|| "settings-shortcut-recording-error".to_owned()),
            );
        }

        for group in ShortcutGroup::ALL {
            let slug = group_slug(group);
            let mut merged: Vec<(CommandId, Vec<&'static str>)> = Vec::new();
            for definition in CommandRegistry::shortcut_definitions(group) {
                let key = (!definition.keystroke.is_empty()).then_some(definition.keystroke);
                match merged.iter_mut().find(|(id, _)| *id == definition.id) {
                    Some((_, keys)) => keys.extend(key),
                    None => merged.push((definition.id, key.into_iter().collect())),
                }
            }
            let mut section = div()
                .id(gpui::ElementId::Name(
                    format!("settings-shortcut-group-{slug}").into(),
                ))
                .debug_selector(move || format!("settings-shortcut-group-{slug}"))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(language.text(group.message())),
                );
            for (index, (id, defaults)) in merged.into_iter().enumerate() {
                let Some(label) = id.label_message() else {
                    continue;
                };
                let customized = runtime.config.is_customized(id);
                let unbound = runtime.config.is_unbound(id);
                let combos: Vec<String> = if customized {
                    runtime.config.effective_combos(id)
                } else {
                    defaults.iter().map(|combo| (*combo).to_owned()).collect()
                };
                let keys = if unbound || combos.is_empty() {
                    language
                        .text(Message::SettingsInteractionKeybindUnbound)
                        .to_string()
                } else {
                    combos
                        .iter()
                        .map(|combo| display_keystroke(combo))
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                let is_recording = recording.command == Some(id);
                let row_selector = format!("settings-shortcut-{slug}-{index}");
                let mut key_row = div()
                    .id(gpui::ElementId::Name(row_selector.clone().into()))
                    .debug_selector(move || row_selector.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .cursor_pointer()
                    .child(div().text_sm().child(language.text(label)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if is_recording {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            })
                            .child(if is_recording {
                                language
                                    .text(Message::SettingsInteractionKeybindRecording)
                                    .to_string()
                            } else {
                                keys
                            }),
                    );
                if customized {
                    key_row = key_row.child(
                        widgets::action_trigger(
                            cx,
                            format!("settings-shortcut-reset-{}", id.slug()),
                            language.text(Message::SettingsInteractionKeybindReset),
                            move |view, _window, cx| {
                                cx.stop_propagation();
                                view.reset_shortcut(id, cx);
                            },
                        )
                        .px_1()
                        .text_xs()
                        .text_color(theme.primary)
                        .into_any_element(),
                    );
                }
                key_row = key_row.child(
                    widgets::action_trigger(
                        cx,
                        format!("settings-shortcut-add-{}", id.slug()),
                        "+",
                        move |view, _window, cx| {
                            cx.stop_propagation();
                            view.start_shortcut_recording(id, true, cx);
                        },
                    )
                    .px_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .into_any_element(),
                );
                key_row = key_row.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |view, _, _, cx| {
                        view.start_shortcut_recording(id, false, cx);
                    }),
                );
                let item_selector = format!("settings-shortcut-item-{}", id.slug());
                section = section.child(
                    div()
                        .debug_selector(move || item_selector.clone())
                        .child(key_row),
                );
            }
            rows = rows.child(section);
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .child(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod shortcut_display_tests {
    use super::super::keybind_config::display_keystroke;

    #[test]
    fn keystrokes_display_with_stable_modifier_order_and_names() {
        assert_eq!(display_keystroke("ctrl-shift-t"), "Ctrl+Shift+T");
        assert_eq!(display_keystroke("ctrl-,"), "Ctrl+,");
        assert_eq!(
            display_keystroke("ctrl--"),
            "Ctrl+-",
            "减号键不得显示成空段"
        );
        assert_eq!(display_keystroke("shift-f10"), "Shift+F10");
        assert_eq!(display_keystroke("pageup"), "PageUp");
        assert_eq!(display_keystroke("escape"), "Esc");
        assert_eq!(display_keystroke("left"), "Left");
    }
}
