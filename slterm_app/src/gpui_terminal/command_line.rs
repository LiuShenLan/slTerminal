//! 可信 Shell 输入跟踪：提示符回显对账与执行确认。
//!
//! OSC 133;C 自身不携带命令行；Agent 命令身份需要从可信输入提取首个程序名。
//! 只保留镜像与一次执行确认所需状态，不提供补全或历史采集。

use slterm_terminal::tty::{ShellKind, shell_kind_of};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mirror {
    Unestablished,
    AwaitingEcho,
    Trusted,
    Invalid,
}

/// 一个逻辑终端独占的本地行镜像；只有真实回显能恢复可信状态。
pub(crate) struct CommandLineTracker {
    supported: bool,
    epoch: Option<u64>,
    line: String,
    mirror: Mirror,
    pending: Option<String>,
}

impl CommandLineTracker {
    pub(crate) fn new(shell_program: Option<&str>) -> Self {
        let supported = shell_program.is_some_and(|program| {
            matches!(
                shell_kind_of(program),
                ShellKind::Pwsh | ShellKind::PowerShell | ShellKind::Cmd
            )
        });
        Self {
            supported,
            epoch: None,
            line: String::new(),
            mirror: Mirror::Unestablished,
            pending: None,
        }
    }

    pub(crate) fn observe_prompt(&mut self, epoch: u64, echo: &str) {
        if !self.supported {
            return;
        }
        if self.epoch != Some(epoch) {
            // 新完整边界结束一切未闭合执行；缺 Done 的旧行不得残留。
            self.epoch = Some(epoch);
            self.pending = None;
            self.line = echo.to_owned();
            self.mirror = Mirror::Trusted;
            return;
        }
        if self.pending.is_some() || self.mirror == Mirror::Invalid {
            return;
        }
        self.mirror = if self.line == echo {
            Mirror::Trusted
        } else {
            Mirror::AwaitingEcho
        };
    }

    pub(crate) fn note_text(&mut self, text: &str) -> bool {
        if text.is_empty() || !self.can_edit() {
            return false;
        }
        self.line.push_str(text);
        self.mirror = Mirror::AwaitingEcho;
        true
    }

    fn can_edit(&self) -> bool {
        self.supported
            && self.epoch.is_some()
            && self.pending.is_none()
            && self.mirror != Mirror::Invalid
    }

    pub(crate) fn backspace(&mut self) -> bool {
        if self.line.is_empty() || !self.can_edit() {
            return false;
        }
        self.line.pop();
        self.mirror = Mirror::AwaitingEcho;
        true
    }

    /// Enter 只产生待决执行；CommandStart 消费一次命令身份。
    pub(crate) fn submit(&mut self) -> bool {
        if !self.supported || self.pending.is_some() {
            return false;
        }
        let line = self.line.trim().to_owned();
        let accepted = self.mirror == Mirror::Trusted
            && !line.is_empty()
            && !line.chars().any(char::is_control);
        self.line.clear();
        self.mirror = Mirror::Invalid;
        if accepted {
            self.pending = Some(line);
        }
        accepted
    }

    pub(crate) fn command_started(&mut self) -> Option<String> {
        self.pending.take()
    }

    pub(crate) fn interrupt(&mut self) {
        self.invalidate();
    }

    /// Readline、历史召回、resize/reset、备用屏或前台接管均走同一失效口。
    pub(crate) fn invalidate(&mut self) {
        self.line.clear();
        self.mirror = Mirror::Invalid;
        self.pending = None;
    }
}

