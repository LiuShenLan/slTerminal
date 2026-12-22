//! 键位真实分发与 IME 可测面的虚拟窗口集成测试。
//!
//! 纪律:产品键盘语义(复制/中断/粘贴/
//! 翻页/放行)一律以「注入按键 → 观测动作」端到端锚定——事件经
//! `window.dispatch_event` 真实派发(完整 keymap 匹配 + 焦点链),禁直接
//! 调 `on_key_down`。解析层断言归 keymap.rs 的解析矩阵,不在这里重复。

use super::*;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use slterm_terminal::event_loop::Msg;
use slterm_terminal::index::{Column, Line, Side};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

/// 挂载一个不带真 PTY 的终端(同 pointer/tests.rs 形态),额外返回
/// test_session 的 PTY 接收端——键位合同的断言对象就是「哪些字节到了
/// PTY / 剪贴板动没动」。
fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<TerminalView>,
    VisualTestContext,
    Receiver<Msg>,
    Rc<RefCell<crate::gpui_terminal::registry::TerminalRegistry>>,
) {
    super::feedback_tests::open_terminal_for_test(
        cx,
        "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e07",
        false,
        true,
        true,
    )
}

/// 不经 PTY 直接喂字节进 Term(测试注入的标准姿势)。
fn feed(view: &mut TerminalView, bytes: &[u8]) {
    view.feed_test_bytes(bytes);
}

/// 真实派发一次 key-down,返回是否继续冒泡(false = 终端已消费)。
fn press(window: &mut VisualTestContext, keystroke: gpui::Keystroke) -> bool {
    window
        .update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::KeyDown(KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            )
        })
        .propagate
}

/// 手工构造键:`key_char` 恒 None——GPUI Windows 丢弃控制字符文本
/// (Ctrl+C 的 ETX 即其中之一),这正是真实 key-down 到达终端的形态。
fn key(name: &str, modifiers: Modifiers) -> gpui::Keystroke {
    gpui::Keystroke {
        modifiers,
        key: name.to_owned(),
        key_char: None,
    }
}

/// 排干 test_session 的 PTY 接收端,拼出已下发字节。
fn pty_bytes(rx: &Receiver<Msg>) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let Msg::Input(input) = msg {
            bytes.extend_from_slice(&input);
        }
    }
    bytes
}

fn clipboard_text(window: &mut VisualTestContext) -> Option<String> {
    window.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

/// 程序化构造覆盖首行前 `cols` 列的选区(与拖选同构的 Simple 选区)。
fn select_first_line(terminal: &Entity<TerminalView>, cx: &mut TestAppContext, cols: usize) {
    terminal.update(cx, |view, _| {
        let mut selection = Selection::new(
            SelectionType::Simple,
            TermPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        selection.update(TermPoint::new(Line(0), Column(cols - 1)), Side::Right);
        view.set_test_selection(selection);
    });
}

/// 危险粘贴必须等待明确决定；提示只含风险类别，不复制剪贴板正文。
#[gpui::test]
fn dangerous_paste_confirmation_does_not_leak_or_write_early(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    terminal.update(&mut window, |view, _| feed(view, b"\x1b[?2004h"));
    let text = "secret\x1b[201~value";
    window.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned())));
    let modifiers = Modifiers {
        control: true,
        shift: true,
        ..Default::default()
    };

    press(&mut window, key("v", modifiers));
    assert!(pty_bytes(&rx).is_empty(), "确认前不得写 PTY");
    assert!(cx.has_pending_prompt());
    let (message, detail) = cx.pending_prompt().unwrap();
    assert!(!message.contains("secret") && !detail.contains("secret"));
    let cancel = window.update(|_, cx| {
        cx.global::<Settings>()
            .language
            .text(crate::i18n::Message::TerminalPasteCancel)
            .to_owned()
    });
    cx.simulate_prompt_answer(&cancel);
    window.run_until_parked();
    assert!(pty_bytes(&rx).is_empty(), "取消不得写 PTY");

    press(&mut window, key("v", modifiers));
    let confirm = window.update(|_, cx| {
        cx.global::<Settings>()
            .language
            .text(crate::i18n::Message::TerminalPasteConfirm)
            .to_owned()
    });
    cx.simulate_prompt_answer(&confirm);
    window.run_until_parked();
    assert_eq!(pty_bytes(&rx), b"\x1b[200~secretvalue\x1b[201~");

    window.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("x".repeat(10 * 1024 * 1024 + 1)))
    });
    press(&mut window, key("v", modifiers));
    assert!(!cx.has_pending_prompt());
    assert!(pty_bytes(&rx).is_empty(), "超过 10 MiB 必须拒绝");
    assert!(
        terminal.read_with(&window, |view, _| view.notice.is_some()),
        "超限粘贴只产生瞬态提示"
    );
}

