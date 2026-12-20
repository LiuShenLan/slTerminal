//! 快照专用合并待写队列、去抖冲刷、失败通知与线程生命周期。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io;
use std::sync::mpsc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use slterm_document::{DocumentId, DocumentSession};
use slterm_path::AppPaths;

use super::envelope::{DocumentSnapshot, SnapshotStoreError};
use super::store::DocumentSnapshotStore;
use crate::persistence::close::PersistedCloseIntent;

const COMMAND_CAPACITY: usize = 64;
const FAILURE_CAPACITY: usize = 64;
const SNAPSHOT_DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SnapshotFlushReport {
    written: usize,
    deleted: usize,
    failures: Vec<(DocumentId, SnapshotStoreError)>,
}

impl SnapshotFlushReport {
    pub(crate) fn failures(&self) -> &[(DocumentId, SnapshotStoreError)] {
        &self.failures
    }
}

#[derive(Debug)]
pub(crate) enum SnapshotWriterError {
    Spawn(io::Error),
    QueueFull,
    Stopped,
    FlushFailed,
}

impl fmt::Display for SnapshotWriterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Spawn(_) => "快照写线程启动失败",
            Self::QueueFull => "快照写控制队列已满",
            Self::Stopped => "快照写线程已停止",
            Self::FlushFailed => "快照冲刷存在失败，待写内容仍保留",
        })
    }
}

impl std::error::Error for SnapshotWriterError {}

enum SnapshotControl {
    Flush(SyncSender<SnapshotFlushReport>),
    Shutdown {
        response: SyncSender<SnapshotFlushReport>,
        force: bool,
    },
}

enum InboxEntry {
    Write {
        snapshot: Box<DocumentSnapshot>,
        protected: BTreeSet<DocumentId>,
        due: Instant,
    },
    Delete {
        close: Option<Box<PersistedCloseIntent>>,
        due: Instant,
    },
    /// 新脏编辑取消尚未执行的删除。
    CancelDelete,
}

enum PendingSnapshot {
    Write {
        snapshot: Box<DocumentSnapshot>,
        protected: BTreeSet<DocumentId>,
        due: Option<Instant>,
    },
    Delete {
        close: Option<Box<PersistedCloseIntent>>,
        due: Option<Instant>,
    },
}

struct QueueState {
    inbox: BTreeMap<DocumentId, InboxEntry>,
    controls: VecDeque<SnapshotControl>,
    stopped: bool,
}

struct SharedQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

fn lock_state(queue: &SharedQueue) -> MutexGuard<'_, QueueState> {
    queue
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
pub(crate) struct DocumentSnapshotClient {
    queue: Arc<SharedQueue>,
}

impl DocumentSnapshotClient {
    /// 编辑事件非阻塞合并提交；同 Document 仅最新正文等待去抖写入。
    ///
    /// 待写集合按 DocumentId 合并而非逐命令排队：队列满不会丢失
    /// 脏正文、清脏或关闭删除职责。
    pub(crate) fn write(
        &self,
        snapshot: &DocumentSnapshot,
        protected: &BTreeSet<DocumentId>,
    ) -> Result<(), SnapshotWriterError> {
        let mut state = lock_state(&self.queue);
        if state.stopped {
            return Err(SnapshotWriterError::Stopped);
        }
        state.inbox.insert(
            snapshot.document_id(),
            InboxEntry::Write {
                snapshot: Box::new(snapshot.clone()),
                protected: protected.clone(),
                due: Instant::now() + SNAPSHOT_DEBOUNCE,
            },
        );
        self.queue.ready.notify_one();
        Ok(())
    }

    /// 保存完成或撤销清脏转删除；新脏状态会取消尚未执行的删除。
    pub(crate) fn reconcile(&self, session: &DocumentSession) -> Result<(), SnapshotWriterError> {
        let mut state = lock_state(&self.queue);
        if state.stopped {
            return Err(SnapshotWriterError::Stopped);
        }
        let id = session.id();
        if session.is_dirty() {
            let superseded = matches!(
                state.inbox.get(&id),
                Some(InboxEntry::Write { .. } | InboxEntry::CancelDelete)
            );
            if !superseded {
                state.inbox.insert(id, InboxEntry::CancelDelete);
            }
        } else {
            state.inbox.insert(
                id,
                InboxEntry::Delete {
                    close: None,
                    due: Instant::now(),
                },
            );
        }
        self.queue.ready.notify_one();
        Ok(())
    }

