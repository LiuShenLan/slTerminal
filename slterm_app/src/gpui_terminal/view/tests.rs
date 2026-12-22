//! view 层纯函数单测(光标闪烁相位、选区自动回滚分档、字体特性位)。

use super::{cursor_blink_allowed, restart_cursor_blink_phase};

#[test]
fn ime_preedit_stops_blinking_and_restores_visible_cursor() {
    assert!(!cursor_blink_allowed(true, true, true, true, true));

    let (mut visible, mut epoch) = (false, 7);
    assert_eq!(restart_cursor_blink_phase(&mut visible, &mut epoch), 8);
    assert!(visible);
}

#[test]
fn unfocused_cursor_does_not_blink_and_stays_visible() {
    assert!(!cursor_blink_allowed(true, true, false, false, true));
    assert!(!cursor_blink_allowed(true, true, false, true, false));

    let (mut visible, mut epoch) = (false, 2);
    restart_cursor_blink_phase(&mut visible, &mut epoch);
    assert!(visible);
}

#[test]
fn restoring_focus_restarts_blinking_immediately() {
    assert!(!cursor_blink_allowed(true, true, false, true, false));
    assert!(cursor_blink_allowed(true, true, false, true, true));

    let (mut visible, mut epoch) = (false, 11);
    assert_eq!(restart_cursor_blink_phase(&mut visible, &mut epoch), 12);
    assert!(
        visible,
        "restart must restore the visible phase before the next tick"
    );
}
