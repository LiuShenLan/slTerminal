//! GPUI `Keystroke` → VT 字节序列编码。
//!
//! 只编码控制键与带修饰组合;普通可打印字符(含中文 IME 提交文本)走
//! `EntityInputHandler::replace_text_in_range`,避免同一按键被编码两次。

mod sequence;
mod win32;

use gpui::Keystroke;
use sequence::{shift_enter_as_lf, use_win32_input_mode};
use slterm_terminal::term::TermMode;

/// xterm 修饰参数:1 + shift(1) + alt(2) + ctrl(4)。
fn modifier_param(ks: &Keystroke) -> u8 {
    let mut param = 1;
    if ks.modifiers.shift {
        param += 1;
    }
    if ks.modifiers.alt {
        param += 2;
    }
    if ks.modifiers.control {
        param += 4;
    }
    param
}

fn cursor_key(ks: &Keystroke, mode: &TermMode, letter: char) -> Vec<u8> {
    let param = modifier_param(ks);
    if param != 1 {
        format!("\x1b[1;{param}{letter}").into_bytes()
    } else if mode.contains(TermMode::APP_CURSOR) {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

fn tilde_key(ks: &Keystroke, code: u8) -> Vec<u8> {
    let param = modifier_param(ks);
    if param == 1 {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{param}~").into_bytes()
    }
}

fn function_key(ks: &Keystroke, index: u8) -> Option<Vec<u8>> {
    let param = modifier_param(ks);
    match index {
        // F1-F4 走 SS3(无修饰)或 CSI 1;m(带修饰)。
        1..=4 => {
            let letter = (b'P' + index - 1) as char;
            Some(if param == 1 {
                format!("\x1bO{letter}").into_bytes()
            } else {
                format!("\x1b[1;{param}{letter}").into_bytes()
            })
        }
        5 => Some(tilde_key(ks, 15)),
        6 => Some(tilde_key(ks, 17)),
        7 => Some(tilde_key(ks, 18)),
        8 => Some(tilde_key(ks, 19)),
        9 => Some(tilde_key(ks, 20)),
        10 => Some(tilde_key(ks, 21)),
        11 => Some(tilde_key(ks, 23)),
        12 => Some(tilde_key(ks, 24)),
        _ => None,
    }
}

/// Ctrl+字符 的 C0 映射。
fn ctrl_char(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c.to_ascii_lowercase() as u8 - b'a' + 1),
        '@' | ' ' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' | '/' => Some(0x1f),
        '?' => Some(0x7f),
        _ => None,
    }
}

/// 子进程是否请求过增强键盘协议(三位标志任一)。协商后的协议是线上合同,
/// 压过 DECSET 9001。
fn kitty_keyboard_active(mode: &TermMode) -> bool {
    mode.intersects(
        TermMode::REPORT_ALL_KEYS_AS_ESC
            | TermMode::DISAMBIGUATE_ESC_CODES
            | TermMode::REPORT_EVENT_TYPES,
    )
}

/// 子进程请求过增强键盘标志时,Esc 必须是 `CSI 27u`,不是裸 `\x1b`。
fn kitty_escape(ks: &Keystroke, mode: &TermMode) -> Option<Vec<u8>> {
    if !kitty_keyboard_active(mode) || ks.key.as_str() != "escape" {
        return None;
    }
    let param = modifier_param(ks);
    Some(if param == 1 {
        b"\x1b[27u".to_vec()
    } else {
        format!("\x1b[27;{param}u").into_bytes()
    })
}

/// 默认多行和弦对无协商键盘协议的字节流读者同样有效。
fn is_ctrl_enter(ks: &Keystroke) -> bool {
    let mods = &ks.modifiers;
    ks.key == "enter"
        && mods.control
        && !mods.shift
        && !mods.alt
        && !mods.platform
        && !mods.function
}

fn is_shift_enter(ks: &Keystroke) -> bool {
    let mods = &ks.modifiers;
    ks.key == "enter"
        && mods.shift
        && !mods.control
        && !mods.alt
        && !mods.platform
        && !mods.function
}

