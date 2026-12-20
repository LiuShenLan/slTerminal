use std::ffi::OsStr;
use std::io::{self, Result};
use std::iter::once;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;

use windows_sys::Win32::System::Threading::TerminateProcess;

use crate::event::{OnResize, WindowSize};
use crate::tty::windows::child::ChildExitWatcher;
use crate::tty::windows::spawn::{JobHandle, LiveProcessReservation};
use crate::tty::{ChildEvent, EventedPty, EventedReadWrite, Options, Shell};

mod blocking;
mod child;
mod cmd_prompt;
mod conpty;
mod environment;
mod process_tree;
mod shell;
mod spawn;

use blocking::{UnblockedReader, UnblockedWriter};
use conpty::Conpty as Backend;
pub use conpty::{ConptyStatus, conpty_status};
pub use environment::{
    Environment, EnvironmentSnapshot, read_environment_snapshot, refresh_environment,
    refresh_environment_from_snapshot,
};
use miow::pipe::{AnonRead, AnonWrite};
use polling::{Event, Poller};
pub use process_tree::{conpty_cursor_probe, has_live_descendant_processes};
pub use shell::{
    ShellKind, resolve_explicit_command, resolve_shell, shell_from_program, shell_kind_of,
};
pub use spawn::{ConptyInputModes, MAX_PTY_SESSIONS, compute_conpty_flags};

pub const PTY_CHILD_EVENT_TOKEN: usize = 1;
pub const PTY_READ_WRITE_TOKEN: usize = 2;

/// CreateProcessW 的 ERROR_DIRECTORY：只允许恢复链据此回退失效工作目录。
pub fn is_invalid_working_directory_error(error: &io::Error) -> bool {
    const ERROR_DIRECTORY: i32 = 267;
    error.raw_os_error() == Some(ERROR_DIRECTORY)
}

type ReadPipe = UnblockedReader<AnonRead>;
type WritePipe = UnblockedWriter<AnonWrite>;

pub struct Pty {
    // XXX: Backend is required to be the first field, to ensure correct drop order. Dropping
    // `conout` before `backend` will cause a deadlock (with Conpty).
    backend: Backend,
    conout: ReadPipe,
    conin: WritePipe,
    child_watcher: ChildExitWatcher,
    /// 存活进程额度；观察到退出时提前归还，PTY 显示资源仍可保留。
    live_process: LiveProcessReservation,
    /// Job Object 句柄（KILL_ON_JOB_CLOSE 孤儿防护）——会话期间持有；
    /// 字段序最末：drop 时最后释放，子进程树由 OS 兜底清空（父崩溃路径
    /// 同理经句柄回收触发同一语义）。
    _job: Option<JobHandle>,
    /// 窗口外 DSR 剥离门控：spawn 时按 OS build 预计算（Win10 家族 = true，
    /// 键事件输入下 CPR 应答即 F3 毒键；Win11+ = false，交 Term 实答）。
    strip_dsr: bool,
    /// bundled OpenConsole 的首条宿主 DA1 只剥离不迟答。
    suppress_bringup_da1: bool,
}

/// PTY 创建入口：`SPAWN_LOCK` 串行化 + 会话容量上限（spawn 规则层）包住
/// `conpty::new` 的 create + spawn 段（锁界）。
pub fn new(config: &Options, window_size: WindowSize) -> Result<Pty> {
    // 用户指定 shell 经白名单深检（core 唯一进程创建口）。显式
    // 命令通道（`-e`）豁免——用户 CLI 直给不构成配置注入面（论证见
    // `Options::explicit_command`）。
    if let Some(shell) = &config.shell
        && !config.explicit_command
    {
        shell::validate_shell_allowlist(shell.program())?;
    }
    spawn::spawn_locked(config, window_size)
}

/// Windows 真实 build 号（RtlGetNtVersionNumbers 低 28 位；高 4 位是构建
/// 类型标志）。ConPTY flags 门控 / Win10 捆绑判定 / DSR 毒链判定共用。
pub(crate) fn get_windows_build_number() -> io::Result<u32> {
    let (_, _, build) = nt_version::get();
    Ok(build & 0x0FFF_FFFF)
}

impl Pty {
    fn new(
        backend: impl Into<Backend>,
        conout: impl Into<ReadPipe>,
        conin: impl Into<WritePipe>,
        child_watcher: ChildExitWatcher,
        job: Option<JobHandle>,
        strip_dsr: bool,
        suppress_bringup_da1: bool,
    ) -> Self {
        Self {
            backend: backend.into(),
            conout: conout.into(),
            conin: conin.into(),
            child_watcher,
            live_process: LiveProcessReservation::default(),
            _job: job,
            strip_dsr,
            suppress_bringup_da1,
        }
    }

