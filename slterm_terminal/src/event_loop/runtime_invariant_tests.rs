use super::*;

use std::borrow::Cow;
use std::io;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use polling::os::iocp::{CompletionPacket, PollerIocpExt};
use polling::{Event as PollEvent, PollMode, Poller};

use crate::event::VoidListener;
use crate::event::WindowSize;
use crate::event_loop::{EventLoop, EventLoopSendError, Msg, State, StreamProcessor};
use crate::term::test::TermSize;
use crate::term::{Config, Term};

const SIZE: WindowSize = WindowSize {
    num_lines: 2,
    num_cols: 10,
    cell_width: 8,
    cell_height: 16,
};

struct ScriptPty {
    bytes: Vec<u8>,
    position: usize,
    posted: bool,
    reader: io::Empty,
    writer: io::Sink,
}

impl ScriptPty {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            position: 0,
            posted: false,
            reader: io::empty(),
            writer: io::sink(),
        }
    }
}

impl tty::EventedReadWrite for ScriptPty {
    type Reader = io::Empty;
    type Writer = io::Sink;

    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        mut interest: PollEvent,
        _: PollMode,
    ) -> io::Result<()> {
        if !self.posted && !self.bytes.is_empty() {
            self.posted = true;
            interest.key = tty::PTY_READ_WRITE_TOKEN;
            interest.readable = true;
            let _ = poll.post(CompletionPacket::new(interest));
        }
        Ok(())
    }

    fn reregister(&mut self, _: &Arc<Poller>, _: PollEvent, _: PollMode) -> io::Result<()> {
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

impl event::OnResize for ScriptPty {
    fn on_resize(&mut self, _: WindowSize) {}
}

impl tty::EventedPty for ScriptPty {
    fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
        None
    }

    fn read_before(&mut self, _: tty::OutputWatermark, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.bytes.len() - self.position;
        let count = remaining.min(buf.len());
        buf[..count].copy_from_slice(&self.bytes[self.position..self.position + count]);
        self.position += count;
        Ok(count)
    }
}

struct SlowFailPty {
    entered: Option<mpsc::Sender<()>>,
    release: Arc<(Mutex<bool>, Condvar)>,
    reader: io::Empty,
    writer: io::Sink,
}

impl tty::EventedReadWrite for SlowFailPty {
    type Reader = io::Empty;
    type Writer = io::Sink;

    unsafe fn register(&mut self, _: &Arc<Poller>, _: PollEvent, _: PollMode) -> io::Result<()> {
        if let Some(entered) = self.entered.take() {
            let _ = entered.send(());
        }
        let (lock, condvar) = &*self.release;
        let mut go = lock.lock().unwrap();
        while !*go {
            go = condvar.wait(go).unwrap();
        }
        Err(io::Error::other("injected register failure"))
    }

    fn reregister(&mut self, _: &Arc<Poller>, _: PollEvent, _: PollMode) -> io::Result<()> {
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

impl event::OnResize for SlowFailPty {
    fn on_resize(&mut self, _: WindowSize) {}
}

impl tty::EventedPty for SlowFailPty {
    fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
        None
    }

    fn read_before(&mut self, _: tty::OutputWatermark, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

#[test]
fn full_queue_join_returns_and_sender_disconnects_after_worker_exit() {
    let terminal = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &TermSize::new(10, 2),
        VoidListener,
    )));
    let (entered_tx, entered_rx) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let event_loop = EventLoop::new(
        terminal,
        VoidListener,
        SlowFailPty {
            entered: Some(entered_tx),
            release: Arc::clone(&release),
            reader: io::empty(),
            writer: io::sink(),
        },
        false,
        SIZE,
    )
    .unwrap();
    let sender = event_loop.channel();
    let handle = event_loop.spawn();
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("worker 必须进入 register");
    for value in 0..64_u8 {
        sender
            .try_send(Msg::Input(Cow::Owned(vec![value])))
            .expect("容量内输入必须入队");
    }
    assert!(matches!(
        sender.try_send(Msg::Input(Cow::Owned(vec![65]))),
        Err(EventLoopSendError::QueueFull)
    ));
    {
        let (lock, condvar) = &*release;
        *lock.lock().unwrap() = true;
        condvar.notify_all();
    }
    let (done_tx, done_rx) = mpsc::channel();
    let joiner = std::thread::spawn(move || {
        let result = handle.join();
        let _ = done_tx.send(());
        result
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("满队列 join 必须有限时间返回");
    let joined = joiner.join().unwrap().expect("worker 不得 panic");
    let (_returned_loop, _state) = joined;
    assert!(matches!(
        sender.try_send(Msg::Input(Cow::Owned(vec![66]))),
        Err(EventLoopSendError::Disconnected)
    ));
}

#[test]
fn pending_write_queue_is_bounded_and_exit_discards_input() {
    let terminal = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &TermSize::new(10, 2),
        VoidListener,
    )));
    let mut event_loop = EventLoop::new(
        terminal.clone(),
        VoidListener,
        ScriptPty::new(Vec::new()),
        false,
        SIZE,
    )
    .unwrap();
    let sender = event_loop.channel();
    let mut state = State::default();
    for _ in 0..64 {
        sender.try_send(Msg::Input(Cow::Owned(vec![b'a']))).unwrap();
    }
    event_loop.drain_recv_channel(&mut state).unwrap();
    assert_eq!(state.write_list.len(), 64);
    assert_eq!(state.write_list.len(), MAX_PENDING_WRITES);

    // 待写队列里的输入仍占全局 64 条许可，通道与写队列合计不得翻倍。
    assert!(matches!(
        sender.try_send(Msg::Input(Cow::Owned(vec![b'b']))),
        Err(EventLoopSendError::QueueFull)
    ));
    assert!(state.write_list.iter().all(|input| input.as_ref() == b"a"));

    // 字节上限：大块输入后剩余通道消息停在 peek，不继续扩大写队列。
    let terminal_small = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &TermSize::new(10, 2),
        VoidListener,
    )));
    let mut byte_loop = EventLoop::new(
        terminal_small,
        VoidListener,
        ScriptPty::new(Vec::new()),
        false,
        SIZE,
    )
    .unwrap();
    let byte_sender = byte_loop.channel();
    byte_sender
        .try_send(Msg::Input(Cow::Owned(vec![b'x'; MAX_PENDING_WRITE_BYTES])))
        .unwrap();
    byte_sender
        .try_send(Msg::Input(Cow::Owned(vec![b'y'])))
        .unwrap();
    let mut byte_state = State::default();
    byte_loop.drain_recv_channel(&mut byte_state).unwrap();
    assert_eq!(byte_state.write_list.len(), 1);
    assert_eq!(byte_state.queued_write_bytes, MAX_PENDING_WRITE_BYTES);
    assert!(byte_state.pending_writes_full());
    assert!(byte_loop.rx.has_peeked());

    let mut event_loop = EventLoop::new(
        terminal,
        VoidListener,
        ScriptPty::new(Vec::new()),
        false,
        SIZE,
    )
    .unwrap();
    let sender = event_loop.channel();
    let mut state = State {
        pty_active: false,
        ..State::default()
    };
    for _ in 0..3 {
        sender.try_send(Msg::Input(Cow::Owned(vec![b'x']))).unwrap();
    }
    event_loop.drain_recv_channel(&mut state).unwrap();
    assert!(state.write_list.is_empty());
    event_loop.release_cleared_writes(&mut state);
    assert_eq!(event_loop.pending_commands.load(Ordering::Acquire), 0);

    event_loop
        .input_open
        .store(false, std::sync::atomic::Ordering::Release);
    assert!(matches!(
        sender.try_send(Msg::Input(Cow::Owned(vec![b'y']))),
        Err(EventLoopSendError::Disconnected)
    ));
}

