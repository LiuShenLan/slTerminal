//! Git 只读执行体门面：仓库绑定、status、Diff/GitShow 共享的状态缓存与失效代次。

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use slterm_path::CanonicalPath;

use super::StatusSnapshot;

#[derive(Debug)]
pub(super) struct RepositoryStatusCache {
    pub(super) root: CanonicalPath,
    pub(super) captured: Instant,
    pub(super) snapshot: std::sync::Arc<StatusSnapshot>,
}

/// 每个 git 消费者一个门面；状态缓存与失效代次供 GitChanges、Diff 与 GitShow 共用。
#[derive(Debug, Default)]
pub(crate) struct GitFacade {
    pub(super) status_cache: Mutex<Option<RepositoryStatusCache>>,
    generation: AtomicU64,
}

impl GitFacade {
    pub(crate) fn invalidate(&self) {
        let mut status = self
            .status_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *status = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(super) fn is_current(&self, generation: u64) -> bool {
        self.generation() == generation
    }
}
