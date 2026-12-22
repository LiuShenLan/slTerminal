//! ConPTY 集成测试层——真机真进程，禁止 mock ConPTY。
//!
//! 覆盖：cmd 全链（spawn→写→读→resize→关闭）、默认 shell 探测链
//! （`resolve_shell`）+ pwsh 集成脚本 OSC 语义、DA1 统一身份(
//! bundled OpenConsole 臂）、bundled 宿主句柄回归（关闭与失败 spawn 后
//! 句柄归还）、`SPAWN_LOCK` + `MAX_PTY_SESSIONS=64` 存活进程容量真验。
//!
//! **串行纪律**：真进程用例必须 `--test-threads=1` 运行；文件内再以
//! `INTEGRATION_LOCK` 兜底——容量用例会吃满会话上限，与任何并行用例
//! 互踩（并行下红灯不是语义失败，是纪律破坏）。
//!
//! **bundled 宿主用例的子进程形态**：句柄计数要求干净进程基线，且侧载
//! 状态（`conpty_status`）是进程级记录——父进程拷贝当前测试 exe 与
//! `vendor/conpty` 文件对到临时目录，以环境变量切换子臂跑同名用例
//! （上游 `windows_pty_lifecycle` 范式）。
#![cfg(windows)]

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, process::Command};

use slterm_terminal::event::WindowSize;
use slterm_terminal::tty::{self, EventedPty, Options, Shell};

// DA1 身份用例(子臂)使用 EventLoop 全链:DA1 代答在读循环的
// StreamProcessor 内,裸 Pty 不经该层。
use slterm_terminal::event_loop::{EventLoop, Msg};
use slterm_terminal::sync::FairMutex;
use slterm_terminal::term::{Config, Term};

/// 标准窗口尺寸（80x24）。
const SIZE: WindowSize = WindowSize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};

/// 集成层进程内全局锁：真机用例串行化兜底（正式纪律仍是
/// `--test-threads=1`；锁防的是漏加参数时容量/句柄用例互踩）。
static INTEGRATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn integration_lock() -> std::sync::MutexGuard<'static, ()> {
    INTEGRATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 构造 shell 选项（白名单三 exe 之一，纯文件名直放行）。
fn options(program: &str, args: &[&str]) -> Options {
    Options {
        shell: Some(Shell::new(
            program.into(),
            args.iter().map(|a| (*a).into()).collect(),
        )),
        ..Options::default()
    }
}