    pub fn child_watcher(&self) -> &ChildExitWatcher {
        &self.child_watcher
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // Stop the shell before tearing down the console, so a busy process
        // tree can't keep producing output mid-teardown; the console host
        // CTRL_CLOSEs its remaining clients when it exits. A no-op when the
        // child already exited.
        unsafe {
            TerminateProcess(self.child_watcher.raw_handle(), 0);
        }
        // `backend` drops right after this body, and its ClosePseudoConsole
        // blocks until the host has flushed conout. Nothing polls the
        // terminal anymore at that point: a full pipe would park the reader
        // thread forever and deadlock the close — the "window closed but
        // slterm.exe lingers in task manager" failure. Hand conout to a
        // detached drain thread so the flush always has a consumer.
        self.conout.drain_detached();
    }
}

fn with_key(mut event: Event, key: usize) -> Event {
    event.key = key;
    event
}

impl EventedReadWrite for Pty {
    type Reader = ReadPipe;
    type Writer = WritePipe;

    #[inline]
    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        interest: polling::Event,
        poll_opts: polling::PollMode,
    ) -> io::Result<()> {
        self.conin
            .register(poll, with_key(interest, PTY_READ_WRITE_TOKEN), poll_opts);
        self.conout
            .register(poll, with_key(interest, PTY_READ_WRITE_TOKEN), poll_opts);
        self.child_watcher
            .register(poll, with_key(interest, PTY_CHILD_EVENT_TOKEN));

        Ok(())
    }

    #[inline]
    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        interest: polling::Event,
        poll_opts: polling::PollMode,
    ) -> io::Result<()> {
        self.conin
            .register(poll, with_key(interest, PTY_READ_WRITE_TOKEN), poll_opts);
        self.conout
            .register(poll, with_key(interest, PTY_READ_WRITE_TOKEN), poll_opts);
        self.child_watcher
            .register(poll, with_key(interest, PTY_CHILD_EVENT_TOKEN));

        Ok(())
    }

    #[inline]
    fn deregister(&mut self, _poll: &Arc<Poller>) -> io::Result<()> {
        self.conin.deregister();
        self.conout.deregister();
        self.child_watcher.deregister();

        Ok(())
    }

    #[inline]
    fn reader(&mut self) -> &mut Self::Reader {
        &mut self.conout
    }

    #[inline]
    fn writer(&mut self) -> &mut Self::Writer {
        &mut self.conin
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        let event = match self.child_watcher.event_rx().try_recv() {
            Ok(ev) => Some(ev),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(ChildEvent::Exited(None)),
        };
        if matches!(&event, Some(ChildEvent::Exited(_))) {
            self.live_process.release();
        }
        event
    }

    fn child_pid(&self) -> Option<u32> {
        self.child_watcher.pid().map(std::num::NonZeroU32::get)
    }

    fn child_process_identity(&self) -> Option<crate::tty::ProcessIdentity> {
        self.child_watcher.process_identity()
    }

    fn output_watermark(&self) -> crate::tty::OutputWatermark {
        self.conout.output_watermark()
    }

    fn read_before(
        &mut self,
        watermark: crate::tty::OutputWatermark,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        self.conout.read_before(watermark, buf)
    }

    fn output_closed(&self) -> bool {
        self.conout.is_closed()
    }

    fn strip_dsr_queries(&self) -> bool {
        self.strip_dsr
    }

    fn suppress_bringup_da1(&self) -> bool {
        self.suppress_bringup_da1
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, window_size: WindowSize) {
        self.backend.on_resize(window_size)
    }
}

// Modified per stdlib implementation.
// https://github.com/rust-lang/rust/blob/6707bf0f59485cf054ac1095725df43220e4be20/library/std/src/sys/args/windows.rs#L174
fn push_escaped_arg(cmd: &mut String, arg: &str) {
    let arg_bytes = arg.as_bytes();
    let quote = arg_bytes.iter().any(|c| *c == b' ' || *c == b'\t') || arg_bytes.is_empty();
    if quote {
        cmd.push('"');
    }

    let mut backslashes: usize = 0;
    for x in arg.chars() {
        if x == '\\' {
            backslashes += 1;
        } else {
            if x == '"' {
                // Add n+1 backslashes to total 2n+1 before internal '"'.
                cmd.extend((0..=backslashes).map(|_| '\\'));
            }
            backslashes = 0;
        }
        cmd.push(x);
    }

    if quote {
        // Add n backslashes to total 2n before ending '"'.
        cmd.extend((0..backslashes).map(|_| '\\'));
        cmd.push('"');
    }
}

