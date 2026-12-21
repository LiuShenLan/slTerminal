//! 呈现与输入反馈的虚拟窗口集成测试。
//!
//! 与 key_tests 同纪律:经 `window.dispatch_event` 走完整焦点链与动作解析,
//! 不直接调 `on_key_down`;断言对象是 PTY 字节、事件与最终画面。

use super::*;
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use gpui_component::Root;
use slterm_terminal::event_loop::Msg;
use slterm_terminal::index::{Column, Line, Side};
use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr as _;
use std::sync::mpsc::Receiver;

pub(super) fn open_terminal_for_test(
    cx: &mut TestAppContext,
    terminal_id: &str,
    init_gpui_terminal: bool,
    focus: bool,
    clear_error: bool,
) -> (
    Entity<TerminalView>,
    VisualTestContext,
    Receiver<Msg>,
    Rc<RefCell<crate::gpui_terminal::registry::TerminalRegistry>>,
) {
    cx.update(|cx| {
        gpui_component::init(cx);
        if init_gpui_terminal {
            crate::gpui_terminal::init(cx);
        }
        cx.set_global(Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
    });
    let mut slot = None;
    let mut rx_slot = None;
    let registry = Rc::new(RefCell::new(
        crate::gpui_terminal::registry::TerminalRegistry::default(),
    ));
    let (_root, window) = cx.add_window_view(|window, cx| {
        let terminal = cx.new(|cx| {
            TerminalView::restore_error(
                PaneId(1),
                (80, 24),
                TerminalLaunch::Local {
                    cwd: None,
                    shell: Some(slterm_terminal::tty::Shell::new(
                        "slterm-test-missing-shell-executable".into(),
                        Vec::new(),
                    )),
                    shell_name: None,
                    explicit_command: false,
                },
                "测试禁用真实 PTY".to_owned(),
                window,
                cx,
            )
        });
        terminal.update(cx, |view, _| {
            let (session, receiver) = session::test_session();
            view.install_test_worker(
                &registry,
                slterm_workspace::TerminalId::from_str(terminal_id).unwrap(),
                session,
            );
            view.exited = None;
            if clear_error {
                view.error = None;
            }
            rx_slot = Some(receiver);
        });
        slot = Some(terminal.clone());
        Root::new(terminal, window, cx)
    });
    let terminal = slot.unwrap();
    if focus {
        window.update(|window, cx| {
            terminal.update(cx, |view, cx| {
                view.focus_handle.focus(window, cx);
            });
        });
    }
    window.run_until_parked();
    window.refresh().unwrap();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    (terminal, window.clone(), rx_slot.unwrap(), registry)
}

fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<TerminalView>,
    VisualTestContext,
    Receiver<Msg>,
    Rc<RefCell<crate::gpui_terminal::registry::TerminalRegistry>>,
) {
    open_terminal_for_test(cx, "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e09", true, true, true)
}

fn dispatch(window: &mut VisualTestContext, keystroke: gpui::Keystroke) -> bool {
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

fn key(name: &str) -> gpui::Keystroke {
    gpui::Keystroke {
        modifiers: Modifiers::default(),
        key: name.to_owned(),
        key_char: None,
    }
}

/// 真实键入形态:key-down 先到,文本再经 IME 提交路径落进终端,并把同等
/// 字节喂给真实网格作为回显。
fn type_text(terminal: &Entity<TerminalView>, window: &mut VisualTestContext, text: &str) {
    for ch in text.chars() {
        dispatch(
            window,
            gpui::Keystroke {
                modifiers: Modifiers::default(),
                key: ch.to_string(),
                key_char: Some(ch.to_string()),
            },
        );
        let text = ch.to_string();
        terminal.update_in(window, |view, window, cx| {
            gpui::EntityInputHandler::replace_text_in_range(view, None, &text, window, cx);
            view.feed_test_bytes(text.as_bytes());
        });
    }
    window.run_until_parked();
}

fn pty_bytes(rx: &Receiver<Msg>) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let Msg::Input(input) = msg {
            bytes.extend_from_slice(&input);
        }
    }
    bytes
}

