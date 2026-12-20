//! GPUI 外的单实例端点开放与全局退出所有者：发布发现、停止服务、回收 writer 并提交正常退出事实。

use std::sync::mpsc;

use super::{
    FinalCommitDecision, FinalShutdownOutcome, SingleInstanceCleanup, WorkspaceWriterRuntime,
    shutdown_single_instance_service,
};
use crate::persistence::workspace_writer::WorkspaceWriterError;
use crate::single_instance::SingleInstanceService;

const GLOBAL_CLOSE_CAPACITY: usize = 1;

/// 窗口只提交请求；单实例端点与 writer 始终由工作线程独占。
#[derive(Clone)]
pub(crate) struct GlobalCloseClient {
    requests: mpsc::SyncSender<GlobalCloseRequest>,
    // 不发送消息；全部窗口 client 与运行时 client 断开即撤销开放权。
    _open_lifecycle: mpsc::SyncSender<()>,
}

pub(crate) type GlobalCloseResponse =
    mpsc::Receiver<Result<FinalShutdownOutcome, GlobalCloseError>>;
/// 强制退出回执：只表示单实例端点与 writer 已停止，不代表正常退出事实。
pub(crate) type GlobalForceCloseResponse = mpsc::Receiver<Result<(), GlobalCloseError>>;
pub(crate) type GlobalInstanceOpenResponse = mpsc::Receiver<Result<(), GlobalInstanceOpenError>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GlobalInstanceOpenError;

enum GlobalCloseRequest {
    OpenInstanceEndpoint {
        completion: mpsc::SyncSender<Result<(), GlobalInstanceOpenError>>,
    },
    Close {
        completion: mpsc::SyncSender<Result<FinalShutdownOutcome, GlobalCloseError>>,
        owner: Option<isize>,
    },
    /// 强制退出：停止单实例端点与 writer，不冲刷待写、不写正常退出事实。
    ForceClose {
        completion: mpsc::SyncSender<Result<(), GlobalCloseError>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlobalCloseRequestError {
    Full,
    Disconnected,
}

#[derive(Debug)]
pub(crate) enum GlobalCloseError {
    SingleInstanceCleanupFailed,
    Writer(WorkspaceWriterError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlobalCloseSummary {
    Completed,
    Abandoned,
    ForceClosed,
    Failed,
}

pub(crate) struct GlobalCloseRuntime {
    client: GlobalCloseClient,
    worker: std::thread::JoinHandle<GlobalCloseSummary>,
}

impl GlobalCloseClient {
    /// 每次请求使用独立容量一回执，避免壳事件洪峰丢失退出结果。
    pub(crate) fn request(
        &self,
        owner: Option<isize>,
    ) -> Result<GlobalCloseResponse, GlobalCloseRequestError> {
        let (completion, response) = mpsc::sync_channel(1);
        self.requests
            .try_send(GlobalCloseRequest::Close { completion, owner })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => GlobalCloseRequestError::Full,
                mpsc::TrySendError::Disconnected(_) => GlobalCloseRequestError::Disconnected,
            })?;
        Ok(response)
    }

    /// 强制退出：不冲刷待写、不提交正常退出；窗口在回执后无条件销毁。
    pub(crate) fn request_force(
        &self,
    ) -> Result<GlobalForceCloseResponse, GlobalCloseRequestError> {
        let (completion, response) = mpsc::sync_channel(1);
        self.requests
            .try_send(GlobalCloseRequest::ForceClose { completion })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => GlobalCloseRequestError::Full,
                mpsc::TrySendError::Disconnected(_) => GlobalCloseRequestError::Disconnected,
            })?;
        Ok(response)
    }

