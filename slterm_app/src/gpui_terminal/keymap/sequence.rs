//! kitty 键盘协议编码器:GPUI 键事实 → CSI u 序列。
//!
//! 只覆盖 GPUI 实际能构造的键面:Enter 与单字符和弦(其余键在
//! `keymap.rs` 走传统 VT 或 Win32 记录分支)。事件类型恒为按下、无重复、
//! 无 associated text,因此序列只有载荷、可选修饰参数与 `u` 终止符。

use gpui::Keystroke;
use slterm_terminal::term::TermMode;

/// ConPTY Win32 input mode 是否当家。
///
/// 子进程请求的 Win32 记录是**回落**协议,不是与增强键盘协议并列的第二
/// 编码器:一旦子进程请求过增强键盘标志,那份标志就是线上合同,压过
/// DECSET 9001。
#[inline]
pub(super) fn use_win32_input_mode(mode: TermMode) -> bool {
    mode.contains(TermMode::WIN32_INPUT_MODE) && !mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL)
}

/// 应用未协商键盘协议时的多行兼容。Claude 只对终端名白名单(含 WT)启用
/// CSI-u;不认识slterm 时用它的 LF 换行绑定。ConPTY 会把原生 Shift+Return
/// 记录翻译成 CR(即使 UnicodeChar 是 LF),其他 Windows 读者(Codex、
/// PSReadLine)必须保留原生记录。
///
/// 留位:`program` 恒 `None`——agent 检测归 AI 集成域,
/// 上游 `AgentKind::parse(program) == Claude` 的特判臂随 AI 集成域回填;回填前
/// Windows 上 win32 模式恒保原生记录。
pub(super) fn shift_enter_as_lf(program: Option<&str>, mode: TermMode) -> bool {
    // 回填前参数不消费(Windows-only:!cfg!(windows) 臂随定位约束消亡)。
    let _ = program;
    !mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL) && !use_win32_input_mode(mode)
}

/// 修饰位顺序与 kitty 协议一致:shift=1、alt=2、ctrl=4、super=8。
fn modifier_bits(ks: &Keystroke) -> u8 {
    let mods = &ks.modifiers;
    u8::from(mods.shift)
        + 2 * u8::from(mods.alt)
        + 4 * u8::from(mods.control)
        + 8 * u8::from(mods.platform)
}

fn csi_u(payload: &str, modifier_bits: u8) -> Vec<u8> {
    if modifier_bits == 0 {
        format!("\x1b[{payload}u").into_bytes()
    } else {
        format!("\x1b[{payload};{}u", modifier_bits + 1).into_bytes()
    }
}

/// Enter 的 kitty 序列(基键 13);裸 Enter 省略默认修饰参数 1。
pub(super) fn kitty_enter(ks: &Keystroke) -> Vec<u8> {
    csi_u("13", modifier_bits(ks))
}

/// 单字符和弦的 kitty 序列。
///
/// `base` 是剥掉 Shift 的基键;Shift 按下且字符大小写不区分时用它回填
/// unshifted 码点(如 `!` → `1`)。协商 REPORT_ALTERNATE_KEYS 且基键与
/// 上报字符不同时输出 `base:alternate`。
pub(super) fn kitty_character(
    ks: &Keystroke,
    character: char,
    base: char,
    report_alternate_keys: bool,
) -> Vec<u8> {
    let shift = ks.modifiers.shift;
    let mut unicode_key_code = if shift {
        character.to_lowercase().next().unwrap_or(character) as u32
    } else {
        character as u32
    };
    let alternate_key_code = character as u32;
    if shift && alternate_key_code == unicode_key_code {
        unicode_key_code = base as u32;
    }
    let payload = if report_alternate_keys && alternate_key_code != unicode_key_code {
        format!("{unicode_key_code}:{alternate_key_code}")
    } else {
        unicode_key_code.to_string()
    };
    csi_u(&payload, modifier_bits(ks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_input_mode_is_used_only_without_kitty_flags() {
        assert!(use_win32_input_mode(TermMode::WIN32_INPUT_MODE));
        assert!(!use_win32_input_mode(
            TermMode::WIN32_INPUT_MODE | TermMode::DISAMBIGUATE_ESC_CODES
        ));
        assert!(!use_win32_input_mode(TermMode::APP_CURSOR));
    }

    /// 行为钉(留位):agent 检测归 AI 集成域,回填前 `program` 不消费——
    /// Windows 上 win32 记录模式恒保原生 Shift+Enter 记录,kitty 协商或传统
    /// VT 下 Shift+Enter 是 LF。
    #[test]
    fn shift_enter_as_lf_ignores_program_until_agent_detection_lands() {
        assert!(shift_enter_as_lf(None, TermMode::empty()));
        assert!(shift_enter_as_lf(Some("claude"), TermMode::empty()));
        assert!(!shift_enter_as_lf(None, TermMode::WIN32_INPUT_MODE));
        assert!(!shift_enter_as_lf(
            Some("claude"),
            TermMode::WIN32_INPUT_MODE
        ));
        assert!(!shift_enter_as_lf(None, TermMode::DISAMBIGUATE_ESC_CODES));
    }
}
