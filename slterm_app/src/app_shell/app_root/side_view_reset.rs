//! 设置「未完成操作」区的损坏侧栏记录重置：只删除记录并解除写屏障。

use gpui::Context;
use slterm_workspace::SideViewId;

use super::AppRoot;
use super::commands::AppRootError;
use super::task_service::{CancellationToken, TaskId};
use crate::persistence::workspace_writer::WorkspaceWriterError;

impl AppRoot {
    /// 设置区可显式重置的损坏记录身份；修复提交失败的记录同样在此。
    pub(super) fn damaged_side_view_ids(&self) -> Vec<SideViewId> {
        self.side_view_persistence.damaged_side_view_ids()
    }

    /// 重置回执落定前禁用对应行，避免重复提交。
    pub(super) fn side_view_state_reset_in_flight(&self, id: SideViewId) -> bool {
        self.side_view_resets.contains(&id)
    }

    /// 显式重置：只删除损坏记录，成功后解除写屏障；回执由前台结算。
    pub(super) fn begin_side_view_state_reset(
        &mut self,
        id: SideViewId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.side_view_resets.contains(&id) {
            return Ok(());
        }
        let writer = self
            .project_writer
            .clone()
            .ok_or(AppRootError::SideViewStateReset(
                WorkspaceWriterError::Stopped,
            ))?;
        let response = writer
            .delete_side_view_state(id)
            .map_err(AppRootError::SideViewStateReset)?;
        self.side_view_resets.insert(id);
        cx.notify();
        let cancellation = CancellationToken::new();
        let wait = cx
            .background_executor()
            .spawn(async move { response.recv().is_ok_and(|result| result.is_ok()) });
        let completion = cx.spawn(async move |this, cx| {
            let success = wait.await;
            let _ = this.update(cx, |root, cx| {
                root.finish_side_view_state_reset(id, success, cx)
            });
        });
        if let Err(error) =
            self.tasks
                .register(TaskId::SideViewStateReset(id), cancellation, completion)
        {
            self.side_view_resets.remove(&id);
            log::warn!("侧栏状态重置任务登记失败: {error:?}");
        }
        Ok(())
    }

    fn finish_side_view_state_reset(
        &mut self,
        id: SideViewId,
        success: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::SideViewStateReset(id));
        self.side_view_resets.remove(&id);
        if success {
            self.side_view_persistence.clear_side_view_write_barrier(id);
            super::events::notify_side_view_state_reset_succeeded(cx);
        } else {
            super::events::notify_side_view_state_reset_failed(cx);
        }
        cx.notify();
    }
}