/// 默认 shell：`shell::resolve_shell` 探测链（pwsh → powershell → cmd
/// 存在性探测 + 白名单深检 + pwsh EncodedCommand 集成）。全部失败必须
/// 向外报错，不得静默回退未经探测的字面量路径。
fn resolved_default_shell() -> Result<Shell> {
    shell::resolve_shell(None)
}

fn cmdline(config: &Options) -> Result<String> {
    let default_shell = if config.shell.is_none() {
        Some(resolved_default_shell()?)
    } else {
        None
    };
    let using_default_shell = config.shell.is_none();
    let shell = config
        .shell
        .as_ref()
        .or(default_shell.as_ref())
        .expect("shell is Some or resolved");

    let mut cmd = String::new();
    push_escaped_arg(&mut cmd, &shell.program);

    for arg in &shell.args {
        cmd.push(' ');
        if config.escape_args || using_default_shell {
            push_escaped_arg(&mut cmd, arg);
        } else {
            cmd.push_str(arg)
        }
    }
    Ok(cmd)
}

/// Converts the string slice into a Windows-standard representation for "W"-
/// suffixed function variants, which accept UTF-16 encoded string values.
pub fn win32_string<S: AsRef<OsStr> + ?Sized>(value: &S) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain(once(0)).collect()
}

#[cfg(test)]
mod test {
    use std::io;

    use crate::tty::windows::{cmdline, is_invalid_working_directory_error, push_escaped_arg};
    use crate::tty::{Options, Shell};

    #[test]
    fn test_escape() {
        let test_set = vec![
            // Basic cases - no escaping needed
            ("abc", "abc"),
            // Cases requiring quotes (space/tab)
            ("", "\"\""),
            (" ", "\" \""),
            ("ab c", "\"ab c\""),
            ("ab\tc", "\"ab\tc\""),
            // Cases with backslashes only (no spaces, no quotes) - no quotes added
            ("ab\\c", "ab\\c"),
            // Cases with quotes only (no spaces) - quotes escaped but no outer quotes
            ("ab\"c", "ab\\\"c"),
            ("\"", "\\\""),
            ("a\"b\"c", "a\\\"b\\\"c"),
            // Cases requiring both quotes and escaping (contains spaces)
            ("ab \"c", "\"ab \\\"c\""),
            ("a \"b\" c", "\"a \\\"b\\\" c\""),
            // Complex real-world cases
            ("C:\\Program Files\\", "\"C:\\Program Files\\\\\""),
            ("C:\\Program Files\\a.txt", "\"C:\\Program Files\\a.txt\""),
            (
                r#"sh -c "cd /home/user; ARG='abc' \""'${SHELL:-sh}" -i -c '"'echo hello'""#,
                r#""sh -c \"cd /home/user; ARG='abc' \\\"\"'${SHELL:-sh}\" -i -c '\"'echo hello'\"""#,
            ),
        ];

        for (input, expected) in test_set {
            let mut escaped_arg = String::new();
            push_escaped_arg(&mut escaped_arg, input);
            assert_eq!(escaped_arg, expected, "Failed for input: {}", input);
        }
    }

    #[test]
    fn invalid_working_directory_error_is_an_exact_spawn_signal() {
        assert!(is_invalid_working_directory_error(
            &io::Error::from_raw_os_error(267)
        ));
        for code in [2, 3, 5] {
            assert!(!is_invalid_working_directory_error(
                &io::Error::from_raw_os_error(code)
            ));
        }
        assert!(!is_invalid_working_directory_error(&io::Error::other(
            "not an OS directory error"
        )));
    }

    #[test]
    fn test_cmdline() {
        let mut options = Options {
            shell: Some(Shell {
                program: "echo".to_string(),
                args: vec!["hello world".to_string()],
            }),
            working_directory: None,
            drain_on_exit: true,
            env: Default::default(),
            env_is_complete: false,
            inherited_env_exclusions: Default::default(),
            escape_args: false,
            // 上游此字面量之后的增量字段:`conpty_sideload` 全域化,
            // `conpty_input_modes`(矩阵默认三态)。
            conpty_sideload: false,
            conpty_input_modes: Default::default(),
            explicit_command: false,
        };
        assert_eq!(cmdline(&options).unwrap(), "echo hello world");

        options.escape_args = true;
        assert_eq!(cmdline(&options).unwrap(), "echo \"hello world\"");
    }
}
