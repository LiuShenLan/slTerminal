//! 导航历史删除：确认后由后台把扫描来源移入系统回收站。
//!
//! 前台只登记确认目标与结算结果；真实文件副作用只在后台执行体发生。

use std::path::PathBuf;

use gpui::{AnyElement, Context, FocusHandle, Window};
use slterm_workspace::SideViewId;

use crate::i18n::Message;

use super::AppRoot;
use super::commands::AppRootError;
use super::task_service::TaskId;

/// 删除确认面：目标来源与标题来自扫描事实；取消零副作用。
pub(super) struct NavHistoryDeleteConfirm {
    source_path: PathBuf,
    title: String,
    focus_handle: FocusHandle,
    registration: super::focus_manager::FocusRegistration,
}

impl AppRoot {
    /// 唯一删除入口：右键菜单与 Delete 键都只打开确认面。
    pub(super) fn request_nav_history_delete(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.ensure_not_closing().is_err() || self.nav_history_delete_confirm.is_some() {
            return Ok(());
        }
        if self.tasks.is_registered(TaskId::NavHistoryDelete) {
            return Ok(());
        }
        let Some(row) = self.agent_history.get(index).cloned() else {
            return Err(AppRootError::MissingPanel);
        };
        let focus_handle = cx.focus_handle();
        let registration =
            self.focus_manager
                .register_workspace_modal(&focus_handle, window, cx)?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let title = super::agent_history::row_title(&row, language);
        self.nav_history_delete_confirm = Some(NavHistoryDeleteConfirm {
            source_path: row.source_path,
            title,
            focus_handle,
            registration,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn cancel_nav_history_delete_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let confirm = self.nav_history_delete_confirm.take();
        self.close_modal_state(confirm, |confirm| &confirm.registration, window, cx)?;
        Ok(())
    }

    /// 确认后只把来源移入系统回收站；成功才从当前历史模型移除该行。
    pub(super) fn accept_nav_history_delete_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(confirm) = self.nav_history_delete_confirm.take() else {
            return Ok(());
        };
        self.close_modal_focus(&confirm.registration, window, cx)?;
        if self.ensure_not_closing().is_err() {
            return Ok(());
        }
        let task = TaskId::NavHistoryDelete;
        if self.tasks.is_registered(task) {
            return Ok(());
        }
        let source = confirm.source_path;
        let work_source = source.clone();
        let file_operations = std::sync::Arc::clone(&self.file_operations);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let registration = self.tasks.register_with_new(task, move || {
            let work = executor.spawn(async move {
                let result = file_operations.recycle_history_source(&work_source);
                crate::audit::history_delete(&work_source, result.is_ok());
                result
            });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = window_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |root, cx| {
                        root.finish_nav_history_delete(source, result, cx);
                    });
                });
            })
        });
        if registration.is_err() {
            log::debug!("导航历史删除任务未登记");
        }
        Ok(())
    }

    fn finish_nav_history_delete(
        &mut self,
        source: PathBuf,
        result: std::io::Result<()>,
        cx: &mut Context<'_, Self>,
    ) {
        self.tasks.complete(TaskId::NavHistoryDelete);
        match result {
            Ok(()) => {
                let view = self.side_views.instance(SideViewId::AgentHistory).cloned();
                // 在移除前按当前过滤/分组可见顺序捕获位置；陈旧行身份只删自身。
                let removed_position = view.as_ref().and_then(|view| {
                    view.read_with(cx, |view, _| view.agent_history_visible_position(&source))
                });
                self.agent_history.retain(|row| row.source_path != source);
                self.sync_agent_history(cx);
                if let Some(removed_position) = removed_position
                    && let Some(view) = view
                {
                    view.update(cx, |view, cx| {
                        view.agent_history_select_after_delete(removed_position, cx);
                    });
                }
            }
            Err(error) => {
                log::warn!("导航历史删除失败: {}", error.kind());
                super::events::notify_nav_history_delete_failed(cx);
            }
        }
        cx.notify();
    }

    /// 删除确认面：遮罩拦截背景命中，Escape 等同取消。
    pub(super) fn render_nav_history_delete_confirm(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let confirm = self.nav_history_delete_confirm.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let detail = language.format(
            Message::NavHistoryDeleteConfirmDetail,
            &[("title", &confirm.title)],
        );
        Some(super::nav_actions::render_modal_dialog(
            cx,
            super::nav_actions::ModalDialog {
                selector: "nav-history-delete-confirm",
                width: 440.0,
                focus_handle: &confirm.focus_handle,
                label: "导航历史删除确认",
                cancel_id: "nav-history-delete-cancel",
                accept_id: "nav-history-delete-accept",
                title: Message::NavHistoryDeleteConfirmTitle,
                detail: Some(detail),
                accept: Message::NavHistoryDeleteConfirmAccept,
                extra: Vec::new(),
            },
            AppRoot::cancel_nav_history_delete_confirm,
            AppRoot::accept_nav_history_delete_confirm,
        ))
    }
}
