//! 短期原生探测的输出与等待上限;仅在后台线程使用。
//!
//! 补全的 Git 发现是 3s/1MB 双预算的协作式子进程(边界 2):本模块给
//! 出可取消的读取原语——stdout 落临时文件避免后代继承管道导致读线程永不
//! 退出,超时/取消/超量任一命中即终止整个作业对象。

use std::io::{self, Read as _, Seek as _};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// 有界子进程的结构化结局；调用方不得靠错误字符串猜测失败原因。
#[derive(Debug)]
pub(crate) enum ProcessOutputError {
    Spawn(io::Error),
    Io(io::Error),
    Cancelled,
    Timeout,
    OutputLimit { limit: usize },
    Exit(ExitStatus),
}

impl From<io::Error> for ProcessOutputError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 有界子进程的双通道真实输出；非零退出由 `status` 表达。
#[derive(Debug)]
pub(crate) struct ProcessOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

#[derive(Clone, Copy)]
enum OutputBudget {
    Combined(usize),
    Prefix {
        stdout_limit: usize,
        stderr_limit: usize,
    },
}

/// 只保留 stdout 前缀的有界结果；`stdout_truncated` 表示子进程输出超过
/// `stdout_limit`，此时已终止子进程且不承诺真实退出码。
#[derive(Debug)]
pub(crate) struct PrefixProcessOutput {
    pub(crate) status: Option<ExitStatus>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) stdout_truncated: bool,
}

