//! 复制动作的短时限视觉反馈(§5.2 合同)。
//!
//! 「复制 → 对勾」的小幅就地过渡态。刻意随宿主 GPUI 实体存放,不进全局
//! toast 或应用单例:宿主 Drop 则定时器一并 Drop。
//!
//! 剪贴板 API 目前只给 best-effort 的 `()` 回报:调用方只能在已产出有效
//! 剪贴板载荷后调 `mark_copied`;空选区/失败路径必须保持原状。

use std::time::Duration;

use gpui::{Context, Task};

/// 成功复制态的停留时长。
pub(crate) const COPY_FEEDBACK_TTL: Duration = Duration::from_millis(1500);

/// 单控件的复制确认状态。
#[derive(Default)]
pub(crate) struct CopyFeedback {
    copied: bool,
    generation: u64,
    expiry: Option<Task<()>>,
}

impl CopyFeedback {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_copied(&self) -> bool {
        self.copied
    }

    /// 进入对勾态并安排有界自动复位。
    ///
    /// 代际守卫防止用户连点时旧定时器清掉新确认;替换 `expiry` 也会 Drop
    /// 上一个任务,连点不累积定时器。
    pub(crate) fn mark_copied<E: 'static>(
        &mut self,
        cx: &mut Context<'_, E>,
        slot: impl Fn(&mut E) -> &mut Self + Send + 'static,
    ) {
        self.expiry = None;
        self.copied = true;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.expiry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPY_FEEDBACK_TTL).await;
            let _ = this.update(cx, |host, cx| {
                let feedback = slot(host);
                if feedback.generation == generation {
                    feedback.copied = false;
                    feedback.expiry = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod copy_feedback_tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    #[gpui::test]
    fn copy_feedback_uses_controlled_clock_for_success_expiry(cx: &mut TestAppContext) {
        let feedback = cx.update(|cx| cx.new(|_| CopyFeedback::new()));
        cx.update(|cx| {
            feedback.update(cx, |feedback, cx| feedback.mark_copied(cx, |s| s));
        });
        assert!(cx.read(|cx| feedback.read(cx).is_copied()));

        cx.executor()
            .advance_clock(COPY_FEEDBACK_TTL - Duration::from_millis(1));
        cx.run_until_parked();
        assert!(cx.read(|cx| feedback.read(cx).is_copied()));

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(!cx.read(|cx| feedback.read(cx).is_copied()));
    }
}