pub(super) fn encode_for_program(
    ks: &Keystroke,
    mode: &TermMode,
    program: Option<&str>,
) -> Option<Vec<u8>> {
    // 输入合同：Ctrl+Enter 恒发送 LF，先于任何协议协商；Shift+Enter
    // 仅在目标程序/传统 VT 支持时降级为 LF。
    if is_ctrl_enter(ks) || (is_shift_enter(ks) && shift_enter_as_lf(program, *mode)) {
        Some(b"\n".to_vec())
    } else {
        encode(ks, mode)
    }
}

/// 修饰回车由对端编辑器解释,不能当成普通 shell 提交。纯 Shift+Enter
/// 在传统 VT 中发送 LF;Win32 和 CSI-u 还保留按键与修饰信息。
pub(super) fn preserves_enter_modifiers(ks: &Keystroke, mode: &TermMode) -> bool {
    let mods = &ks.modifiers;
    let modified = mods.shift || mods.control || mods.alt;
    ks.key == "enter"
        && (is_shift_enter(ks)
            || (kitty_keyboard_active(mode) && (modified || mods.platform))
            || (use_win32_input_mode(*mode) && modified))
}

/// Enter 专用的 opt-in 诊断;可打印输入与提示文本永不落日志。
pub(super) fn trace_enter(ks: &Keystroke, mode: &TermMode, bytes: &[u8]) {
    if ks.key != "enter" {
        return;
    }
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("SLTERM_TRACE_ENTER").is_ok_and(|value| value == "1"))
    {
        return;
    }
    let mods = &ks.modifiers;
    log::info!(
        target: "slterm::input",
        "Enter shift={} ctrl={} alt={} super={} mode={mode:?} bytes={bytes:02x?}",
        mods.shift, mods.control, mods.alt, mods.platform,
    );
}

fn kitty_sequence(ks: &Keystroke, mode: &TermMode) -> Option<Vec<u8>> {
    if ks.key == "enter" {
        // 只有编码全部按键时,裸 Enter 才改用 CSI u。其余增强键盘模式下
        // 保留 CR;带修饰的 Enter 复用共享编码器,覆盖 Shift/Ctrl/Alt。
        if !kitty_keyboard_active(mode)
            || !(preserves_enter_modifiers(ks, mode)
                || mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC))
        {
            return None;
        }
        return Some(sequence::kitty_enter(ks));
    }
    if !mode.intersects(TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC)
        || !(ks.modifiers.control || ks.modifiers.alt)
    {
        return None;
    }
    let base = if ks.key == "space" {
        ' '
    } else {
        let mut characters = ks.key.chars();
        match (characters.next(), characters.next()) {
            (Some(character), None) if character.is_ascii_graphic() => {
                character.to_ascii_lowercase()
            }
            _ => return None,
        }
    };
    let character = if ks.modifiers.shift {
        ks.key_char
            .as_deref()
            .filter(|text| text.len() == 1 && text.as_bytes()[0].is_ascii_graphic())
            .and_then(|text| text.chars().next())
            .unwrap_or_else(|| base.to_ascii_uppercase())
    } else {
        base
    };
    Some(sequence::kitty_character(
        ks,
        character,
        base,
        mode.contains(TermMode::REPORT_ALTERNATE_KEYS),
    ))
}

/// 这组 Windows 和弦必须到达 DefWindowProc,系统菜单与关窗默认处理才能跑
/// (alt+f4 关窗 / alt+space 系统菜单)。其余修饰组合保留终端语义。
///
/// 上游的 `Platform::current() == Windows` 判定随 Windows-only 定位退化为
/// 恒真,不再带平台分支(照抄清单:alt+f4/alt+space 放行系统)。
pub(super) fn is_native_window_shortcut(ks: &Keystroke) -> bool {
    let mods = &ks.modifiers;
    mods.alt
        && !mods.control
        && !mods.shift
        && !mods.platform
        && !mods.function
        && matches!(ks.key.as_str(), "f4" | "space")
}