/// BEL 行为关闭时不得再向通知漏斗投递。
#[gpui::test]
fn bell_mode_none_suppresses_the_notification_funnel(cx: &mut TestAppContext) {
    let (terminal, mut window, _rx, _registry) = open(cx);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&seen);
    let _subscription = window.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            if let TerminalViewEvent::Notification(notification) = event {
                observed.borrow_mut().push(notification.clone());
            }
        })
    });
    cx.update(|cx| {
        cx.set_global(crate::app_shell::config::Settings {
            bell: slterm_settings::BellModeName::None,
            ..crate::app_shell::config::Settings::default()
        });
    });
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::Bell, cx);
    });
    window.run_until_parked();
    assert!(seen.borrow().is_empty(), "bell=none 不得投递通知");

    cx.update(|cx| {
        cx.set_global(crate::app_shell::config::Settings {
            bell: slterm_settings::BellModeName::Visual,
            ..crate::app_shell::config::Settings::default()
        });
    });
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::Bell, cx);
    });
    window.run_until_parked();
    assert_eq!(seen.borrow().len(), 1, "bell=visual 必须投递一次视觉通知");
    assert!(matches!(
        seen.borrow().first(),
        Some(crate::notify::Notification::Bell { .. })
    ));
}

/// 公式样式文本只走普通网格:绘制不改写源文本,指针列不做公式反投影。
#[gpui::test]
fn formula_source_paint_keeps_plain_grid_text_and_pointer_mapping(cx: &mut TestAppContext) {
    let (terminal, mut window, _rx, _registry) = open(cx);
    terminal.update(&mut window, |view, _| {
        view.feed_test_bytes(b"$x^2$ suffix\r\n");
    });
    let row_text = |terminal: &Entity<TerminalView>, window: &VisualTestContext| {
        terminal.read_with(window, |view, _| {
            let frame = view.frame.as_ref().unwrap();
            let mut cells = vec![" ".to_owned(); frame.render().cols as usize];
            for segment in &frame.render().segments {
                if segment.row != 0 {
                    continue;
                }
                for cell in &segment.cells {
                    cells[cell.col as usize] = cell.text.clone();
                }
            }
            cells.concat()
        })
    };
    let before = row_text(&terminal, &window);
    window.refresh().unwrap();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let after = row_text(&terminal, &window);
    assert_eq!(before, after, "普通文本绘制不得改写终端 cell");
    assert_eq!(before.trim_end(), "$x^2$ suffix");

    let source_column = terminal.read_with(&window, |view, _| {
        let position = point(
            view.origin.x + view.cell_width * 6.25,
            view.origin.y + view.line_height * 0.25,
        );
        view.grid_point(position).0.column.0
    });
    assert_eq!(source_column, 6, "suffix 的 s 必须仍命中源网格第 6 列");

    terminal.update(&mut window, |view, _| {
        let mut selection = Selection::new(
            SelectionType::Simple,
            TermPoint::new(Line(0), Column(0)),
            Side::Left,
        );
        selection.update(TermPoint::new(Line(0), Column(11)), Side::Right);
        view.set_test_selection(selection);
        assert_eq!(
            view.selected_text(),
            Some("$x^2$ suffix"),
            "复制源必须保留公式样式文本的原始字节"
        );
    });
}

