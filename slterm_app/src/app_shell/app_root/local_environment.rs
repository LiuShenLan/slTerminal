//! 终端启动环境快照的后台刷新：GPUI 前台不读注册表。
//!
//! 1 Hz 节拍触发单个后台任务读取系统/用户环境与系统代理；结果回前台发布，
//! 后续终端启动/重连只消费已发布快照。

use gpui::Context;

use super::AppRoot;
use super::task_service::TaskId;

impl AppRoot {
    /// 1 Hz 节拍：上一轮刷新仍在途时不重复启动。
    pub(crate) fn poll_local_environment(&mut self, cx: &mut Context<'_, Self>) {
        if self.tasks.is_registered(TaskId::LocalEnvironmentRefresh) {
            return;
        }
        let executor = cx.background_executor().clone();
        let registration =
            self.tasks
                .register_with_new(TaskId::LocalEnvironmentRefresh, move || {
                    let snapshot = executor.spawn(async move {
                        crate::platform::local_environment::read_for_refresh()
                    });
                    cx.spawn(async move |this, cx| {
                        let snapshot = snapshot.await;
                        cx.update(|cx| {
                            let _ = this.update(cx, |root, _| {
                                root.finish_local_environment_refresh(snapshot);
                            });
                        });
                    })
                });
        if registration.is_err() {
            log::debug!("终端环境快照刷新任务未登记");
        }
    }

    pub(crate) fn finish_local_environment_refresh(
        &mut self,
        snapshot: Option<
            std::sync::Arc<crate::platform::local_environment::LocalEnvironmentSnapshot>,
        >,
    ) {
        self.tasks.complete(TaskId::LocalEnvironmentRefresh);
        if let Some(snapshot) = snapshot {
            crate::platform::local_environment::publish_refreshed(snapshot);
        }
    }
}