/// 返回 `None` 表示这次按键交给系统窗口处理或 IME/文本输入路径。
pub fn encode(ks: &Keystroke, mode: &TermMode) -> Option<Vec<u8>> {
    if is_native_window_shortcut(ks) {
        return None;
    }
    let mods = &ks.modifiers;

    // 无修饰可打印键必须留在文本输入路径:逗号、下划线与非 ASCII 的
    // IME 提交文本按平台产出的原样写入,而不是被重编码成终端快捷键。
    if !mods.shift
        && !mods.control
        && !mods.alt
        && !mods.platform
        && !mods.function
        && ks
            .key_char
            .as_deref()
            .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
    {
        return None;
    }

    // AltGr 会同时置 ctrl+alt;key_char 存在说明平台已判定它产生文本,
    // 交给文本路径,不能当成 Ctrl+Alt 快捷键编码。
    if mods.control
        && mods.alt
        && ks
            .key_char
            .as_deref()
            .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
    {
        return None;
    }

    // ConPTY 是带 Win32 input mode 标志创建的(见 core `tty::windows::conpty`),
    // 子进程一发 DECSET 9001 就切到这份记录格式。若只发传统 VT,裸 `\x1b`
    // 要由 OpenConsole 的翻译层反译成 KEY_EVENT_RECORD,而它会丢掉 uChar=0
    // 的 VK_ESCAPE——读字节流的应用(Claude Code)因此收不到 Esc。
    if use_win32_input_mode(*mode)
        && win32::win32_encodes_keystroke(ks)
        && let Some(record) = win32::win32_press_and_release(ks)
    {
        return Some(record);
    }

    if let Some(bytes) = kitty_escape(ks, mode) {
        return Some(bytes);
    }
    if let Some(bytes) = kitty_sequence(ks, mode) {
        return Some(bytes);
    }

    match ks.key.as_str() {
        "enter" => {
            return Some(if is_shift_enter(ks) {
                b"\n".to_vec()
            } else if mods.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            });
        }
        "backspace" => {
            // 增强键盘协议下带 Ctrl 的 Backspace 走 CSI u(127 = Backspace
            // keysym):协商了该协议的应用以此区分 ctrl+backspace 与普通退格;
            // 裸 \x08 会被当成单字符退格,删不了词。
            if kitty_keyboard_active(mode) && mods.control {
                let param = modifier_param(ks);
                return Some(format!("\x1b[127;{param}u").into_bytes());
            }
            // 传统 VT 路径:Ctrl+Backspace 出 \x17(Ctrl+W);托管 PowerShell
            // 把 Ctrl+w 绑成了 BackwardKillWord(core `tty::windows`)。
            let byte: u8 = if mods.control { 0x17 } else { 0x7f };
            return Some(if mods.alt {
                vec![0x1b, byte]
            } else {
                vec![byte]
            });
        }
        "tab" => {
            return Some(if mods.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            });
        }
        "escape" => return Some(b"\x1b".to_vec()),
        "up" => return Some(cursor_key(ks, mode, 'A')),
        "down" => return Some(cursor_key(ks, mode, 'B')),
        "right" => return Some(cursor_key(ks, mode, 'C')),
        "left" => return Some(cursor_key(ks, mode, 'D')),
        "home" => return Some(cursor_key(ks, mode, 'H')),
        "end" => return Some(cursor_key(ks, mode, 'F')),
        "insert" => return Some(tilde_key(ks, 2)),
        "delete" => return Some(tilde_key(ks, 3)),
        "pageup" => return Some(tilde_key(ks, 5)),
        "pagedown" => return Some(tilde_key(ks, 6)),
        key if key.len() == 2 && key.starts_with('f') => {
            if let Ok(n) = key[1..].parse::<u8>() {
                return function_key(ks, n);
            }
        }
        key if key.len() == 3 && key.starts_with('f') => {
            if let Ok(n) = key[1..].parse::<u8>() {
                return function_key(ks, n);
            }
        }
        _ => {}
    }

    // Ctrl 组合:定位到基础字符后映射 C0。
    if mods.control {
        let base = if ks.key.as_str() == "space" {
            Some(' ')
        } else {
            let mut chars = ks.key.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        if let Some(byte) = base.and_then(ctrl_char) {
            return Some(if mods.alt {
                vec![0x1b, byte]
            } else {
                vec![byte]
            });
        }
    }

    // Alt+可打印字符:ESC 前缀(Windows 上 AltGr 会同时置 alt+control,
    // key_char 存在说明平台已判定它产生文本,交给文本路径)。
    if mods.alt && !mods.control {
        if let Some(text) = ks.key_char.as_deref().filter(|t| !t.is_empty()) {
            let mut bytes = vec![0x1b];
            bytes.extend_from_slice(text.as_bytes());
            return Some(bytes);
        }
        let mut chars = ks.key.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            let mut bytes = vec![0x1b];
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            return Some(bytes);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keystroke(key: &str) -> Keystroke {
        Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: key.to_owned(),
            key_char: None,
        }
    }

    /// Win32 input mode 下 Esc 必须走 `CSI Vk;Sc;Uc;Kd;Cs;Rc_`,且 Uc 是
    /// 真实的 0x1B——填 0 会被 OpenConsole 1.22 的翻译层丢掉,读字节流的
    /// 应用(Claude Code)就永远收不到 Esc。GPUI 没有 key-up 通道,所以
    /// 一次按键要成对写出 down+up,形状对齐旧壳真实键盘。
    #[test]
    fn escape_becomes_a_win32_record_carrying_its_real_char() {
        let bytes = encode(&keystroke("escape"), &TermMode::WIN32_INPUT_MODE)
            .expect("win32 模式下 Esc 必须编码");
        let text = String::from_utf8(bytes).expect("记录是 ASCII");
        let records: Vec<&str> = text
            .split_inclusive('_')
            .filter(|s| !s.is_empty())
            .collect();
        assert_eq!(
            records.len(),
            2,
            "一次 Esc 必须是 down+up 两条记录:{text:?}"
        );

        let parse = |record: &str| -> Vec<String> {
            let body = record
                .strip_prefix("\x1b[")
                .and_then(|s| s.strip_suffix('_'))
                .expect("CSI … _");
            body.split(';').map(str::to_owned).collect()
        };
        let down = parse(records[0]);
        let up = parse(records[1]);
        assert_eq!(down.len(), 6, "字段数固定为 Vk;Sc;Uc;Kd;Cs;Rc:{text:?}");
        assert_eq!(down[0], "27", "VK_ESCAPE");
        // 扫描码问系统要(布局相关),只断言它不是 0——0 意味着查询失败。
        assert_ne!(down[1], "0", "扫描码不能为 0:{text:?}");
        assert_eq!(down[2], "27", "uChar 必须是真实的 0x1B,不是 0");
        assert_eq!(down[3], "1", "按下");
        assert_eq!(down[4], "0", "无修饰");
        assert_eq!(down[5], "1", "重复次数");
        assert_eq!(&up[..3], &down[..3], "抬起与按下的 Vk/Sc/Uc 必须一致");
        assert_eq!(up[3], "0", "抬起");
        assert_eq!(up[4], down[4]);
        assert_eq!(up[5], "1");
    }

    #[test]
    fn kitty_enter_preserves_each_modifier_and_bare_enter_compatibility() {
        for kitty in [
            TermMode::DISAMBIGUATE_ESC_CODES,
            TermMode::REPORT_EVENT_TYPES,
            TermMode::REPORT_ALL_KEYS_AS_ESC,
            pi_keyboard_mode(),
        ] {
            for mode in [kitty, kitty | TermMode::WIN32_INPUT_MODE] {
                for (shift, control, alt, platform, parameter) in [
                    (false, false, false, false, 1),
                    (true, false, false, false, 2),
                    (false, false, true, false, 3),
                    (true, false, true, false, 4),
                    (false, true, false, false, 5),
                    (true, true, false, false, 6),
                    (false, true, true, false, 7),
                    (true, true, true, false, 8),
                    (false, false, false, true, 9),
                ] {
                    let mut key = keystroke("enter");
                    key.modifiers.shift = shift;
                    key.modifiers.control = control;
                    key.modifiers.alt = alt;
                    key.modifiers.platform = platform;
                    // OS 给的 CR/LF 文本也不能抹掉已协商的键身份。
                    for text in [None, Some("\r"), Some("\n")] {
                        key.key_char = text.map(str::to_owned);
                        let expected = if parameter != 1 {
                            format!("\x1b[13;{parameter}u").into_bytes()
                        } else if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) {
                            b"\x1b[13u".to_vec()
                        } else {
                            b"\r".to_vec()
                        };
                        assert_eq!(encode(&key, &mode), Some(expected), "{key:?} {mode:?}");
                        assert_eq!(preserves_enter_modifiers(&key, &mode), parameter != 1);
                    }
                }
            }
        }
    }

    fn pi_keyboard_mode() -> TermMode {
        TermMode::DISAMBIGUATE_ESC_CODES
            | TermMode::REPORT_EVENT_TYPES
            | TermMode::REPORT_ALTERNATE_KEYS
    }

    #[derive(Clone, Default)]
    struct KeyboardReplyRecorder(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

    impl slterm_terminal::event::EventListener for KeyboardReplyRecorder {
        fn send_event(&self, event: slterm_terminal::event::Event) {
            if let slterm_terminal::event::Event::PtyWrite(reply) = event {
                self.0.borrow_mut().push(reply);
            }
        }
    }

    #[test]
    fn codex_keyboard_negotiation_preserves_enter_chords_until_reset() {
        use slterm_terminal::term::Config;

        let size = super::super::session::GridSize {
            columns: 80,
            screen_lines: 24,
        };
        let recorder = KeyboardReplyRecorder::default();
        let mut term = slterm_terminal::Term::new(
            Config {
                kitty_keyboard: true,
                ..Config::default()
            },
            &size,
            recorder.clone(),
        );
        let mut shift_enter = keystroke("enter");
        shift_enter.modifiers.shift = true;
        let mut ctrl_enter = keystroke("enter");
        ctrl_enter.modifiers.control = true;

        assert_eq!(encode(&shift_enter, term.mode()), Some(b"\n".to_vec()));
        // Codex 0.153.4 请求 disambiguation、event types 与 alternate keys。
        slterm_terminal::test_support::advance(&mut term, b"\x1b[>7u\x1b[?u");
        assert_eq!(
            *term.mode() & TermMode::KITTY_KEYBOARD_PROTOCOL,
            pi_keyboard_mode()
        );
        assert_eq!(
            encode(&shift_enter, term.mode()),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            encode(&ctrl_enter, term.mode()),
            Some(b"\x1b[13;5u".to_vec())
        );
        assert_eq!(
            encode(&keystroke("enter"), term.mode()),
            Some(b"\r".to_vec())
        );

        slterm_terminal::test_support::advance(&mut term, b"\x1b[<u\x1b[?u");
        assert_eq!(encode(&shift_enter, term.mode()), Some(b"\n".to_vec()));
        assert!(preserves_enter_modifiers(&shift_enter, term.mode()));
        slterm_terminal::test_support::advance(&mut term, b"\x1b[>7u\x1b[=0u\x1b[?u");
        assert_eq!(encode(&ctrl_enter, term.mode()), Some(b"\r".to_vec()));
        assert_eq!(
            recorder.0.borrow().as_slice(),
            ["\x1b[?7u", "\x1b[?0u", "\x1b[?0u"]
        );
    }
}
