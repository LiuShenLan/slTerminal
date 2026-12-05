//! 决定面动作键盘焦点：Tab/Shift+Tab 在动作间循环，Enter 激活当前项。
//!
//! 决定面按钮仍是普通绘制元素；键盘语义由所在对话框统一处理，默认焦点
//! 由调用方放在安全项（取消/稍后/保留本地）。

use gpui::KeyDownEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActionKey {
    Ignored,
    Moved,
    Activate(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActionFocus {
    index: usize,
    len: usize,
}

impl ActionFocus {
    pub(crate) fn new(len: usize, default: usize) -> Self {
        Self {
            index: default.min(len.saturating_sub(1)),
            len,
        }
    }

    pub(crate) const fn index(self) -> usize {
        self.index
    }

    pub(crate) fn handle_key(&mut self, event: &KeyDownEvent) -> ActionKey {
        match event.keystroke.key.as_str() {
            "tab" => {
                self.index = cycle_action(self.index, self.len, event.keystroke.modifiers.shift);
                ActionKey::Moved
            }
            "enter" => ActionKey::Activate(self.index),
            _ => ActionKey::Ignored,
        }
    }
}

/// 在 `len` 个动作间循环移动；空集合保持 0。
pub(crate) fn cycle_action(current: usize, len: usize, backward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if backward {
        (current + len - 1) % len
    } else {
        (current + 1) % len
    }
}

#[cfg(test)]
mod modal_action_tests {
    use super::*;

    #[test]
    fn cycle_wraps_in_both_directions() {
        assert_eq!(cycle_action(0, 3, false), 1);
        assert_eq!(cycle_action(2, 3, false), 0);
        assert_eq!(cycle_action(0, 3, true), 2);
        assert_eq!(cycle_action(1, 3, true), 0);
        assert_eq!(cycle_action(4, 0, false), 0);
    }

    #[test]
    fn default_index_is_clamped_to_last_action() {
        assert_eq!(ActionFocus::new(6, 5).index(), 5);
        assert_eq!(ActionFocus::new(6, 99).index(), 5);
        assert_eq!(ActionFocus::new(0, 5).index(), 0);
    }
}
