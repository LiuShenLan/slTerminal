//! Commit 状态刷新：F5、菜单与失败重试共用同一失效与读取入口。

use gpui::{Context, Window};

use super::super::side_view::SideView;
use super::CommitIntent;

impl SideView {
    /// 显式刷新（F5、菜单与失败重试同一入口）：失效缓存并重读状态。
    pub(in crate::app_shell::app_root) fn commit_refresh(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some((project, root, generation)) = self.commit_refresh_target() else {
            return;
        };
        self.dispatch_commit_intent(
            CommitIntent::RefreshStatus {
                project_id: project,
                root,
                generation,
            },
            window,
            cx,
        );
    }

    /// 失败后的显式重试：清失败态并走同一刷新入口。
    pub(super) fn commit_retry_status(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(runtime) = &mut self.commit {
            runtime.status_error = false;
            runtime.not_repository = false;
        }
        self.commit_refresh(window, cx);
        cx.notify();
    }

    /// 过滤清除：输入框与查询同步复位，不改变数据根、选中或折叠。
    pub(in crate::app_shell::app_root) fn commit_clear_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let input = self
            .commit
            .as_ref()
            .and_then(|runtime| runtime.filter_input.clone());
        if let Some(input) = input {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        self.commit_set_filter("", cx);
    }
}