    pub(crate) fn delete_closed(
        &self,
        id: DocumentId,
        close: &PersistedCloseIntent,
    ) -> Result<(), SnapshotWriterError> {
        let mut state = lock_state(&self.queue);
        if state.stopped {
            return Err(SnapshotWriterError::Stopped);
        }
        state.inbox.insert(
            id,
            InboxEntry::Delete {
                close: Some(Box::new(close.clone())),
                due: Instant::now(),
            },
        );
        self.queue.ready.notify_one();
        Ok(())
    }

    /// 返回独立容量 1 回执；等待回执只能发生在后台执行体。
    pub(crate) fn flush(&self) -> Result<Receiver<SnapshotFlushReport>, SnapshotWriterError> {
        let mut state = lock_state(&self.queue);
        if state.stopped {
            return Err(SnapshotWriterError::Stopped);
        }
        if state.controls.len() >= COMMAND_CAPACITY {
            return Err(SnapshotWriterError::QueueFull);
        }
        let (response, result) = mpsc::sync_channel(1);
        state.controls.push_back(SnapshotControl::Flush(response));
        self.queue.ready.notify_one();
        Ok(result)
    }

    fn enqueue_shutdown(
        &self,
        force: bool,
    ) -> Result<Receiver<SnapshotFlushReport>, SnapshotWriterError> {
        let mut state = lock_state(&self.queue);
        if state.stopped {
            return Err(SnapshotWriterError::Stopped);
        }
        let (response, result) = mpsc::sync_channel(1);
        state
            .controls
            .push_back(SnapshotControl::Shutdown { response, force });
        self.queue.ready.notify_one();
        Ok(result)
    }
}

/// 快照目录的专用后台所有者；GPUI 前台只持 client，不调用 shutdown。
pub(crate) struct DocumentSnapshotWriter {
    client: Option<DocumentSnapshotClient>,
    worker: Option<JoinHandle<()>>,
    failures: Option<Receiver<(DocumentId, SnapshotStoreError)>>,
}

impl DocumentSnapshotWriter {
    pub(crate) fn start(paths: &AppPaths) -> Result<Self, SnapshotWriterError> {
        Self::start_with_store(DocumentSnapshotStore::new(paths))
    }

    pub(super) fn start_with_store(
        store: DocumentSnapshotStore,
    ) -> Result<Self, SnapshotWriterError> {
        let queue = Arc::new(SharedQueue {
            state: Mutex::new(QueueState {
                inbox: BTreeMap::new(),
                controls: VecDeque::new(),
                stopped: false,
            }),
            ready: Condvar::new(),
        });
        let (failures, failure_receiver) = mpsc::sync_channel(FAILURE_CAPACITY);
        let worker_queue = Arc::clone(&queue);
        let worker = std::thread::Builder::new()
            .name("slterm-document-snapshots".to_owned())
            .spawn(move || worker_main(worker_queue, store, failures))
            .map_err(SnapshotWriterError::Spawn)?;
        Ok(Self {
            client: Some(DocumentSnapshotClient { queue }),
            worker: Some(worker),
            failures: Some(failure_receiver),
        })
    }

