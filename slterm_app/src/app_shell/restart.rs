//! 进程级「立即重启」意图：关闭完成后由同一启动循环原地重入。
//!
//! 意图只在用户显式动作后置位；关闭被拒绝时由调用方撤回，避免后续
//! 普通关闭被误升级为重启。同进程重入继续持有 OS 单实例锁。

use std::sync::atomic::{AtomicBool, Ordering};

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn request() {
    RESTART_REQUESTED.store(true, Ordering::SeqCst);
}

pub(crate) fn clear() {
    RESTART_REQUESTED.store(false, Ordering::SeqCst);
}

/// 消费意图：只为本次关闭返回一次 true。
pub(crate) fn take() -> bool {
    RESTART_REQUESTED.swap(false, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_intent_is_one_shot_and_clearable() {
        clear();
        assert!(!take(), "默认没有重启意图");
        request();
        assert!(take(), "显式请求必须被消费一次");
        assert!(!take(), "消费后不得重复重启");
        request();
        clear();
        assert!(!take(), "撤回后不得重启");
    }
}
