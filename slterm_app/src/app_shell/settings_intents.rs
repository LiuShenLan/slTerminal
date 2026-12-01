//! 视图手势产生的设置写意图：同一前台线程内的单槽队列，由 AppRoot 绘制帧消费。
//!
//! 终端与编辑器视图只表达「想把字号调到多少」，真实校验、持久化与热应用
//! 仍走唯一设置通道；单槽按字段保留最后一次请求，避免一帧内重复写盘。

use std::cell::RefCell;

/// 可在视图手势中请求的设置变更；只含已换算好的目标值。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SettingsIntent {
    EditorFontSize(f32),
    TerminalFontSize(f32),
}

thread_local! {
    static PENDING: RefCell<Vec<SettingsIntent>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn request(intent: SettingsIntent) {
    PENDING.with(|pending| pending.borrow_mut().push(intent));
}

/// 排空并合并：同一设置只保留最后一次请求。
pub(crate) fn take_all() -> Vec<SettingsIntent> {
    let pending = PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
    let mut merged = Vec::new();
    for intent in pending {
        merged.retain(|existing| !same_field(existing, &intent));
        merged.push(intent);
    }
    merged
}

fn same_field(left: &SettingsIntent, right: &SettingsIntent) -> bool {
    matches!(
        (left, right),
        (
            SettingsIntent::EditorFontSize(_),
            SettingsIntent::EditorFontSize(_)
        ) | (
            SettingsIntent::TerminalFontSize(_),
            SettingsIntent::TerminalFontSize(_)
        )
    )
}

/// 滚轮步进：终端与编辑器共享同一字号契约范围。
pub(crate) fn stepped_font_size(current: f32, steps: i32) -> f32 {
    (current + steps as f32).clamp(
        slterm_settings::EDITOR_FONT_SIZE_MIN as f32,
        slterm_settings::EDITOR_FONT_SIZE_MAX as f32,
    )
}

#[cfg(test)]
mod settings_intents_tests {
    use super::*;

    #[test]
    fn take_all_keeps_the_last_request_per_field() {
        take_all();
        request(SettingsIntent::EditorFontSize(15.0));
        request(SettingsIntent::TerminalFontSize(20.0));
        request(SettingsIntent::EditorFontSize(17.0));
        assert_eq!(
            take_all(),
            vec![
                SettingsIntent::TerminalFontSize(20.0),
                SettingsIntent::EditorFontSize(17.0),
            ]
        );
        assert!(take_all().is_empty());
    }
}
