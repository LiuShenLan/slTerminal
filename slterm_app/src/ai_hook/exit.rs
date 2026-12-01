//! 退出卸载 CLI Hooks：正常与强制退出在最终关闭前清场。
//!
//! 只移除可证明属于本应用的条目与托管材料，不改写集成启用设置；失败只
//! 形成封闭报告（应用内通知 + 审计），下次启动按设置重新注入。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slterm_settings::AgentHook;

use super::local::config_guard::ConfigGuard;
use super::local::hook_journal::HookJournalPort;
use super::local::settings;
use super::local::statusline;

/// 退出卸载总预算；超时不阻断退出。
const EXIT_UNINSTALL_BUDGET: Duration = Duration::from_secs(10);

/// 退出卸载的封闭结果；不携带路径、命令或底层错误文本。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookExitReport {
    /// 未完成卸载的 CLI 集成。
    pub failures: Vec<AgentHook>,
    pub guard_stop_failed: bool,
    pub lock_failed: bool,
    pub budget_exhausted: bool,
    pub statusline_cleanup_failed: bool,
    pub statusline_residue: bool,
    pub journal_pending: bool,
}

impl HookExitReport {
    pub fn problematic(&self) -> bool {
        !self.failures.is_empty()
            || self.guard_stop_failed
            || self.lock_failed
            || self.budget_exhausted
            || self.statusline_cleanup_failed
            || self.statusline_residue
            || self.journal_pending
    }
}

/// 退出卸载端口；实现阻塞于文件 I/O，只允许在后台执行体调用。
pub trait HookExitPort: Send + Sync {
    fn shutdown_and_uninstall(&self) -> HookExitReport;
}

/// 生产实现：先停止自愈 watcher，再经全局锁卸载全部已安装条目。
pub struct ProductionHookExit {
    guard: Mutex<Option<ConfigGuard>>,
    journal: Option<HookJournalPort>,
}

impl ProductionHookExit {
    pub fn new(guard: Option<ConfigGuard>, journal: Option<HookJournalPort>) -> Arc<Self> {
        Arc::new(Self {
            guard: Mutex::new(guard),
            journal,
        })
    }
}

impl HookExitPort for ProductionHookExit {
    fn shutdown_and_uninstall(&self) -> HookExitReport {
        let mut report = HookExitReport::default();
        let guard = self
            .guard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(guard) = guard
            && guard.stop_and_join().is_err()
        {
            report.guard_stop_failed = true;
        }
        let deadline = Instant::now() + EXIT_UNINSTALL_BUDGET;
        let removal = settings::remove_all_with_journal(self.journal.as_ref(), deadline);
        report.failures = removal.failures;
        report.lock_failed = removal.lock_failed;
        report.budget_exhausted = removal.budget_exhausted;
        if let Some(dir) = super::local::claude_config_dir()
            && statusline::cleanup_materials(&dir).is_err()
        {
            report.statusline_cleanup_failed = true;
        }
        report.statusline_residue = super::local::claude_config_dir()
            .is_some_and(|dir| statusline::materials_present(&dir));
        report.journal_pending = self
            .journal
            .as_ref()
            .is_some_and(HookJournalPort::pending_material);
        report
    }
}