/// 已提交命令行的首词 → 程序身份:小写、剥路径与常见 Windows 启动后缀。
pub(crate) fn extract_program(line: &str) -> Option<String> {
    let first = line.split_whitespace().next()?;
    let base = first
        .trim_matches('"')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first);
    let mut name = base.to_ascii_lowercase();
    for extension in [".exe", ".cmd", ".bat", ".ps1", ".com"] {
        if let Some(stripped) = name.strip_suffix(extension) {
            name = stripped.to_owned();
            break;
        }
    }
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> CommandLineTracker {
        CommandLineTracker::new(Some("cmd.exe"))
    }

    #[test]
    fn echo_mismatch_blocks_trust_until_match() {
        let mut tracker = tracker();
        tracker.observe_prompt(1, "");
        tracker.note_text("git");
        assert_eq!(tracker.mirror, Mirror::AwaitingEcho);
        tracker.observe_prompt(1, "gi");
        assert_eq!(tracker.mirror, Mirror::AwaitingEcho);
        tracker.observe_prompt(1, "git");
        assert_eq!(tracker.mirror, Mirror::Trusted);
    }

    #[test]
    fn command_identity_is_returned_once_after_start() {
        let mut tracker = tracker();
        tracker.observe_prompt(1, "");
        tracker.note_text("echo ok");
        tracker.observe_prompt(1, "echo ok");
        assert!(tracker.submit());
        assert_eq!(tracker.command_started().as_deref(), Some("echo ok"));
        assert_eq!(tracker.command_started(), None, "同一次执行不得重复消费");
    }

    #[test]
    fn readline_and_resize_invalidate_until_a_new_prompt() {
        let mut tracker = tracker();
        tracker.observe_prompt(1, "");
        tracker.note_text("git");
        tracker.observe_prompt(1, "git");
        tracker.invalidate();
        tracker.observe_prompt(1, "");
        assert_eq!(tracker.mirror, Mirror::Invalid, "旧边界不得复活镜像");
        tracker.observe_prompt(2, "");
        tracker.note_text("cd");
        tracker.observe_prompt(2, "cd");
        assert!(tracker.submit());
        assert_eq!(tracker.command_started().as_deref(), Some("cd"));
        tracker.invalidate();
        assert!(!tracker.submit(), "失效行不得进入执行确认");
    }

    #[test]
    fn cancelled_or_unclosed_execution_is_never_returned() {
        let mut tracker = tracker();
        tracker.observe_prompt(1, "");
        tracker.note_text("echo no");
        tracker.observe_prompt(1, "echo no");
        tracker.submit();
        tracker.interrupt();
        assert_eq!(tracker.command_started(), None);

        tracker.observe_prompt(2, "");
        tracker.note_text("echo open");
        tracker.observe_prompt(2, "echo open");
        tracker.submit();
        tracker.observe_prompt(3, "");
        assert_eq!(tracker.command_started(), None, "缺失完成边界不得残留");
    }

    #[test]
    fn backspace_waits_for_the_corrected_echo() {
        let mut tracker = tracker();
        tracker.observe_prompt(1, "");
        tracker.note_text("git");
        tracker.observe_prompt(1, "git");
        assert!(tracker.backspace());
        assert_eq!(tracker.mirror, Mirror::AwaitingEcho);
        tracker.observe_prompt(1, "gi");
        assert_eq!(tracker.mirror, Mirror::Trusted);
    }

    #[test]
    fn unsupported_shell_never_opens_the_mirror() {
        let mut tracker = CommandLineTracker::new(Some("bash.exe"));
        tracker.observe_prompt(1, "");
        assert!(!tracker.note_text("echo no"));
        assert!(!tracker.submit());
        assert_eq!(tracker.command_started(), None);
    }

    #[test]
    fn program_identity_strips_paths_and_launcher_extensions() {
        assert_eq!(extract_program("git status").as_deref(), Some("git"));
        assert_eq!(
            extract_program(r#""C:/Tools/Git/cmd/git.exe" status"#).as_deref(),
            Some("git")
        );
        assert_eq!(
            extract_program(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
                .as_deref(),
            Some("powershell")
        );
        assert_eq!(extract_program("npm.cmd").as_deref(), Some("npm"));
        assert_eq!(extract_program("  "), None);
        assert_eq!(extract_program("\"\""), None);
    }
}