    pub(crate) fn client(&self) -> DocumentSnapshotClient {
        self.client
            .as_ref()
            .expect("writer client 仅在退出时移除")
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn start_with_quota(
        paths: &AppPaths,
        quota: u64,
    ) -> Result<Self, SnapshotWriterError> {
        let mut store = DocumentSnapshotStore::new(paths);
        store.total_quota = quota;
        Self::start_with_store(store)
    }

    /// 去抖写失败经有界通道独立上报；flush 回执仍聚合本次全部失败。
    pub(crate) fn take_failures(&mut self) -> Option<Receiver<(DocumentId, SnapshotStoreError)>> {
        self.failures.take()
    }

    /// 后台最终冲刷；失败保留线程与待写集合，修复原因后可由原 owner 重试。
    pub(crate) fn shutdown(&mut self) -> Result<SnapshotFlushReport, SnapshotWriterError> {
        self.stop(false)
    }

    fn stop(&mut self, force: bool) -> Result<SnapshotFlushReport, SnapshotWriterError> {
        let Some(client) = self.client.as_ref().cloned() else {
            return Err(SnapshotWriterError::Stopped);
        };
        // 这是专用后台退出路径，允许等待队列腾出位置，不在 GPUI 前台调用。
        let result = client.enqueue_shutdown(force)?;
        let report = loop {
            match result.recv_timeout(Duration::from_millis(100)) {
                Ok(report) => break report,
                Err(RecvTimeoutError::Timeout) => {
                    if self
                        .worker
                        .as_ref()
                        .is_some_and(std::thread::JoinHandle::is_finished)
                    {
                        self.reap_after_disconnect();
                        return Err(SnapshotWriterError::Stopped);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.reap_after_disconnect();
                    return Err(SnapshotWriterError::Stopped);
                }
            }
        };
        if !report.failures.is_empty() && !force {
            return Err(SnapshotWriterError::FlushFailed);
        }
        self.client.take();
        let worker = self.worker.take().expect("client 存活时 worker 必须存在");
        worker.join().map_err(|_| SnapshotWriterError::Stopped)?;
        if report.failures.is_empty() {
            Ok(report)
        } else {
            Err(SnapshotWriterError::FlushFailed)
        }
    }

    fn reap_after_disconnect(&mut self) {
        self.client.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for DocumentSnapshotWriter {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.stop(true);
        }
    }
}

/// 线程退出时无论正常返回还是 panic 都关闭 client 入口并唤醒等待者。
struct WorkerCloseGuard {
    queue: Arc<SharedQueue>,
}

impl Drop for WorkerCloseGuard {
    fn drop(&mut self) {
        let mut state = lock_state(&self.queue);
        state.stopped = true;
        self.queue.ready.notify_all();
    }
}

fn worker_main(
    queue: Arc<SharedQueue>,
    mut store: DocumentSnapshotStore,
    failures: SyncSender<(DocumentId, SnapshotStoreError)>,
) {
    let _close = WorkerCloseGuard {
        queue: Arc::clone(&queue),
    };
    let mut pending: BTreeMap<DocumentId, PendingSnapshot> = BTreeMap::new();
    let mut failure_channel_full = false;
    loop {
        let (inbox, control, timed_out) = {
            let mut state = lock_state(&queue);
            let mut timed_out = false;
            loop {
                if !state.inbox.is_empty() || !state.controls.is_empty() {
                    break;
                }
                let timeout = pending_due_timeout(&pending);
                let (guard, wait) = queue
                    .ready
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state = guard;
                if wait.timed_out() {
                    timed_out = true;
                    break;
                }
            }
            let inbox = std::mem::take(&mut state.inbox);
            let control = if inbox.is_empty() {
                state.controls.pop_front()
            } else {
                None
            };
            (inbox, control, timed_out)
        };
        if !inbox.is_empty() {
            apply_inbox(&mut pending, inbox);
            continue;
        }
        if let Some(control) = control {
            match control {
                SnapshotControl::Flush(response) => {
                    let report = flush_pending(&mut pending, &mut store);
                    let _ = response.send(report);
                }
                SnapshotControl::Shutdown { response, force } => {
                    let report = flush_pending(&mut pending, &mut store);
                    let complete = report.failures.is_empty() || force;
                    let _ = response.send(report);
                    if complete {
                        return;
                    }
                }
            }
            continue;
        }
        if timed_out {
            flush_due(
                &mut pending,
                &mut store,
                &failures,
                &mut failure_channel_full,
            );
        }
    }
}

fn pending_due_timeout(pending: &BTreeMap<DocumentId, PendingSnapshot>) -> Duration {
    pending
        .values()
        .filter_map(|entry| match entry {
            PendingSnapshot::Write { due, .. } => *due,
            PendingSnapshot::Delete { due, .. } => *due,
        })
        .min()
        .map(|due| due.saturating_duration_since(Instant::now()))
        .unwrap_or(Duration::from_secs(3600))
}

fn apply_inbox(
    pending: &mut BTreeMap<DocumentId, PendingSnapshot>,
    inbox: BTreeMap<DocumentId, InboxEntry>,
) {
    for (id, entry) in inbox {
        match entry {
            InboxEntry::Write {
                snapshot,
                protected,
                due,
            } => {
                pending.insert(
                    id,
                    PendingSnapshot::Write {
                        snapshot,
                        protected,
                        due: Some(due),
                    },
                );
            }
            InboxEntry::Delete { close, due } => {
                pending.insert(
                    id,
                    PendingSnapshot::Delete {
                        close,
                        due: Some(due),
                    },
                );
            }
            InboxEntry::CancelDelete => {
                if matches!(pending.get(&id), Some(PendingSnapshot::Delete { .. })) {
                    pending.remove(&id);
                }
            }
        }
    }
}

fn flush_due(
    pending: &mut BTreeMap<DocumentId, PendingSnapshot>,
    store: &mut DocumentSnapshotStore,
    failures: &SyncSender<(DocumentId, SnapshotStoreError)>,
    failure_channel_full: &mut bool,
) {
    let now = Instant::now();
    let due = pending
        .iter()
        .filter_map(|(id, entry)| match entry {
            PendingSnapshot::Write { due: Some(due), .. } if *due <= now => Some(*id),
            PendingSnapshot::Delete { due: Some(due), .. } if *due <= now => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    for id in due {
        let Some(entry) = pending.remove(&id) else {
            continue;
        };
        match execute_pending(id, entry, store) {
            Ok(()) => {}
            Err((mut entry, error)) => {
                match &mut entry {
                    PendingSnapshot::Write { due, .. } => *due = None,
                    PendingSnapshot::Delete { due, .. } => *due = None,
                }
                pending.insert(id, entry);
                report_failure(failures, failure_channel_full, id, error);
            }
        }
    }
}

fn report_failure(
    failures: &SyncSender<(DocumentId, SnapshotStoreError)>,
    already_full: &mut bool,
    id: DocumentId,
    error: SnapshotStoreError,
) {
    match failures.try_send((id, error)) {
        Ok(()) => *already_full = false,
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
            if !*already_full {
                log::warn!(
                    "document snapshot failure notification unavailable; failures retained in pending state"
                );
                *already_full = true;
            }
        }
    }
}

fn flush_pending(
    pending: &mut BTreeMap<DocumentId, PendingSnapshot>,
    store: &mut DocumentSnapshotStore,
) -> SnapshotFlushReport {
    let mut report = SnapshotFlushReport::default();
    for (id, entry) in std::mem::take(pending) {
        let is_delete = matches!(entry, PendingSnapshot::Delete { .. });
        match execute_pending(id, entry, store) {
            Ok(()) if is_delete => report.deleted += 1,
            Ok(()) => report.written += 1,
            Err((mut entry, error)) => {
                match &mut entry {
                    PendingSnapshot::Write { due, .. } => *due = None,
                    PendingSnapshot::Delete { due, .. } => *due = None,
                }
                pending.insert(id, entry);
                report.failures.push((id, error));
            }
        }
    }
    report
}

fn execute_pending(
    id: DocumentId,
    entry: PendingSnapshot,
    store: &mut DocumentSnapshotStore,
) -> Result<(), (PendingSnapshot, SnapshotStoreError)> {
    match entry {
        PendingSnapshot::Write {
            snapshot,
            protected,
            due,
        } => match store.write(&snapshot, &protected) {
            Ok(()) => Ok(()),
            Err(error) => Err((
                PendingSnapshot::Write {
                    snapshot,
                    protected,
                    due,
                },
                error,
            )),
        },
        PendingSnapshot::Delete { close, due } => {
            let result = match &close {
                Some(close) => store.delete_closed(id, close),
                None => store.delete_validated(id),
            };
            result.map_err(|error| (PendingSnapshot::Delete { close, due }, error))
        }
    }
}

/// 将去抖写失败经有界通道转为壳层通知；通道满或断连时原待写副本仍保留。
pub(crate) fn spawn_snapshot_failure_forwarder(
    failures: Receiver<(DocumentId, SnapshotStoreError)>,
    mut notify: impl FnMut() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("slterm-document-snapshot-events".into())
        .spawn(move || {
            while failures.recv().is_ok() {
                notify();
            }
        })
}
