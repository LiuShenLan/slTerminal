//! 工作区 writer 的退出最终提交：非消费式冲刷、显式重试／知情放弃决定与
//! 正常退出标记。只在 GPUI 外的全局关闭工作线程调用。

use super::{
    FinalCommitDecision, FinalShutdownOutcome, SingleInstanceCleanup, WorkspaceWriterRuntime,
};
use crate::persistence::workspace_writer::WorkspaceWriterError;

/// 最终提交失败后的用户决定；`Fail` 只承载决策面自身失败，不得被当作知情放弃。
enum FinalCommitRecovery {
    Retry,
    Abandon,
    Fail(WorkspaceWriterError),
}

impl WorkspaceWriterRuntime {
    /// 强制退出：停止 writer 与失败转发器，不冲刷待写、不写正常退出事实。
    pub(super) fn force_shutdown(self) -> Result<(), WorkspaceWriterError> {
        let Self {
            writer,
            client: _,
            failure_forwarder,
            paths: _,
            metadata: _,
            previous_run: _,
            startup_close_report: _,
        } = self;
        let writer_result = writer.shutdown_discard();
        // 写线程失败也必须先确认转发器终止，不能因 `?` 提前返回而 detach。
        let forwarder_result = failure_forwarder
            .join()
            .map_err(|_| WorkspaceWriterError::Stopped);
        writer_result?;
        forwarder_result?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn shutdown(
        self,
        single_instance_cleanup: SingleInstanceCleanup,
    ) -> Result<(), WorkspaceWriterError> {
        match self.shutdown_internal(single_instance_cleanup, |error| {
            FinalCommitRecovery::Fail(error)
        })? {
            FinalShutdownOutcome::Completed => Ok(()),
            FinalShutdownOutcome::Abandoned => {
                unreachable!("默认最终提交失败路径不得转为知情放弃")
            }
        }
    }

    #[cfg(test)]
    /// 最终提交失败由生产调用方决定重试或承担旧状态恢复后果。
    pub(super) fn shutdown_with_decision(
        self,
        single_instance_cleanup: SingleInstanceCleanup,
        mut decide: impl FnMut() -> FinalCommitDecision,
    ) -> Result<FinalShutdownOutcome, WorkspaceWriterError> {
        self.shutdown_with_fallible_decision(single_instance_cleanup, move || Ok(decide()))
    }

    /// 确认失败不是用户放弃；显式上抛并保持未正常退出。
    pub(super) fn shutdown_with_fallible_decision(
        self,
        single_instance_cleanup: SingleInstanceCleanup,
        mut decide: impl FnMut() -> Result<FinalCommitDecision, WorkspaceWriterError>,
    ) -> Result<FinalShutdownOutcome, WorkspaceWriterError> {
        self.shutdown_internal(single_instance_cleanup, move |_| match decide() {
            Ok(FinalCommitDecision::Retry) => FinalCommitRecovery::Retry,
            Ok(FinalCommitDecision::Abandon) => FinalCommitRecovery::Abandon,
            Err(error) => FinalCommitRecovery::Fail(error),
        })
    }

    fn shutdown_internal(
        self,
        single_instance_cleanup: SingleInstanceCleanup,
        mut on_final_error: impl FnMut(WorkspaceWriterError) -> FinalCommitRecovery,
    ) -> Result<FinalShutdownOutcome, WorkspaceWriterError> {
        let Self {
            writer,
            client: _,
            failure_forwarder,
            paths,
            metadata,
            previous_run: _,
            startup_close_report: _,
        } = self;
        // 第一段是非消费式最终冲刷：失败时 writer 仍由本线程持有，可经同一
        // 显式重试／知情放弃决定重试；不得在此消费最后的重试入口。
        loop {
            match writer.flush() {
                Ok(report) if report.failed == 0 => break,
                Ok(_) => match on_final_error(WorkspaceWriterError::FlushFailed) {
                    FinalCommitRecovery::Retry => continue,
                    FinalCommitRecovery::Abandon => {
                        // 知情放弃：显式回收写线程，但不提交正常退出事实。
                        let _ = writer.shutdown();
                        let _ = failure_forwarder.join();
                        return Ok(FinalShutdownOutcome::Abandoned);
                    }
                    FinalCommitRecovery::Fail(error) => {
                        let _ = writer.shutdown();
                        let _ = failure_forwarder.join();
                        return Err(error);
                    }
                },
                Err(error) => {
                    // 写线程已不可用，无法保留可重试入口；按终态上抛。
                    let _ = failure_forwarder.join();
                    return Err(error);
                }
            }
        }
        let shutdown = writer.shutdown();
        let forwarder = failure_forwarder.join();
        let report = shutdown?;
        if report.failed > 0 {
            // 仅当预冲刷成功后仍有迟到写入失败才可达；writer 已消费，
            // 不能伪造成功或伪造可重试入口。
            return Err(WorkspaceWriterError::FlushFailed);
        }
        forwarder.map_err(|_| WorkspaceWriterError::Stopped)?;
        if single_instance_cleanup == SingleInstanceCleanup::Failed {
            return Err(WorkspaceWriterError::SingleInstanceCleanupFailed);
        }
        loop {
            let result = (|| {
                let mut store = crate::persistence::workspace::WorkspaceDatabase::open(&paths)
                    .map_err(WorkspaceWriterError::Open)?;
                store
                    .mark_clean_shutdown(&metadata.run.run_id)
                    .map_err(WorkspaceWriterError::Metadata)
            })();
            match result {
                Ok(()) => return Ok(FinalShutdownOutcome::Completed),
                Err(error) => match on_final_error(error) {
                    FinalCommitRecovery::Retry => {}
                    FinalCommitRecovery::Abandon => return Ok(FinalShutdownOutcome::Abandoned),
                    FinalCommitRecovery::Fail(error) => return Err(error),
                },
            }
        }
    }
}

#[cfg(test)]
mod force_shutdown_tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::app_shell::{SHELL_EVENT_CAPACITY, WorkspaceWriterRuntime};
    use crate::persistence::workspace_writer::WorkspaceWriter;
    use slterm_path::AppPaths;

    /// writer 已停止时强制关闭仍必须 join 转发线程后再传播错误。
    #[test]
    fn force_shutdown_joins_the_forwarder_even_when_writer_is_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = mpsc::sync_channel(SHELL_EVENT_CAPACITY);
        let (exited_tx, exited_rx) = mpsc::channel();
        let mut runtime = WorkspaceWriterRuntime::start_with(
            &paths,
            events,
            WorkspaceWriter::start,
            move |failures, mut notify| {
                std::thread::Builder::new()
                    .name("test-workspace-forwarder".into())
                    .spawn(move || {
                        while failures.recv().is_ok() {
                            notify();
                        }
                        // 给提前返回的旧实现留出可观测窗口。
                        std::thread::sleep(Duration::from_millis(150));
                        let _ = exited_tx.send(());
                    })
            },
            || Ok(()),
        )
        .unwrap();
        runtime.writer.stop_worker_for_test();

        let error = runtime.force_shutdown();

        assert!(matches!(error, Err(WorkspaceWriterError::Stopped)));
        assert!(
            exited_rx.try_recv().is_ok(),
            "force_shutdown 返回前必须已经 join failure_forwarder"
        );
    }
}