    /// 首帧可服务后请求后台发布单实例端点；前台只取得独立回执，不等待文件 I/O。
    pub(crate) fn open_instance_endpoint(
        &self,
    ) -> Result<GlobalInstanceOpenResponse, GlobalCloseRequestError> {
        let (completion, response) = mpsc::sync_channel(1);
        self.requests
            .try_send(GlobalCloseRequest::OpenInstanceEndpoint { completion })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => GlobalCloseRequestError::Full,
                mpsc::TrySendError::Disconnected(_) => GlobalCloseRequestError::Disconnected,
            })?;
        Ok(response)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn disconnected_for_test() -> Self {
        let (requests, receiver) = mpsc::sync_channel(GLOBAL_CLOSE_CAPACITY);
        drop(receiver);
        let (open_lifecycle, _open_lifecycle_rx) = mpsc::sync_channel(1);
        Self {
            requests,
            _open_lifecycle: open_lifecycle,
        }
    }
}

trait InstanceEndpoint: Send {
    fn open(&mut self) -> std::io::Result<()>;
    fn shutdown(&mut self) -> SingleInstanceCleanup;
}

struct SingleInstanceEndpoint {
    service: Option<SingleInstanceService>,
}

impl InstanceEndpoint for SingleInstanceEndpoint {
    fn open(&mut self) -> std::io::Result<()> {
        match self.service.as_mut() {
            Some(service) => service.publish_discovery(),
            None => Ok(()),
        }
    }

    fn shutdown(&mut self) -> SingleInstanceCleanup {
        shutdown_single_instance_service(self.service.as_mut())
    }
}

#[cfg(test)]
struct CallbackEndpoint<F>(F);

#[cfg(test)]
impl<F> InstanceEndpoint for CallbackEndpoint<F>
where
    F: FnMut() -> SingleInstanceCleanup + Send,
{
    fn open(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn shutdown(&mut self) -> SingleInstanceCleanup {
        self.0()
    }
}

type WorkerEndpoint = Box<dyn InstanceEndpoint>;
type WorkerDecision =
    Box<dyn FnMut(Option<isize>) -> Result<FinalCommitDecision, WorkspaceWriterError> + Send>;
type WorkerParts = (WorkspaceWriterRuntime, WorkerEndpoint, WorkerDecision);
type WorkerMain = Box<dyn FnOnce() -> GlobalCloseSummary + Send>;

impl GlobalCloseRuntime {
    pub(crate) fn start(
        runtime: WorkspaceWriterRuntime,
        single_instance: Option<SingleInstanceService>,
    ) -> std::io::Result<Self> {
        let endpoint: WorkerEndpoint = Box::new(SingleInstanceEndpoint {
            service: single_instance,
        });
        let decide: WorkerDecision =
            Box::new(
                |owner| match crate::platform::close_dialog::retry_final_commit(owner) {
                    Ok(true) => Ok(FinalCommitDecision::Retry),
                    Ok(false) => Ok(FinalCommitDecision::Abandon),
                    Err(_) => Err(WorkspaceWriterError::FinalCommitDecisionFailed),
                },
            );
        Self::start_with_spawn((runtime, endpoint, decide), spawn_worker)
    }

    #[cfg(test)]
    pub(crate) fn start_with_endpoint(
        runtime: WorkspaceWriterRuntime,
        endpoint: impl FnMut() -> SingleInstanceCleanup + Send + 'static,
        decide: impl FnMut() -> FinalCommitDecision + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start_with_endpoint_and_spawn(runtime, endpoint, decide, spawn_worker)
    }

    #[cfg(test)]
    fn start_with_endpoint_and_spawn(
        runtime: WorkspaceWriterRuntime,
        endpoint: impl FnMut() -> SingleInstanceCleanup + Send + 'static,
        mut decide: impl FnMut() -> FinalCommitDecision + Send + 'static,
        spawn: impl FnOnce(WorkerMain) -> std::io::Result<std::thread::JoinHandle<GlobalCloseSummary>>,
    ) -> std::io::Result<Self> {
        let endpoint: WorkerEndpoint = Box::new(CallbackEndpoint(endpoint));
        let decide: WorkerDecision = Box::new(move |_| Ok(decide()));
        Self::start_with_spawn((runtime, endpoint, decide), spawn)
    }

    fn start_with_spawn(
        parts: WorkerParts,
        spawn: impl FnOnce(WorkerMain) -> std::io::Result<std::thread::JoinHandle<GlobalCloseSummary>>,
    ) -> std::io::Result<Self> {
        let (requests, receiver) = mpsc::sync_channel(GLOBAL_CLOSE_CAPACITY);
        let (open_lifecycle, open_lifecycle_rx) = mpsc::sync_channel(1);
        let (handoff, handoff_receiver) = mpsc::sync_channel(1);
        let main: WorkerMain = Box::new(move || match handoff_receiver.recv() {
            Ok((runtime, endpoint, decide)) => {
                run_worker(runtime, receiver, open_lifecycle_rx, endpoint, decide)
            }
            Err(_) => GlobalCloseSummary::Failed,
        });
        let worker = match spawn(main) {
            Ok(worker) => worker,
            Err(error) => {
                cleanup_unstarted(parts);
                return Err(error);
            }
        };
        if let Err(error) = handoff.send(parts) {
            cleanup_unstarted(error.0);
            let _ = worker.join();
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "global close worker handoff failed",
            ));
        }
        Ok(Self {
            client: GlobalCloseClient {
                requests,
                _open_lifecycle: open_lifecycle,
            },
            worker,
        })
    }

    pub(crate) fn client(&self) -> GlobalCloseClient {
        self.client.clone()
    }

    /// 正常路径工作线程已完成；异常窗口退出时在断开后执行兜底回收。
    pub(crate) fn join(self) -> std::thread::Result<GlobalCloseSummary> {
        let Self { client, worker } = self;
        drop(client);
        worker.join()
    }
}