/// 退出后只读：复制与回滚仍可用，普通输入不再写入 PTY。
#[gpui::test]
fn exited_terminal_keeps_copy_and_scroll_but_rejects_input(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    terminal.update(&mut window, |view, _| {
        feed(
            view,
            b"line one
line two
",
        )
    });
    select_first_line(&terminal, cx, 4);
    terminal.update(&mut window, |view, _| {
        view.exited = Some("进程已退出".to_owned());
    });

    window.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("sentinel".to_owned())));
    let modifiers = Modifiers {
        control: true,
        shift: true,
        ..Default::default()
    };
    let _ = press(&mut window, key("c", modifiers));
    assert_eq!(
        clipboard_text(&mut window).as_deref(),
        Some("line"),
        "退出后复制必须可用"
    );

    let _ = press(
        &mut window,
        key(
            "pageup",
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
    );
    let mut saw_extend = false;
    while let Ok(msg) = rx.try_recv() {
        if matches!(
            msg,
            Msg::Select(slterm_terminal::selection::SelectionCommand::Extend(
                slterm_terminal::selection::SelectionMotion::PageUp
            ))
        ) {
            saw_extend = true;
        }
    }
    assert!(saw_extend, "退出后键盘扩选与回滚必须可用");

    let _ = press(&mut window, key("a", Modifiers::default()));
    assert!(pty_bytes(&rx).is_empty(), "退出后不得向 PTY 写输入");
}

/// 回滚搜索经真实按键与 worker 命令运行；任何阶段都不得写 PTY。
#[gpui::test]
fn terminal_search_is_read_only(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    terminal.update(&mut window, |view, _| {
        for index in 0..30 {
            let text = if index % 10 == 0 {
                format!("Needle row {index}\r\n")
            } else {
                format!("plain row {index}\r\n")
            };
            feed(view, text.as_bytes());
        }
    });
    let _ = pty_bytes(&rx);
    let modifiers = Modifiers {
        control: true,
        shift: true,
        ..Default::default()
    };
    press(&mut window, key("f", modifiers));
    assert!(terminal.read_with(&window, |view, _| view.terminal_search.is_some()));

    terminal.update_in(&mut window, |view, window, cx| {
        gpui::EntityInputHandler::replace_text_in_range(view, None, "needle", window, cx);
    });
    terminal.update_in(&mut window, |view, _, _| view.pump_test_worker(&rx));
    window.run_until_parked();
    let (count, selected) = terminal.read_with(&window, |view, _| {
        let search = view.terminal_search.as_ref().unwrap();
        (search.matches.len(), search.selected)
    });
    assert_eq!(count, 3);
    assert_eq!(selected, Some(0));
    assert!(pty_bytes(&rx).is_empty(), "打开与输入不得写 PTY");

    press(&mut window, key("enter", Modifiers::default()));
    assert_eq!(
        terminal.read_with(&window, |view, _| view
            .terminal_search
            .as_ref()
            .unwrap()
            .selected),
        Some(1)
    );
    press(
        &mut window,
        key(
            "enter",
            Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
    );
    assert_eq!(
        terminal.read_with(&window, |view, _| view
            .terminal_search
            .as_ref()
            .unwrap()
            .selected),
        Some(0)
    );
    assert!(pty_bytes(&rx).is_empty(), "前后导航不得写 PTY");

    terminal.update(&mut window, |view, _| feed(view, b"Needle new output\r\n"));
    assert!(
        terminal.read_with(&window, |view, _| {
            view.terminal_search.as_ref().unwrap().matches.is_empty()
        }),
        "新输出到达时旧位置必须立即失效"
    );
    terminal.update_in(&mut window, |view, _, _| view.pump_test_worker(&rx));
    window.run_until_parked();
    let frame = terminal.read_with(&window, |view, _| view.frame.clone().unwrap());
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(slterm_terminal::event::Event::Frame(frame), cx);
    });
    terminal.update_in(&mut window, |view, _, _| view.pump_test_worker(&rx));
    window.run_until_parked();
    assert_eq!(
        terminal.read_with(&window, |view, _| {
            view.terminal_search.as_ref().unwrap().matches.len()
        }),
        4
    );
    assert!(pty_bytes(&rx).is_empty());

    press(&mut window, key("escape", Modifiers::default()));
    assert!(terminal.read_with(&window, |view, _| view.terminal_search.is_none()));
    press(&mut window, key("f", modifiers));
    assert!(
        terminal.read_with(&window, |view, _| {
            let search = view.terminal_search.as_ref().unwrap();
            search.query.is_empty() && search.matches.is_empty()
        }),
        "关闭重开不得恢复搜索词或位置"
    );
}