fn run_bounded(
    mut command: Command,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
    budget: OutputBudget,
) -> Result<PrefixProcessOutput, ProcessOutputError> {
    if cancelled() {
        return Err(ProcessOutputError::Cancelled);
    }
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    super::process::configure_process_group(&mut command);
    let mut child = command.spawn().map_err(ProcessOutputError::Spawn)?;
    let group = match super::process::ProcessGroup::attach(&child) {
        Ok(group) => group,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate(&group, &mut child);
                return Err(error.into());
            }
        }
        if cancelled() {
            terminate(&group, &mut child);
            return Err(ProcessOutputError::Cancelled);
        }
        if Instant::now() >= deadline {
            terminate(&group, &mut child);
            return Err(ProcessOutputError::Timeout);
        }
        let lengths = stdout
            .metadata()
            .and_then(|stdout| stderr.metadata().map(|stderr| (stdout.len(), stderr.len())));
        match (lengths, budget) {
            (Ok((stdout_len, stderr_len)), OutputBudget::Combined(limit))
                if stdout_len + stderr_len > limit as u64 =>
            {
                terminate(&group, &mut child);
                return Err(ProcessOutputError::OutputLimit { limit });
            }
            (Ok((_, stderr_len)), OutputBudget::Prefix { stderr_limit, .. })
                if stderr_len > stderr_limit as u64 =>
            {
                terminate(&group, &mut child);
                return Err(ProcessOutputError::OutputLimit {
                    limit: stderr_limit,
                });
            }
            (
                Ok((stdout_len, _)),
                OutputBudget::Prefix {
                    stdout_limit,
                    stderr_limit,
                },
            ) if stdout_len > stdout_limit as u64 => {
                terminate(&group, &mut child);
                stdout.rewind()?;
                stderr.rewind()?;
                return Ok(PrefixProcessOutput {
                    status: None,
                    stdout: read_prefix(stdout, stdout_limit)?,
                    stderr: read_prefix(stderr, stderr_limit)?,
                    stdout_truncated: true,
                });
            }
            (Ok(_), _) => {}
            (Err(error), _) => {
                terminate(&group, &mut child);
                return Err(error.into());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    group.finish();
    if cancelled() {
        return Err(ProcessOutputError::Cancelled);
    }
    match budget {
        OutputBudget::Combined(limit) => {
            stdout.rewind()?;
            stderr.rewind()?;
            let stdout = read_bounded(stdout, limit)?;
            let stderr = read_bounded(stderr, limit)?;
            if stdout.len() + stderr.len() > limit {
                return Err(ProcessOutputError::OutputLimit { limit });
            }
            Ok(PrefixProcessOutput {
                status: Some(status),
                stdout,
                stderr,
                stdout_truncated: false,
            })
        }
        OutputBudget::Prefix {
            stdout_limit,
            stderr_limit,
        } => {
            let stderr_len = stderr.metadata()?.len();
            if stderr_len > stderr_limit as u64 {
                return Err(ProcessOutputError::OutputLimit {
                    limit: stderr_limit,
                });
            }
            stdout.rewind()?;
            stderr.rewind()?;
            let stdout_truncated = stdout.metadata()?.len() > stdout_limit as u64;
            Ok(PrefixProcessOutput {
                status: Some(status),
                stdout: read_prefix(stdout, stdout_limit)?,
                stderr: read_bounded(stderr, stderr_limit)?,
                stdout_truncated,
            })
        }
    }
}

/// 运行命令并分别保留有界 stdout/stderr；调用方决定非零退出的领域语义。
pub(crate) fn run_cancellable(
    command: Command,
    timeout: Duration,
    limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<ProcessOutput, ProcessOutputError> {
    let output = run_bounded(command, timeout, cancelled, OutputBudget::Combined(limit))?;
    let status = output
        .status
        .ok_or(ProcessOutputError::OutputLimit { limit })?;
    Ok(ProcessOutput {
        status,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn read_bounded(output: std::fs::File, limit: usize) -> Result<Vec<u8>, ProcessOutputError> {
    let mut bytes = Vec::new();
    output.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(ProcessOutputError::OutputLimit { limit });
    }
    Ok(bytes)
}

/// 运行命令并最多保留 `stdout_limit` 字节 stdout；首次观察到超限即终止
/// 整个作业对象，避免超大输出全量落盘或进入内存。stderr 仍按 `stderr_limit`
/// 有界并在超限时返回 `OutputLimit`。
pub(crate) fn run_cancellable_prefix(
    command: Command,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<PrefixProcessOutput, ProcessOutputError> {
    run_bounded(
        command,
        timeout,
        cancelled,
        OutputBudget::Prefix {
            stdout_limit,
            stderr_limit,
        },
    )
}

fn read_prefix(mut file: std::fs::File, limit: usize) -> Result<Vec<u8>, ProcessOutputError> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// 运行命令并读取至多 `limit` 字节;非零退出仍按旧合同映射为 `Exit`。
pub(crate) fn read_cancellable(
    command: Command,
    timeout: Duration,
    limit: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>, ProcessOutputError> {
    let output = run_cancellable(command, timeout, limit, cancelled)?;
    if !output.status.success() {
        return Err(ProcessOutputError::Exit(output.status));
    }
    Ok(output.stdout)
}

fn terminate(group: &super::process::ProcessGroup, child: &mut Child) {
    group.terminate(child);
    let _ = child.wait();
}

#[cfg(test)]
mod process_output_tests {
    use super::*;

    #[test]
    fn probes_bound_output_and_reap_timed_out_children() {
        let command = |script: &str| {
            let mut command = Command::new("cmd.exe");
            command.args(["/d", "/c", script]);
            command
        };
        assert_eq!(
            read_cancellable(command("echo ok"), Duration::from_secs(2), 8, &|| false).unwrap(),
            b"ok\r\n"
        );
        assert!(matches!(
            read_cancellable(
                command("echo too-long-output"),
                Duration::from_secs(2),
                2,
                &|| false
            ),
            Err(ProcessOutputError::OutputLimit { limit: 2 })
        ));
        assert!(matches!(
            read_cancellable(
                command("ping -n 20 127.0.0.1 >nul"),
                Duration::from_millis(50),
                1024,
                &|| false
            ),
            Err(ProcessOutputError::Timeout)
        ));
    }

    #[test]
    fn bounded_process_output_preserves_exit_status_and_stderr() {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "echo stdout&echo stderr 1>&2&exit 7"]);

        let output = run_cancellable(command, Duration::from_secs(2), 1024, &|| false).unwrap();

        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"stdout\r\n");
        assert_eq!(output.stderr, b"stderr \r\n");
    }

    #[test]
    fn bounded_process_output_counts_stderr_toward_the_limit() {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "echo too-much-stderr 1>&2"]);

        assert!(matches!(
            run_cancellable(command, Duration::from_secs(2), 4, &|| false),
            Err(ProcessOutputError::OutputLimit { limit: 4 })
        ));
    }

    #[test]
    fn prefix_reader_stops_after_limit_and_preserves_first_bytes() {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "echo abcdefghijklmnopqrstuvwxyz"]);
        let output =
            run_cancellable_prefix(command, Duration::from_secs(2), 4, 1024, &|| false).unwrap();
        assert!(output.stdout_truncated);
        assert_eq!(output.stdout, b"abcd");
        assert!(
            output.status.is_none_or(|status| status.success()),
            "超限路径不得携带失败退出码"
        );

        let mut short = Command::new("cmd.exe");
        short.args(["/d", "/c", "echo ok"]);
        let output =
            run_cancellable_prefix(short, Duration::from_secs(2), 16, 1024, &|| false).unwrap();
        assert!(!output.stdout_truncated);
        assert_eq!(output.stdout, b"ok\r\n");
        assert_eq!(output.status.and_then(|status| status.code()), Some(0));

        let mut stderr = Command::new("cmd.exe");
        stderr.args(["/d", "/c", "echo too-much-stderr 1>&2"]);
        assert!(matches!(
            run_cancellable_prefix(stderr, Duration::from_secs(2), 1024, 4, &|| false),
            Err(ProcessOutputError::OutputLimit { limit: 4 })
        ));
    }

    #[test]
    fn cancelled_probe_reaps_its_child_and_reports_interruption() {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "ping -n 20 127.0.0.1 >nul"]);
        let checks = std::cell::Cell::new(0);
        let error = read_cancellable(command, Duration::from_secs(5), 1024, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 1
        })
        .unwrap_err();
        assert!(matches!(error, ProcessOutputError::Cancelled));
        assert!(
            checks.get() > 1,
            "cancellation occurs after process creation"
        );
    }
}