#[test]
fn stale_epoch_blocks_read_text_publish_and_sync_flush() {
    #[derive(Clone, Default)]
    struct Frames(Arc<Mutex<usize>>);
    impl EventListener for Frames {
        fn send_event(&self, event: Event) {
            if matches!(event, Event::Frame(_)) {
                *self.0.lock().unwrap() += 1;
            }
        }
    }

    let proxy = Frames::default();
    let terminal = Arc::new(FairMutex::new(Term::new(
        Config::default(),
        &TermSize::new(10, 2),
        proxy.clone(),
    )));
    let mut event_loop = EventLoop::new(
        terminal.clone(),
        proxy.clone(),
        ScriptPty::new(Vec::new()),
        false,
        SIZE,
    )
    .unwrap();
    let mut state = State {
        frame_revision: 7,
        ..State::default()
    };
    state
        .stream
        .feed(&mut *terminal.lock(), &proxy, b"\x1b[?2026hOLD_SYNC");
    assert!(state.stream.sync_bytes_count() > 0);
    {
        let mut terminal = terminal.lock();
        terminal.replace_event_proxy(proxy.clone());
        terminal.begin_reconnect();
    }
    assert!(event_loop.with_current_term(|_| ()).is_none());
    let flushed = event_loop.with_current_term(|t| state.stream.stop_sync(t));
    assert!(flushed.is_none());
    event_loop.publish_frame(&mut state);
    assert_eq!(state.frame_revision, 7);
    assert_eq!(*proxy.0.lock().unwrap(), 0);

    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    event_loop
        .channel()
        .try_send(Msg::ReadText { reply: reply_tx })
        .unwrap();
    event_loop.drain_recv_channel(&mut state).unwrap();
    assert!(reply_rx.try_recv().is_err());
    let text = terminal.lock().scrollback_text();
    assert!(!text.contains("OLD_SYNC"));
}

#[test]
fn startup_strip_is_split_invariant_and_answers_queries_once() {
    let data = b"\x1b]0;pwsh\x07\x1b[2J\x1b[H\x1b[?25l\x1b[6n\x1b[c\x1b]2;title\x1b\\PS> ";
    let mut one_shot = StreamProcessor::default();
    let mut expected_reply = Vec::new();
    let expected_out = one_shot
        .strip_and_answer(data, &mut expected_reply)
        .expect("提示文本必须输出");
    assert_eq!(expected_out, b"PS> ");
    assert!(one_shot.startup_drained);

    for cut in 0..=data.len() {
        let mut stream = StreamProcessor::default();
        let mut reply = Vec::new();
        let mut out = Vec::new();
        if let Some(first) = stream.strip_and_answer(&data[..cut], &mut reply) {
            out.extend(first);
        }
        if let Some(second) = stream.strip_and_answer(&data[cut..], &mut reply) {
            out.extend(second);
        }
        assert_eq!(out, expected_out, "cut={cut}");
        // DA1/CPR 代答在跨块切分时允许两种相对先后，但字节必须完整且不重不漏。
        let reordered = b"\x1b[1;1R\x1b[?64;22c";
        assert!(
            reply == expected_reply || reply == reordered,
            "cut={cut} reply={reply:?}"
        );
        assert!(stream.startup_drained, "cut={cut}");
    }

    let mut stream = StreamProcessor::default();
    let mut reply = Vec::new();
    let mut out = Vec::new();
    for byte in data {
        if let Some(part) = stream.strip_and_answer(std::slice::from_ref(byte), &mut reply) {
            out.extend(part);
        }
    }
    assert_eq!(out, expected_out);
    assert!(
        reply == expected_reply || reply == b"\x1b[1;1R\x1b[?64;22c",
        "reply={reply:?}"
    );
}