/// OSC 133;C/D 完成边携带退出码、程序名与真实时长（来自命令开始边）。
#[gpui::test]
fn command_done_carries_exit_code_duration_and_program(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    let seen: Rc<RefCell<Vec<CommandCompletion>>> = Rc::default();
    let observed = seen.clone();
    let _subscription = window.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            if let TerminalViewEvent::CommandFinished(completion) = event {
                observed.borrow_mut().push(completion.clone());
            }
        })
    });
    terminal.update(&mut window, |view, _| view.establish_test_prompt());
    type_text(&terminal, &mut window, "cargo test");
    let _ = pty_bytes(&rx);
    dispatch(&mut window, key("enter"));
    let _ = pty_bytes(&rx);
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::CommandStart, cx);
    });
    std::thread::sleep(std::time::Duration::from_millis(5));
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(7) }, cx);
    });
    let completions = seen.borrow();
    let completion = completions.last().expect("命令完成边必须发出事件");
    assert_eq!(completion.exit_code, Some(7), "退出码必须保留");
    assert_eq!(
        completion.program.as_deref(),
        Some("cargo"),
        "程序名必须保留"
    );
    assert!(
        completion.duration >= std::time::Duration::from_millis(5),
        "时长必须来自命令开始边: {:?}",
        completion.duration
    );
}

/// 可信命令行的程序身份只在 CommandStart 边消费一次。
#[gpui::test]
fn command_program_identity_is_consumed_once(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    let seen: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
    let observed = seen.clone();
    let _subscription = window.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            if let TerminalViewEvent::CommandFinished(completion) = event {
                observed.borrow_mut().push(completion.program.clone());
            }
        })
    });
    terminal.update(&mut window, |view, _| view.establish_test_prompt());
    type_text(&terminal, &mut window, "git status");
    let _ = pty_bytes(&rx);
    dispatch(&mut window, key("enter"));
    let _ = pty_bytes(&rx);
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::CommandStart, cx);
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(0) }, cx);
        view.feed_event_for_test(TermEvent::CommandStart, cx);
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(0) }, cx);
    });
    assert_eq!(
        *seen.borrow(),
        vec![Some("git".to_owned()), None],
        "同一次提交只能供一次命令开始消费"
    );
}

/// PowerShell 每个提示符先发 D：未见 C 的 D 只能算提示符边界。
#[gpui::test]
fn command_done_without_start_emits_prompt_boundary(cx: &mut TestAppContext) {
    let (terminal, mut window, _rx, _registry) = open(cx);
    let seen: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let observed = seen.clone();
    let _subscription = window.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            let tag = match event {
                TerminalViewEvent::PromptBoundary => "prompt",
                TerminalViewEvent::CommandStarted => "started",
                TerminalViewEvent::CommandFinished(_) => "finished",
                _ => return,
            };
            observed.borrow_mut().push(tag);
        })
    });

    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(0) }, cx);
    });
    assert_eq!(
        *seen.borrow(),
        vec!["prompt"],
        "未见命令开始的 D 只能是提示符边界"
    );
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::CommandStart, cx);
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(0) }, cx);
    });
    assert_eq!(
        *seen.borrow(),
        vec!["prompt", "started", "finished"],
        "成对边界必须保持命令完成语义"
    );
}

/// 终端退出使已提交但未开始的命令身份永久失效。
#[gpui::test]
fn terminal_exit_cancels_unclosed_execution(cx: &mut TestAppContext) {
    let (terminal, mut window, rx, _registry) = open(cx);
    let seen: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
    let observed = seen.clone();
    let _subscription = window.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            if let TerminalViewEvent::CommandFinished(completion) = event {
                observed.borrow_mut().push(completion.program.clone());
            }
        })
    });
    terminal.update(&mut window, |view, _| view.establish_test_prompt());
    type_text(&terminal, &mut window, "cargo test");
    let _ = pty_bytes(&rx);
    dispatch(&mut window, key("enter"));
    let _ = pty_bytes(&rx);
    terminal.update_in(&mut window, |view, _, cx| {
        view.feed_event_for_test(TermEvent::Exit, cx);
        view.feed_event_for_test(TermEvent::CommandStart, cx);
        view.feed_event_for_test(TermEvent::CommandDone { exit_code: Some(0) }, cx);
    });
    assert_eq!(
        seen.borrow().as_slice(),
        &[None],
        "退出后的迟到完成边不得携带旧命令身份"
    );
}
