//! 日志:stdout + 按需文件双写(照上游 logging.rs 裁剪,legacy 壳臂删除:
//! message bar 事件汇、winit 代理随旧壳消亡)。
//!
//! 主程序在启动链中恰好调用一次 [`initialize`]。console 子系统下
//! 从 shell 启动时 stdout 有效;双击启动无控制台,写失败静默(诊断落日志文件)。

use std::fs::{File, OpenOptions};
use std::io::{self, LineWriter, Stdout, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use std::{env, process};

use log::{Level, LevelFilter};

/// 环境变量:日志文件路径(启动失败后用户可从此键读回日志位置)。
const LOG_PATH_ENV: &str = "SLTERM_LOG";

/// 环境变量:额外放行的日志 target,分号分隔。
const EXTRA_LOG_TARGETS_ENV: &str = "SLTERM_EXTRA_LOG_TARGETS";

/// 常驻放行 target:自家两 crate + 安全审计通道。gpui/依赖树的 Error/Warn 在
/// max_level=Trace 时放行(见 is_allowed_target),常态不刷屏。
///
/// `audit` = 唯一通道(tracing target 经 log 桥接
/// 落到本 logger);取证面不随常态档位静默。
const ALLOWED_TARGETS: &[&str] = &["slterm_terminal", "slterm", "audit"];

/// 用户配置的额外放行 target。
fn extra_log_targets() -> &'static [String] {
    static EXTRA_LOG_TARGETS: OnceLock<Vec<String>> = OnceLock::new();

    EXTRA_LOG_TARGETS.get_or_init(|| {
        env::var(EXTRA_LOG_TARGETS_ENV).map_or(Vec::new(), |targets| {
            targets.split(';').map(ToString::to_string).collect()
        })
    })
}

/// tracing 的 `log-always` 桥在调用 Logger 前先按全局 max_level 过滤；
/// 必须放到 Info 才能让 audit 的 info 级成功事件抵达 Logger，再由
/// [`runtime_level`] 对所有非 audit 记录恢复常态 Warn 过滤。
const BRIDGE_MAX_LEVEL: LevelFilter = LevelFilter::Info;

/// 运行期生效档位：桥接需要的 Info 映射回常态 Warn；显式 Trace/Error 等
/// 测试或诊断档位保持原值。
fn runtime_level() -> LevelFilter {
    match log::max_level() {
        LevelFilter::Info => LevelFilter::Warn,
        other => other,
    }
}

/// 初始化 logger。verbosity 旗标(-v/-q 抬降档位)归 CLI 重建后接线;
/// 恒定 Warn——无旗标时可调面为空,静默优先于刷屏。
pub fn initialize() -> Result<Option<PathBuf>, log::SetLoggerError> {
    log::set_max_level(BRIDGE_MAX_LEVEL);

    let logger = Logger::new();
    let path = logger.file_path();
    log::set_boxed_logger(Box::new(logger))?;

    Ok(path)
}

pub struct Logger {
    logfile: Mutex<OnDemandLogFile>,
    stdout: Mutex<LineWriter<Stdout>>,
    start: Instant,
}

impl Logger {
    fn new() -> Self {
        Logger {
            logfile: Mutex::new(OnDemandLogFile::new()),
            stdout: Mutex::new(LineWriter::new(io::stdout())),
            start: Instant::now(),
        }
    }

    fn file_path(&self) -> Option<PathBuf> {
        let logfile_lock = self.logfile.lock().ok()?;
        Some(logfile_lock.path().clone())
    }
}

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level() || metadata.target().split(':').next() == Some("audit")
    }

    fn log(&self, record: &log::Record<'_>) {
        // 取 target 的 crate 段(首个 ':' 之前)。
        let index = record
            .target()
            .find(':')
            .unwrap_or_else(|| record.target().len());
        let target = &record.target()[..index];

        // 只放自家 crate;Trace 档下外来 crate 的 Error/Warn 也放行。
        // audit 通道不受常态 Warn 档位压制：成功审计走 info，若按档位
        // 过滤会让"成功写盘"类安全事件在生产日志中消失。
        let max = runtime_level();
        if !level_allowed(record.level(), target, max) || !is_allowed_target(record.level(), target)
        {
            return;
        }

        let message = create_log_message(record, target, self.start);

        if let Ok(mut logfile) = self.logfile.lock() {
            let _ = logfile.write_all(message.as_ref());
        }

        if let Ok(mut stdout) = self.stdout.lock() {
            let _ = stdout.write_all(message.as_ref());
        }
    }

    fn flush(&self) {}
}

fn create_log_message(record: &log::Record<'_>, target: &str, start: Instant) -> String {
    let runtime = start.elapsed();
    let secs = runtime.as_secs();
    let nanos = runtime.subsec_nanos();
    let mut message = format!(
        "[{}.{:0>9}s] [{:<5}] [{}] ",
        secs,
        nanos,
        record.level(),
        target
    );

    // 多行 payload 的续行对齐;不处理全角字符,len 足够。
    let alignment = message.len();

    let lines = record.args().to_string();
    for line in lines.split('\n') {
        let line = format!("{}\n{:width$}", line, "", width = alignment);
        message.push_str(&line);
    }

    // 去掉尾行多余的填充。
    message.truncate(message.len() - alignment);
    message
}