/// 提取 Term 网格文本（含 scrollback history，行尾 trim）。resize 的
/// 光标对账（`conpty_realign`）会把行滚进 history——断言只看可见区会
/// 间歇落空；OSC 被嗅探层消费不进 grid，普通文本在。宽字符占两列，
/// 尾随占位格不产出字符，否则 UTF-8 断言会看到插入的空格子。
fn grid_text<T>(term: &Term<T>) -> String {
    use slterm_terminal::grid::Dimensions as _;
    use slterm_terminal::index::{Column, Line};
    use slterm_terminal::term::cell::Flags;
    let mut out = String::new();
    let history = term.grid().history_size() as i32;
    for row in -history..term.screen_lines() as i32 {
        let mut line = String::new();
        for col in 0..term.columns() {
            let cell = &term.grid()[Line(row)][Column(col)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                line.push(cell.c);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

// ─── bundled 宿主子进程形态辅助 ───

/// 拷贝当前测试 exe 与 vendor/conpty 文件对到独立临时目录（子进程侧载
/// OpenConsole 的认证边界 = exe 旁完整文件对）。返回 (目录, exe 路径)。
fn stage_bundled_host(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = env::temp_dir().join(format!("slterm-integ-{tag}-{}-{stamp}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("{tag}.exe"));
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/conpty");
    for name in ["conpty.dll", "OpenConsole.exe"] {
        fs::copy(fixtures.join(name), dir.join(name)).unwrap();
    }
    (dir, exe)
}

// ─── 用例 1:cmd 全链(spawn → 写命令 → 读输出 → resize → 关闭)───

/// 事件记录 listener:OSC 序列被 StreamProcessor 嗅探消费为事件(不进
/// grid)——壳消费的就是事件,集成断言直接验事件流;`Event::PtyWrite` 是
/// Term 的应答回写请求(DSR/模式报告等),壳职责是回环到 PTY 输入。
#[derive(Clone, Default)]
struct Recorder(Arc<std::sync::Mutex<Vec<slterm_terminal::event::Event>>>);

impl slterm_terminal::event::EventListener for Recorder {
    fn send_event(&self, event: slterm_terminal::event::Event) {
        self.0.lock().unwrap().push(event);
    }
}

impl Recorder {
    fn snapshot(&self) -> Vec<slterm_terminal::event::Event> {
        self.0.lock().unwrap().clone()
    }
}

/// EventLoop 形态驱动辅助:产品真实形态(Pty + EventLoop + Term)——
/// in-box conhost 启动发 DSR 查询等 CPR 应答,代答在 EventLoop 读循环
/// (StreamProcessor)内;窗口外 DSR 交 Term 自答,应答经 `Event::PtyWrite`
/// 发出——本辅助轮询时把 PtyWrite 回环到 `Msg::Input`(壳语义),否则
/// conhost 等不到 CPR 会挂住行编辑。Drop 兜底关闭链:panic 路径也归还
/// 会话名额、不残留子进程。
struct DrivenTerm {
    term: Arc<FairMutex<Term<Recorder>>>,
    recorder: Recorder,
    tx: slterm_terminal::event_loop::EventLoopSender,
    join: Option<slterm_terminal::event_loop::EventLoopHandle<tty::Pty, Recorder>>,
    /// 子进程 PID(conhost 探针用;spawn 时取自 Pty)。
    /// 已回环的 PtyWrite 事件下标(事件列表只增不减)。
    relayed: usize,
}

impl DrivenTerm {
    fn new(opts: &Options) -> Self {
        let recorder = Recorder::default();
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &SIZE,
            recorder.clone(),
        )));
        let pty = tty::new(opts, SIZE).expect("spawn pty");
        let event_loop = EventLoop::new(
            term.clone(),
            recorder.clone(),
            pty,
            opts.drain_on_exit,
            SIZE,
        )
        .unwrap();
        let tx = event_loop.channel();
        let join = event_loop.spawn();
        Self {
            term,
            recorder,
            tx,
            join: Some(join),
            relayed: 0,
        }
    }

    fn input(&self, bytes: &'static [u8]) {
        self.tx.send(Msg::Input(bytes.into())).expect("input 发送");
    }

    /// 壳语义回环:Term 的 PtyWrite 应答(DSR CPR 等)写回 PTY 输入。
    fn relay_pty_writes(&mut self) {
        let events = self.recorder.snapshot();
        while self.relayed < events.len() {
            if let slterm_terminal::event::Event::PtyWrite(text) = &events[self.relayed] {
                let bytes: &'static [u8] = Box::leak(text.clone().into_bytes().into_boxed_slice());
                let _ = self.tx.send(Msg::Input(bytes.into()));
            }
            self.relayed += 1;
        }
    }

    /// 轮询 grid 直到 `stop` 命中或预算尽,返回 grid 文本。
    fn await_grid(&mut self, budget: Duration, stop: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + budget;
        let mut seen = String::new();
        while Instant::now() < deadline {
            self.relay_pty_writes();
            {
                let t = self.term.lock();
                seen = grid_text(&t);
            }
            if stop(&seen) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        seen
    }

    /// 关闭链:Shutdown → join(EventLoop 析构内含 Pty drop 全链)。
    fn shutdown(mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for DrivenTerm {
    fn drop(&mut self) {
        // panic 路径兜底:归还会话名额 + 杀子进程,不留残尸。
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// 超过块数与字节双重预算的真实输出洪峰不得卡死或丢失有序尾部。
#[test]
fn conpty_output_burst_backpressure_preserves_tail() {
    let _guard = integration_lock();
    let mut driven = DrivenTerm::new(&options("cmd.exe", &["/d", "/q", "/k"]));
    driven.input(
        b"for /L %i in (1,1,100000) do @echo FLOOD-%i-0123456789012345678901234567890123456789\r",
    );
    driven.input(b"echo SLTERM-FLOOD-DONE\r");
    // 输入行由 ConPTY 立即回显，DONE 标记在命令执行前就会出现；
    // 必须等到只可能来自输出的末行 FLOOD-100000 才算洪峰真正收尾。
    let grid = driven.await_grid(Duration::from_secs(30), |grid| {
        grid.contains("FLOOD-100000-") && grid.contains("SLTERM-FLOOD-DONE")
    });
    for expected in ["FLOOD-99999-", "FLOOD-100000-", "SLTERM-FLOOD-DONE"] {
        assert!(grid.contains(expected), "洪峰尾部缺少 {expected}");
    }
    driven.shutdown();
}

/// 清理宿主目录：宿主进程可在 ClosePseudoConsole 后异步收尾，Windows
/// 短暂保留映像映射——PermissionDenied 有限重试（上游范式，5s 上界）。
fn cleanup_dir(dir: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match fs::remove_dir_all(dir) {
            Ok(()) => break,
            Err(e)
                if Instant::now() < deadline
                    && e.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("cleanup {}: {e}", dir.display()),
        }
    }
}

// ─── 用例 2:默认 shell 探测链(resolve_shell)+ pwsh 集成 OSC 真验 ───

// ─── 用例 2b:显式 shell 路径同样携带集成脚本 ───

// ─── 用例 3:pwsh 集成范式——shell-integration.ps1 经 EncodedCommand 真跑 ───

// ─── DA1 启动握手与首次输入 ───

// ─── 用例 4:DA1 统一身份——bundled OpenConsole 臂 ───

// ─── 用例 5:bundled 宿主句柄回归(上游 windows_pty_lifecycle 语义)───

/// 进程句柄计数（独占测试进程内才干净，故本用例走子进程形态）。
fn handle_count() -> u32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut count = 0;
    assert_ne!(
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
        0
    );
    count
}

/// 建一个 PTY 随即关闭：给宿主与 shell 300ms 启动（含 busy shell），**不
/// 消费输出**——close 必须能自己 drain 背压管道（语义核心，勿改成读空）。
fn close_pty(opts: &Options) {
    let pty = tty::new(opts, SIZE).expect("create ConPTY");
    std::thread::sleep(Duration::from_millis(300));
    drop(pty);
}

/// 断言句柄归还：预算 = 基线 + 2（两个进程级 lazy wait-pool 句柄，
/// 非 per-PTY 配额）。上游纪律：不得放宽预算吸收 OS 句柄缺陷。
fn assert_handles_return(baseline: u32, phase: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = handle_count();
        if current <= baseline + 2 {
            eprintln!("{phase}: {current} handles (warm baseline {baseline})");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{phase}: 句柄泄漏: {baseline} -> {current}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// bundled conpty 资源在 close 与失败 spawn 后归还（句柄计数前后对比）。
/// 子进程形态：句柄计数须干净进程基线；侧载文件对随 exe 入临时目录。
#[test]
fn bundled_conpty_resources_return_after_close_and_failed_spawn() {
    if env::var_os("SLTERM_HANDLE_CHILD").is_none() {
        let (dir, exe) = stage_bundled_host("handles");
        let status = Command::new(&exe)
            .args([
                "--exact",
                "bundled_conpty_resources_return_after_close_and_failed_spawn",
                "--nocapture",
            ])
            .env("SLTERM_HANDLE_CHILD", "1")
            .status();
        // 宿主可在 ClosePseudoConsole 后异步收尾：清理带有限重试。
        cleanup_dir(&dir);
        assert!(status.unwrap().success(), "句柄回归子臂失败(输出见上)");
        return;
    }
    handle_child_impl();
}

/// 子臂：idle/busy/失败 spawn 三轮八次，句柄归还逐段断言。
fn handle_child_impl() {
    use std::sync::mpsc;
    // drop 死锁必须让用例失败,而不是无限挂住 cargo(上游纪律)。
    let (finished, result) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(|| {
            let idle = options("cmd.exe", &["/d", "/q", "/k"]);
            for _ in 0..3 {
                close_pty(&idle);
            }
            std::thread::sleep(Duration::from_millis(500));
            let baseline = handle_count();

            for _ in 0..8 {
                close_pty(&idle);
            }
            assert_handles_return(baseline, "idle tab close");

            // busy:输出背压下关闭(drain_detached 路径)。
            let busy = options(
                "cmd.exe",
                &[
                    "/d",
                    "/q",
                    "/c",
                    "for /L %i in (1,1,2147483647) do @echo 0123456789012345678901234567890123456789",
                ],
            );
            for _ in 0..8 {
                close_pty(&busy);
            }
            assert_handles_return(baseline, "busy tab close");

            // 失败 spawn:working_directory 不存在 → CreateProcessW 失败,
            // ConPTY 已建——测 conpty 层失败路径的句柄归还(白名单外程序
            // 在更早的白名单层被拒,测不到本路径,故用合法 shell + 假 cwd)。
            let mut failed = options("cmd.exe", &["/d", "/q", "/k"]);
            failed.working_directory =
                Some(std::path::PathBuf::from("C:\\slterm-nonexistent-dir-m24"));
            for _ in 0..8 {
                assert!(tty::new(&failed, SIZE).is_err(), "假 cwd 应使 spawn 失败");
            }
            assert_handles_return(baseline, "failed shell spawn");
        });
        finished.send(outcome.is_ok()).ok();
    });
    assert_eq!(
        result.recv_timeout(Duration::from_secs(90)),
        Ok(true),
        "句柄回归失败或 teardown 90 秒内未完成(负载裕度: bundled 宿主启动税 × 27 轮)"
    );
}

// ─── SPAWN_LOCK 串行化 + 64 个存活进程容量真验 ───

/// 64 个真 PTY 占满后拒绝新启动；一个子进程退出即归还额度，保留其 PTY
/// 显示资源也不得阻挡重试。释放一个存活名额后，四线程并发抢占必须恰一成三拒。
#[test]
fn integration_pty_limit() {
    let _guard = integration_lock();
    let opts = Options {
        conpty_sideload: false,
        ..options("cmd.exe", &["/d", "/q", "/k"])
    };

    let mut held = Vec::new();
    for i in 0..tty::MAX_PTY_SESSIONS {
        held.push(tty::new(&opts, SIZE).unwrap_or_else(|e| panic!("第 {i} 个会话 spawn: {e}")));
    }
    let err = match tty::new(&opts, SIZE) {
        Ok(_) => panic!("第 65 个存活进程必须被拒"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("64"), "拒绝消息应含上限值: {err}");

    // 子进程退出即释放存活额度；旧 Pty 继续保留，供最后画面与滚动使用。
    // SAFETY: 句柄来自仍存活的 Pty；测试只终止自己创建的子进程。
    assert_ne!(
        unsafe {
            windows_sys::Win32::System::Threading::TerminateProcess(
                held[0].child_watcher().raw_handle(),
                0,
            )
        },
        0
    );
    let exit_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if matches!(held[0].next_child_event(), Some(tty::ChildEvent::Exited(_))) {
            break;
        }
        assert!(Instant::now() < exit_deadline, "子进程必须实际退出");
        std::thread::sleep(Duration::from_millis(10));
    }
    let replacement = tty::new(&opts, SIZE).expect("退出后保留旧 PTY 也必须允许重试");
    held.push(replacement);

    // 并发抢名额:释放 1 个 → 4 线程 barrier 同发 → 恰 1 成 3 拒。
    //
    // 成功者必须**保持 Pty 存活到主线程统计完成**再释放。旧写法在线程
    // 内立即 drop,`Pty::drop` 的 session_closed() 会先于其他线程的容量
    // 检查归还名额,让第二个线程合法成功(「2 成功」),断言依赖调度而非锁。
    drop(held.pop());
    let barrier = Arc::new(Barrier::new(4));
    let release = Arc::new(Barrier::new(4 + 1));
    let (tx, rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for _ in 0..4 {
        let barrier = Arc::clone(&barrier);
        let release = Arc::clone(&release);
        let tx = tx.clone();
        let opts = opts.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let pty = tty::new(&opts, SIZE).ok();
            tx.send(pty.is_some()).expect("主线程仍在收集结果");
            // 主线程断言前不得归还名额。
            release.wait();
            drop(pty);
        }));
    }
    drop(tx);
    let mut succeeded = 0;
    for _ in 0..4 {
        if rx.recv().expect("工作线程必须回报结果") {
            succeeded += 1;
        }
    }
    assert_eq!(succeeded, 1, "上限-1 并发抢名额:恰一个成功");
    release.wait();
    for h in handles {
        h.join().unwrap();
    }

    // 归还验证:全部 drop → 名额清空 → 再 spawn 成功。
    drop(held);
    let pty = tty::new(&opts, SIZE).expect("归还后 spawn 应成功");
    drop(pty);
}

// ─── 真实 ConPTY：备用屏、退出尾帧与输出中的 resize ───