fn spawn_worker(main: WorkerMain) -> std::io::Result<std::thread::JoinHandle<GlobalCloseSummary>> {
    std::thread::Builder::new()
        .name("slterm-global-close".to_owned())
        .spawn(main)
}

fn cleanup_unstarted(parts: WorkerParts) {
    let (runtime, mut endpoint, mut decide) = parts;
    let cleanup = endpoint.shutdown();
    match runtime.shutdown_with_fallible_decision(cleanup, || decide(None)) {
        Ok(_) => {}
        Err(error) => log::warn!("unstarted global close cleanup failed: {error}"),
    }
}

fn open_lifecycle_disconnected(open_lifecycle: &mpsc::Receiver<()>) -> bool {
    match open_lifecycle.try_recv() {
        Err(mpsc::TryRecvError::Empty) => false,
        Err(mpsc::TryRecvError::Disconnected) => true,
        Ok(()) => unreachable!("开放生命周期通道只通过断开表达取消"),
    }
}

fn run_worker(
    runtime: WorkspaceWriterRuntime,
    requests: mpsc::Receiver<GlobalCloseRequest>,
    open_lifecycle: mpsc::Receiver<()>,
    mut endpoint: WorkerEndpoint,
    mut decide: WorkerDecision,
) -> GlobalCloseSummary {
    let mut runtime = Some(runtime);
    while let Ok(request) = requests.recv() {
        let (completion, owner) = match request {
            GlobalCloseRequest::OpenInstanceEndpoint { completion } => {
                if open_lifecycle_disconnected(&open_lifecycle) {
                    let _ = completion.send(Err(GlobalInstanceOpenError));
                    continue;
                }
                let mut result = endpoint.open().map_err(|error| {
                    log::warn!("single instance endpoint open failed: {}", error.kind());
                    GlobalInstanceOpenError
                });
                if open_lifecycle_disconnected(&open_lifecycle) {
                    // 开放期间窗口断连：立即撤销刚发布的记录，清理失败留给关闭链重试。
                    let _ = endpoint.shutdown();
                    result = Err(GlobalInstanceOpenError);
                }
                let _ = completion.send(result);
                continue;
            }
            GlobalCloseRequest::ForceClose { completion } => {
                let _ = endpoint.shutdown();
                let outcome = runtime
                    .take()
                    .expect("writer 只能由全局关闭工作线程消费一次")
                    .force_shutdown();
                if let Err(error) = &outcome {
                    log::warn!("forced workspace writer shutdown failed: {error}");
                }
                let succeeded = outcome.is_ok();
                let _ = completion.send(outcome.map_err(GlobalCloseError::Writer));
                return if succeeded {
                    GlobalCloseSummary::ForceClosed
                } else {
                    GlobalCloseSummary::Failed
                };
            }
            GlobalCloseRequest::Close { completion, owner } => (completion, owner),
        };
        if endpoint.shutdown() == SingleInstanceCleanup::Failed {
            let _ = completion.send(Err(GlobalCloseError::SingleInstanceCleanupFailed));
            continue;
        }
        let outcome = runtime
            .take()
            .expect("writer 只能由全局关闭工作线程消费一次")
            .shutdown_with_fallible_decision(SingleInstanceCleanup::Succeeded, || decide(owner));
        let summary = summarize(&outcome);
        if let Err(error) = &outcome {
            log::warn!("workspace writer shutdown failed: {error}");
        }
        let _ = completion.send(outcome.map_err(GlobalCloseError::Writer));
        return summary;
    }

    // 异常窗口退出也兜底回收；只有单实例端点、writer 与最终提交全部成功才写正常退出。
    let single_instance_cleanup = endpoint.shutdown();
    let outcome = runtime
        .take()
        .expect("兜底关闭前 writer 必须仍由工作线程持有")
        .shutdown_with_fallible_decision(single_instance_cleanup, || decide(None));
    let summary = summarize(&outcome);
    match outcome {
        Ok(FinalShutdownOutcome::Abandoned) => {
            log::warn!("user abandoned final workspace state commit after explicit warning")
        }
        Err(error) => log::warn!("workspace writer fallback shutdown failed: {error}"),
        Ok(FinalShutdownOutcome::Completed) => {}
    }
    summary
}

