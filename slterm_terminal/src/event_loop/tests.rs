use super::*;

use crate::event::VoidListener;
use crate::term::Config;
use crate::term::test::TermSize;

#[test]
fn command_channel_is_bounded_and_preserves_fifo() {
    let (sender, receiver) = EventLoopSender::standalone().expect("独立命令通道必须可创建");
    for value in 0..64_u8 {
        sender
            .try_send(Msg::Input(std::borrow::Cow::Owned(vec![value])))
            .expect("容量内的命令必须入队");
    }

    assert!(
        sender
            .try_send(Msg::Input(std::borrow::Cow::Owned(vec![64])))
            .is_err(),
        "第 65 条未消费命令必须报告队列已满"
    );

    for expected in 0..64_u8 {
        let Msg::Input(actual) = receiver.recv().expect("已入队命令不得丢失") else {
            panic!("测试只发送输入命令");
        };
        assert_eq!(actual.as_ref(), &[expected]);
    }
}

/// 空输入不是命令：发送端必须拒绝入队，避免空写卡住写队列。
#[test]
fn empty_input_never_enters_the_command_channel() {
    let (sender, receiver) = EventLoopSender::standalone().expect("独立命令通道必须可创建");
    sender
        .try_send(Msg::Input(Cow::Borrowed(b"")))
        .expect("空输入无副作用地接受");
    assert!(receiver.try_recv().is_err(), "空输入不得占用命令队列");
}

/// 重连接管后旧 worker 的显示命令不得写入共享网格，退出事件也不得
/// 经替换后的代理进入新会话通道。
#[test]
fn stale_worker_after_reconnect_cannot_mutate_grid_or_reach_new_proxy() {
    use std::sync::{Arc, Mutex};

    use crate::index::{Column, Line, Point, Side};
    use crate::selection::{Selection, SelectionCommand, SelectionType};

    #[derive(Clone, Default)]
    struct Collector(Arc<Mutex<Vec<&'static str>>>);

    impl EventListener for Collector {
        fn send_event(&self, event: Event) {
            if matches!(event, Event::Exit) {
                self.0.lock().unwrap().push("exit");
            }
        }
    }

    struct IdlePty {
        reader: io::Empty,
        writer: io::Sink,
    }

    impl tty::EventedReadWrite for IdlePty {
        type Reader = io::Empty;
        type Writer = io::Sink;

        unsafe fn register(
            &mut self,
            _: &Arc<Poller>,
            _: polling::Event,
            _: polling::PollMode,
        ) -> io::Result<()> {
            Ok(())
        }

        fn reregister(
            &mut self,
            _: &Arc<Poller>,
            _: polling::Event,
            _: polling::PollMode,
        ) -> io::Result<()> {
            Ok(())
        }

        fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()> {
            Ok(())
        }

        fn reader(&mut self) -> &mut Self::Reader {
            &mut self.reader
        }

        fn writer(&mut self) -> &mut Self::Writer {
            &mut self.writer
        }
    }

    impl event::OnResize for IdlePty {
        fn on_resize(&mut self, _: WindowSize) {}
    }

    impl tty::EventedPty for IdlePty {
        fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
            None
        }

        fn read_before(&mut self, _: tty::OutputWatermark, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    let old_proxy = Collector::default();
    let new_proxy = Collector::default();
    let terminal = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &TermSize::new(20, 2),
        old_proxy.clone(),
    )));
    let mut event_loop = EventLoop::new(
        terminal.clone(),
        old_proxy.clone(),
        IdlePty {
            reader: io::empty(),
            writer: io::sink(),
        },
        false,
        WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        },
    )
    .unwrap();
    let sender = event_loop.channel();
    let selection = Selection::new(
        SelectionType::Simple,
        Point::new(Line(0), Column(0)),
        Side::Left,
    );
    sender
        .try_send(Msg::Select(SelectionCommand::Set(Some(selection))))
        .unwrap();

    // 新 worker 接管：替换代理并推进网格代次；旧 worker 的排队命令仍到达。
    {
        let mut terminal = terminal.lock();
        terminal.replace_event_proxy(new_proxy.clone());
        terminal.begin_reconnect();
    }
    let mut state = State::default();
    event_loop.drain_recv_channel(&mut state).unwrap();
    assert!(
        terminal.lock().selection.is_none(),
        "旧代次显示命令不得写入重连后的网格"
    );

    event_loop.notify_exit();
    assert_eq!(*old_proxy.0.lock().unwrap(), ["exit"]);
    assert!(
        new_proxy.0.lock().unwrap().is_empty(),
        "旧 worker 退出事件不得进入新会话通道"
    );
}

/// 全选命令覆盖回滚与当前屏幕；命令只改选区，不写 PTY。
#[test]
fn select_all_covers_scrollback_and_screen() {
    use crate::selection::SelectionCommand;

    let mut term = Term::new(Config::default(), &TermSize::new(20, 3), VoidListener);
    let mut stream = StreamProcessor::default();
    for i in 0..6 {
        stream.feed(&mut term, &VoidListener, format!("line {i}\r\n").as_bytes());
    }

    assert!(apply_display_command(
        &mut term,
        &Msg::Select(SelectionCommand::SelectAll)
    ));
    assert_eq!(
        term.selection_to_string().as_deref(),
        Some("line 0\nline 1\nline 2\nline 3\nline 4\nline 5")
    );
    assert!(!apply_display_command(
        &mut term,
        &Msg::Input(Cow::Borrowed(b"input"))
    ));

    // 空画面全选不产生只含空格的伪选区。
    let mut blank = Term::new(Config::default(), &TermSize::new(20, 3), VoidListener);
    assert!(apply_display_command(
        &mut blank,
        &Msg::Select(SelectionCommand::SelectAll)
    ));
    assert_eq!(blank.selection_to_string(), None);
}

// ─── DA1/DSR 接管族（旧栈 reader_tests 语义迁移 + 状态机新增）───

// ─── count_da1_queries 纯函数族 ───

// ─── mirror_dsr_query / should_answer_dsr 纯函数族 ───

// ─── apply_output_strip 纯函数族 ───

// ─── strip_da1_queries 纯函数族 ───

// ─── strip_dsr_queries 纯函数族（Win10 门控剥离）───

// ─── split_trailing_query_prefix 纯函数族 ───

// ─── inject_da1_response / inject_cpr_response 动作级（Vec 直当 writer）───

// ─── strip_and_answer 状态机族（接管合并防回归，新增）───