/// 档位判定：audit 通道恒放行，其余按全局最大档位过滤。
fn level_allowed(level: Level, target: &str, max: LevelFilter) -> bool {
    target == "audit" || level <= max
}

/// 旧日志清理候选：本地根下非当前进程的 `slterm-*.log`。
///
/// 目录枚举只属日志所有者；调用方必须在后台执行。
pub(crate) fn cleanup_candidates() -> Vec<(PathBuf, u64)> {
    cleanup_candidates_in(crate::platform::dirs::local_dir(), &log_file_path())
}

fn cleanup_candidates_in(root: &std::path::Path, current: &std::path::Path) -> Vec<(PathBuf, u64)> {
    let ordinary_root = std::fs::symlink_metadata(root).is_ok_and(|metadata| {
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && !crate::platform::file_operations::is_reparse_point(&metadata)
    });
    if !ordinary_root {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.parent() != Some(root) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !name.starts_with("slterm-") || !name.ends_with(".log") || path == current {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink()
            || crate::platform::file_operations::is_reparse_point(&metadata)
            || !metadata.is_file()
        {
            continue;
        }
        candidates.push((path, metadata.len()));
    }
    candidates.sort();
    candidates
}

/// 当前进程日志路径；诊断导出与清理共用同一事实来源。
pub(crate) fn current_log_path() -> PathBuf {
    log_file_path()
}

/// 主日志文件路径：本地数据根下的按进程号日志。
fn log_file_path() -> PathBuf {
    crate::platform::dirs::local_dir().join(format!("slterm-{}.log", process::id()))
}

/// target 是否放行。
fn is_allowed_target(level: Level, target: &str) -> bool {
    match (level, runtime_level()) {
        (Level::Error, LevelFilter::Trace) | (Level::Warn, LevelFilter::Trace) => true,
        _ => ALLOWED_TARGETS.contains(&target) || extra_log_targets().iter().any(|t| t == target),
    }
}

/// 按需创建:进程没写日志就不留空文件;运行中被删则下次写时重建。
struct OnDemandLogFile {
    file: Option<LineWriter<File>>,
    created: Arc<AtomicBool>,
    path: PathBuf,
}

impl OnDemandLogFile {
    fn new() -> Self {
        let path = log_file_path();
        // PID 复用可能留下上一进程同名日志：先轮换旧文件，避免新进程追加
        // 混合或被诊断误读；改名失败时后续首次打开会截断覆盖。
        if path.is_file() {
            let previous = path.with_file_name(format!(
                "slterm-{}-previous-{}.log",
                process::id(),
                uuid::Uuid::now_v7()
            ));
            if std::fs::rename(&path, previous).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }

        // 路径经环境变量发布,启动失败诊断可读回。
        unsafe {
            env::set_var(LOG_PATH_ENV, path.as_os_str());
        }

        OnDemandLogFile {
            path,
            file: None,
            created: Arc::new(AtomicBool::new(false)),
        }
    }

    fn file(&mut self) -> Result<&mut LineWriter<File>, io::Error> {
        // 运行中被删的文件下次写时重建。
        if self.file.is_some() && !self.path.as_path().exists() {
            self.file = None;
        }

        if self.file.is_none() {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&self.path);

            match file {
                Ok(file) => {
                    self.file = Some(io::LineWriter::new(file));
                    self.created.store(true, Ordering::Relaxed);
                    let _ = writeln!(
                        io::stdout(),
                        "Created log file at \"{}\"",
                        self.path.display()
                    );
                }
                Err(e) => {
                    let _ = writeln!(io::stdout(), "Unable to create log file: {e}");
                    return Err(e);
                }
            }
        }

        Ok(self.file.as_mut().unwrap())
    }

    fn path(&self) -> &PathBuf {
        &self.path
    }
}

impl Write for OnDemandLogFile {
    fn write(&mut self, buf: &[u8]) -> Result<usize, io::Error> {
        self.file()?.write(buf)
    }

    fn flush(&mut self) -> Result<(), io::Error> {
        self.file()?.flush()
    }
}

#[cfg(test)]
mod logging_tests {
    use super::*;
    use log::Log as _;

    #[test]
    fn allowed_targets_cover_own_crates_and_trace_escape() {
        assert!(is_allowed_target(Level::Info, "slterm"));
        assert!(is_allowed_target(Level::Info, "slterm_terminal"));
        // 未知 target 在常态档位下不放行,Trace 档下 Error/Warn 放行。
        log::set_max_level(LevelFilter::Warn);
        assert!(!is_allowed_target(Level::Info, "gpui"));
        assert!(!is_allowed_target(Level::Warn, "gpui"));
        log::set_max_level(LevelFilter::Trace);
        assert!(is_allowed_target(Level::Warn, "gpui"));
        assert!(!is_allowed_target(Level::Info, "gpui"));
        log::set_max_level(LevelFilter::Warn);
    }