fn summarize(outcome: &Result<FinalShutdownOutcome, WorkspaceWriterError>) -> GlobalCloseSummary {
    match outcome {
        Ok(FinalShutdownOutcome::Completed) => GlobalCloseSummary::Completed,
        Ok(FinalShutdownOutcome::Abandoned) => GlobalCloseSummary::Abandoned,
        Err(_) => GlobalCloseSummary::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_shell::{SingleInstanceCleanup, WorkspaceWriterRuntime};
    use crate::persistence::workspace::WorkspaceDatabase;
    use slterm_path::AppPaths;

    #[test]
    fn explicit_open_precedes_endpoint_shutdown_and_close_commit() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let (operations, operation_rx) = mpsc::sync_channel(4);
        struct RecordingEndpoint {
            operations: mpsc::SyncSender<&'static str>,
        }
        impl InstanceEndpoint for RecordingEndpoint {
            fn open(&mut self) -> std::io::Result<()> {
                self.operations.send("open").unwrap();
                Ok(())
            }

            fn shutdown(&mut self) -> SingleInstanceCleanup {
                self.operations.send("shutdown").unwrap();
                SingleInstanceCleanup::Succeeded
            }
        }
        let endpoint: WorkerEndpoint = Box::new(RecordingEndpoint { operations });
        let decide: WorkerDecision = Box::new(|_| Ok(FinalCommitDecision::Retry));
        let global =
            GlobalCloseRuntime::start_with_spawn((runtime, endpoint, decide), spawn_worker)
                .unwrap();
        let client = global.client();

        client
            .open_instance_endpoint()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let closed = client.request(None).unwrap();
        assert_eq!(
            closed
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            FinalShutdownOutcome::Completed
        );
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Completed);
        assert_eq!(operation_rx.try_recv().unwrap(), "open");
        assert_eq!(operation_rx.try_recv().unwrap(), "shutdown");
        assert!(operation_rx.try_recv().is_err());
    }

    /// 强制退出只停止单实例端点与 writer，不提交正常退出事实。
    #[test]
    fn force_close_stops_writer_without_marking_clean_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            || SingleInstanceCleanup::Succeeded,
            || FinalCommitDecision::Retry,
        )
        .unwrap();
        let client = global.client();
        let stopped = client.request_force().unwrap();
        stopped
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::ForceClosed);
        let connection = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        let clean: i64 = connection
            .query_row("SELECT clean_shutdown FROM workspace_meta", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(clean, 0, "强制退出不得标记正常退出");
    }

    #[test]
    fn queued_open_is_cancelled_when_window_clients_disconnect() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let (operations, operation_rx) = mpsc::sync_channel(4);
        struct RecordingEndpoint {
            operations: mpsc::SyncSender<&'static str>,
        }
        impl InstanceEndpoint for RecordingEndpoint {
            fn open(&mut self) -> std::io::Result<()> {
                self.operations.send("open").unwrap();
                Ok(())
            }

            fn shutdown(&mut self) -> SingleInstanceCleanup {
                self.operations.send("shutdown").unwrap();
                SingleInstanceCleanup::Succeeded
            }
        }
        let endpoint: WorkerEndpoint = Box::new(RecordingEndpoint { operations });
        let decide: WorkerDecision = Box::new(|_| Ok(FinalCommitDecision::Retry));
        let (release, release_rx) = mpsc::sync_channel(1);
        let global =
            GlobalCloseRuntime::start_with_spawn((runtime, endpoint, decide), move |main| {
                std::thread::Builder::new().spawn(move || {
                    release_rx.recv().unwrap();
                    main()
                })
            })
            .unwrap();
        let client = global.client();
        let opened = client.open_instance_endpoint().unwrap();

        let GlobalCloseRuntime {
            client: runtime_client,
            worker,
        } = global;
        drop(client);
        drop(runtime_client);
        release.send(()).unwrap();

        assert_eq!(worker.join().unwrap(), GlobalCloseSummary::Completed);
        assert_eq!(
            opened.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Err(GlobalInstanceOpenError))
        );
        assert_eq!(operation_rx.try_recv().unwrap(), "shutdown");
        assert!(operation_rx.try_recv().is_err(), "断连后不得执行已排队开放");
    }

    #[test]
    fn disconnect_during_open_immediately_closes_single_instance_endpoint() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let (operations, operation_rx) = mpsc::sync_channel(4);
        let (release_open, release_open_rx) = mpsc::sync_channel(1);
        struct BlockingEndpoint {
            operations: mpsc::SyncSender<&'static str>,
            release_open: mpsc::Receiver<()>,
        }
        impl InstanceEndpoint for BlockingEndpoint {
            fn open(&mut self) -> std::io::Result<()> {
                self.operations.send("open").unwrap();
                self.release_open.recv().unwrap();
                Ok(())
            }

            fn shutdown(&mut self) -> SingleInstanceCleanup {
                self.operations.send("shutdown").unwrap();
                SingleInstanceCleanup::Succeeded
            }
        }
        let endpoint: WorkerEndpoint = Box::new(BlockingEndpoint {
            operations,
            release_open: release_open_rx,
        });
        let decide: WorkerDecision = Box::new(|_| Ok(FinalCommitDecision::Retry));
        let global =
            GlobalCloseRuntime::start_with_spawn((runtime, endpoint, decide), spawn_worker)
                .unwrap();
        let client = global.client();
        let opened = client.open_instance_endpoint().unwrap();
        assert_eq!(operation_rx.recv().unwrap(), "open");

        let GlobalCloseRuntime {
            client: runtime_client,
            worker,
        } = global;
        drop(client);
        drop(runtime_client);
        release_open.send(()).unwrap();

        assert_eq!(
            opened.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Err(GlobalInstanceOpenError))
        );
        assert_eq!(operation_rx.recv().unwrap(), "shutdown");
        assert_eq!(worker.join().unwrap(), GlobalCloseSummary::Completed);
        assert_eq!(operation_rx.try_recv().unwrap(), "shutdown");
        assert!(operation_rx.try_recv().is_err());
    }

    #[test]
    fn instance_open_failure_is_reported_without_stopping_close_worker() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        struct FailingOpen;
        impl InstanceEndpoint for FailingOpen {
            fn open(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected open failure",
                ))
            }

            fn shutdown(&mut self) -> SingleInstanceCleanup {
                SingleInstanceCleanup::Succeeded
            }
        }
        let endpoint: WorkerEndpoint = Box::new(FailingOpen);
        let decide: WorkerDecision = Box::new(|_| Ok(FinalCommitDecision::Retry));
        let global =
            GlobalCloseRuntime::start_with_spawn((runtime, endpoint, decide), spawn_worker)
                .unwrap();
        let client = global.client();

        assert_eq!(
            client
                .open_instance_endpoint()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            Err(GlobalInstanceOpenError)
        );
        let closed = client.request(None).unwrap();
        assert_eq!(
            closed
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            FinalShutdownOutcome::Completed
        );
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Completed);
    }

    #[test]
    fn endpoint_cleanup_failure_retries_before_writer_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let mut attempts = 0;
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            move || {
                attempts += 1;
                if attempts == 1 {
                    SingleInstanceCleanup::Failed
                } else {
                    SingleInstanceCleanup::Succeeded
                }
            },
            || FinalCommitDecision::Retry,
        )
        .unwrap();
        let client = global.client();

        let first = client.request(None).unwrap();
        assert!(matches!(
            first.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Err(GlobalCloseError::SingleInstanceCleanupFailed))
        ));
        let second = client.request(None).unwrap();
        assert_eq!(
            second
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            FinalShutdownOutcome::Completed
        );
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Completed);
        assert!(
            WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
    }

    #[test]
    fn disconnected_window_still_runs_fallback_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            || SingleInstanceCleanup::Succeeded,
            || FinalCommitDecision::Abandon,
        )
        .unwrap();

        drop(global.client());
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Completed);
        assert!(
            WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
    }

    #[test]
    fn request_channel_full_and_disconnect_are_explicit() {
        let (requests, receiver) = mpsc::sync_channel(GLOBAL_CLOSE_CAPACITY);
        let (open_lifecycle, _open_lifecycle_rx) = mpsc::sync_channel(1);
        let client = GlobalCloseClient {
            requests,
            _open_lifecycle: open_lifecycle,
        };
        let _first = client.request(None).unwrap();
        assert_eq!(
            client.request(None).unwrap_err(),
            GlobalCloseRequestError::Full
        );
        drop(receiver);
        assert_eq!(
            client.request(None).unwrap_err(),
            GlobalCloseRequestError::Disconnected
        );
    }

    #[test]
    fn open_request_channel_full_and_disconnect_are_explicit() {
        let (requests, receiver) = mpsc::sync_channel(GLOBAL_CLOSE_CAPACITY);
        let (open_lifecycle, _open_lifecycle_rx) = mpsc::sync_channel(1);
        let client = GlobalCloseClient {
            requests,
            _open_lifecycle: open_lifecycle,
        };
        let _first = client.open_instance_endpoint().unwrap();
        assert_eq!(
            client.open_instance_endpoint().unwrap_err(),
            GlobalCloseRequestError::Full
        );
        drop(receiver);
        assert_eq!(
            client.open_instance_endpoint().unwrap_err(),
            GlobalCloseRequestError::Disconnected
        );
    }

    /// 真实写线程注入一次冲刷失败后，重试必须保留 writer 所有权并真正提交
    /// 正常退出事实，而不是让关闭工作线程断连。
    #[test]
    fn writer_flush_failure_retries_after_injected_failure_and_commits_clean_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault
            .execute_batch(
                "CREATE TRIGGER reject_final_write BEFORE INSERT ON app_state \
                 BEGIN SELECT RAISE(ABORT, 'injected final write failure'); END;",
            )
            .unwrap();
        runtime
            .client()
            .save_sidebar_state(&slterm_sidebar::SidebarState::default())
            .unwrap();
        let repair_paths = paths.clone();
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            || SingleInstanceCleanup::Succeeded,
            move || {
                // 第一次冲刷失败后解除注入；重试必须由同一 writer 真实落盘。
                let repair = rusqlite::Connection::open(repair_paths.workspace_db_path()).unwrap();
                repair
                    .execute_batch("DROP TRIGGER reject_final_write")
                    .unwrap();
                FinalCommitDecision::Retry
            },
        )
        .unwrap();
        let client = global.client();

        let response = client.request(None).unwrap();
        assert_eq!(
            response
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            FinalShutdownOutcome::Completed
        );
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Completed);
        assert!(
            WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
    }

    /// 冲刷失败后用户选择知情放弃：同一决策链允许退出，但不得写正常退出
    /// 事实，也不得把失败伪装成 Completed。
    #[test]
    fn writer_flush_failure_abandon_exits_without_clean_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let fault = rusqlite::Connection::open(paths.workspace_db_path()).unwrap();
        fault
            .execute_batch(
                "CREATE TRIGGER reject_final_write BEFORE INSERT ON app_state \
                 BEGIN SELECT RAISE(ABORT, 'injected final write failure'); END;",
            )
            .unwrap();
        runtime
            .client()
            .save_sidebar_state(&slterm_sidebar::SidebarState::default())
            .unwrap();
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            || SingleInstanceCleanup::Succeeded,
            || FinalCommitDecision::Abandon,
        )
        .unwrap();
        let client = global.client();

        let response = client.request(None).unwrap();
        assert_eq!(
            response
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            FinalShutdownOutcome::Abandoned
        );
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Abandoned);
        fault
            .execute_batch("DROP TRIGGER reject_final_write")
            .unwrap();
        assert!(
            !WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
    }

    #[test]
    fn spawn_failure_shuts_down_writer_and_failure_forwarder() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();

        let error = match GlobalCloseRuntime::start_with_endpoint_and_spawn(
            runtime,
            || SingleInstanceCleanup::Succeeded,
            || FinalCommitDecision::Retry,
            |_| Err(std::io::Error::other("injected spawn failure")),
        ) {
            Ok(_) => panic!("注入的 spawn 失败不得启动全局所有者"),
            Err(error) => error,
        };

        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        assert!(
            WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn dialog_failure_is_not_abandoned_and_owner_reaches_dialog() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let database = paths.workspace_db_path();
        let mut permissions = std::fs::metadata(&database).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&database, permissions.clone()).unwrap();
        let endpoint: WorkerEndpoint =
            Box::new(CallbackEndpoint(|| SingleInstanceCleanup::Succeeded));
        let decide: WorkerDecision = Box::new(|owner| {
            assert_eq!(owner, Some(1234));
            Err(WorkspaceWriterError::FinalCommitDecisionFailed)
        });
        let global =
            GlobalCloseRuntime::start_with_spawn((runtime, endpoint, decide), spawn_worker)
                .unwrap();
        let client = global.client();

        let response = client.request(Some(1234)).unwrap();
        assert!(matches!(
            response.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Err(GlobalCloseError::Writer(
                WorkspaceWriterError::FinalCommitDecisionFailed
            )))
        ));
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Failed);
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&database, permissions).unwrap();
        assert!(
            !WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown
        );
    }
    #[test]
    fn repeated_endpoint_cleanup_failure_never_forges_clean_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let (events, _event_rx) = std::sync::mpsc::sync_channel(64);
        let runtime = WorkspaceWriterRuntime::start_at(&paths, events).unwrap();
        let global = GlobalCloseRuntime::start_with_endpoint(
            runtime,
            || SingleInstanceCleanup::Failed,
            || FinalCommitDecision::Retry,
        )
        .unwrap();
        let client = global.client();

        for attempt in 0..2 {
            let response = client.request(None).unwrap();
            assert!(
                matches!(
                    response.recv_timeout(std::time::Duration::from_secs(5)),
                    Ok(Err(GlobalCloseError::SingleInstanceCleanupFailed))
                ),
                "第 {} 次重试仍须返回单实例清理失败",
                attempt + 1
            );
        }
        drop(client);
        assert_eq!(global.join().unwrap(), GlobalCloseSummary::Failed);
        assert!(
            !WorkspaceDatabase::open(&paths)
                .unwrap()
                .metadata()
                .unwrap()
                .unwrap()
                .clean_shutdown,
            "单实例清理失败不得提交正常退出"
        );
    }
}