    /// 成功审计走 info 级；常态 Warn 档位不得把审计成功事件过滤掉。
    #[test]
    fn audit_records_bypass_the_warn_level_gate() {
        assert!(level_allowed(Level::Info, "audit", LevelFilter::Warn));
        assert!(level_allowed(Level::Info, "audit", LevelFilter::Error));
        assert!(!level_allowed(Level::Info, "slterm", LevelFilter::Warn));
        assert!(level_allowed(Level::Warn, "slterm", LevelFilter::Warn));
    }

    /// 默认桥接档位下 audit info 事件真实抵达 Logger 文件，普通 info 仍静默。
    #[test]
    fn audit_info_reaches_logger_while_default_info_is_filtered() {
        let previous = log::max_level();
        log::set_max_level(super::BRIDGE_MAX_LEVEL);
        assert_eq!(runtime_level(), LevelFilter::Warn);
        let logger = Logger::new();
        let token = format!("audit-probe-{}", uuid::Uuid::now_v7());
        let quiet = format!("quiet-probe-{}", uuid::Uuid::now_v7());
        let audit_args = format_args!("{token}");
        let audit = log::Record::builder()
            .args(audit_args)
            .level(Level::Info)
            .target("audit")
            .build();
        let quiet_args = format_args!("{quiet}");
        let own_info = log::Record::builder()
            .args(quiet_args)
            .level(Level::Info)
            .target("slterm")
            .build();
        assert!(
            logger.enabled(
                &log::Metadata::builder()
                    .level(Level::Info)
                    .target("audit")
                    .build()
            ),
            "audit info 必须通过 Logger 门控"
        );
        logger.log(&audit);
        logger.log(&own_info);
        let content = std::fs::read_to_string(log_file_path()).unwrap_or_default();
        assert!(content.contains(&token), "audit info 必须落入日志文件");
        assert!(!content.contains(&quiet), "常态默认下普通 info 仍不得刷屏");
        log::set_max_level(previous);
    }

    /// 主日志文件归本地数据根，不散落在系统临时目录。
    #[test]
    fn log_file_lives_under_the_local_data_root() {
        let path = log_file_path();
        assert_eq!(path.parent(), Some(crate::platform::dirs::local_dir()));
    }

    #[test]
    fn log_message_aligns_continuation_lines() {
        let record = log::Record::builder()
            .args(format_args!("first\nsecond"))
            .level(Level::Info)
            .target("slterm")
            .build();
        let message = create_log_message(&record, "slterm", Instant::now());
        let lines: Vec<&str> = message.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("first"));
        // 续行缩进到 payload 起点。
        let indent = lines[1].len() - lines[1].trim_start().len();
        assert_eq!(indent, lines[0].find("first").unwrap());
        assert!(lines[1].ends_with("second"));
    }
    /// 同 PID 旧日志不得阻塞或混入新进程日志，并被轮换到可清理位置。
    #[test]
    fn on_demand_log_file_rotates_stale_same_pid_log() {
        let path = log_file_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let stale = "stale-old-pid-content";
        std::fs::write(&path, stale).unwrap();

        let mut logfile = OnDemandLogFile::new();
        logfile.write_all(b"fresh-line\n").unwrap();
        logfile.flush().unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "fresh-line\n");
        assert!(!content.contains(stale));
        let rotated = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                name.starts_with(&format!("slterm-{}-previous-", process::id()))
                    && std::fs::read_to_string(entry.path()).is_ok_and(|text| text == stale)
            });
        assert!(rotated, "旧日志必须轮换保留且不混入新日志");
        let _ = std::fs::remove_file(&path);
        if let Ok(entries) = std::fs::read_dir(path.parent().unwrap()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with(&format!("slterm-{}-previous-", process::id())) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    /// 清理候选排除当前日志与非日志文件。
    #[test]
    fn cleanup_candidates_skip_current_log_and_unrelated_files() {
        let temp = tempfile::tempdir().unwrap();
        let current = temp.path().join("slterm-1.log");
        let stale = temp.path().join("slterm-2.log");
        std::fs::write(&current, b"cur").unwrap();
        std::fs::write(&stale, b"old").unwrap();
        std::fs::write(temp.path().join("other.txt"), b"x").unwrap();
        let candidates = cleanup_candidates_in(temp.path(), &current);
        assert_eq!(candidates, vec![(stale, 3)]);
    }

    #[test]
    fn cleanup_candidates_reject_junction_root() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("slterm-2.log"), b"old").unwrap();
        let link = temp.path().join("logs");
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                link.to_str().unwrap(),
                outside.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(cleanup_candidates_in(&link, &link.join("slterm-1.log")).is_empty());
    }
}
