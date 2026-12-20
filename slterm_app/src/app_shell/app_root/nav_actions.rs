//! 导航项目菜单动作、重命名焦点生命周期、移除确认面与历史恢复辅助。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, Focusable as _, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_path::CanonicalPath;
use slterm_workspace::ProjectId;

use super::AppRoot;
use super::nav::NavProjectMenuAction;
use super::navigation;
use super::task_service::{CancellationToken, TaskId};
use crate::i18n::Message;

impl AppRoot {
    pub(super) fn run_nav_project_menu_action(
        &mut self,
        project_id: ProjectId,
        action: NavProjectMenuAction,
        index: usize,
        project_count: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            NavProjectMenuAction::Rename => {
                // 等模态收合与还焦结算后再接管输入框焦点，避免立即被还焦链抢走。
                let window_handle = window.window_handle();
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = weak.update(cx, |root, cx| {
                            if let Err(error) = root.begin_nav_rename(project_id, window, cx) {
                                log::warn!("项目重命名入口失败: {error}");
                                root.notify_nav_rename_rejected(cx);
                            }
                        });
                    });
                });
            }
            NavProjectMenuAction::MoveUp => {
                self.move_nav_project(project_id, index.saturating_sub(1), cx)
            }
            NavProjectMenuAction::MoveDown => self.move_nav_project(
                project_id,
                (index + 1).min(project_count.saturating_sub(1)),
                cx,
            ),
            NavProjectMenuAction::Show => {
                if let Err(error) = self.reveal_project_in_explorer(project_id, cx) {
                    log::warn!("在资源管理器中显示项目根失败: {error}");
                    self.notify_nav_show_failed(cx);
                }
            }
            NavProjectMenuAction::Relocate => self.start_project_relocation(project_id, window, cx),
            NavProjectMenuAction::Remove => {
                if let Err(error) = self.remove_project(project_id, window, cx) {
                    log::warn!("项目移除确认面打开失败: {error}");
                }
            }
        }
    }

    /// 上移/下移复用唯一排序转换；持久写失败经全局写失败提示。
    pub(super) fn move_nav_project(
        &mut self,
        project_id: ProjectId,
        new_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(error) = self.move_project_from_request(project_id, new_index, cx) {
            use super::commands::AppRootError;
            let message = match error {
                AppRootError::ProjectSnapshotCommitInFlight
                | AppRootError::ProjectRelocationInFlight
                | AppRootError::ProjectCloseRunning
                | AppRootError::TerminalCloseRunning => Message::NavMoveBlocked,
                _ => Message::NavMoveFailed,
            };
            log::warn!("项目排序失败: {error}");
            self.notify_nav_notice(message, cx);
        }
    }

    pub(super) fn begin_nav_rename(
        &mut self,
        project_id: ProjectId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        // 不得覆盖未注销的旧焦点注册：先清理旧草稿与焦点节点。
        if self.nav_rename_focus.is_some() {
            self.cleanup_nav_rename_focus(cx);
            if let Some(view) = self
                .side_views
                .instance(slterm_workspace::SideViewId::Nav)
                .cloned()
            {
                view.update(cx, |view, cx| view.nav_cancel_rename(cx));
            }
        }
        #[allow(unreachable_code)]
        let Some(project) = self.snapshot.registry().project(project_id) else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let name = project.display_name().to_owned();
        let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::Nav)
            .cloned()
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        view.update(cx, |view, cx| {
            view.nav_begin_rename(project_id, &name, window, cx)
        });
        let Some(handle) = view
            .read(cx)
            .nav_rename_input()
            .map(|input| input.read(cx).focus_handle(cx))
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        // 注册输入框焦点节点，避免焦点治理把未注册子控件快速还原。
        let registration = self.focus_manager.register(
            &handle,
            self.focus_manager.workspace_token(),
            None,
            true,
        )?;
        let token = registration.token();
        self.nav_rename_focus = Some(registration);
        if let Err(error) = self.focus_manager.request_focus(token, window, cx) {
            self.cleanup_nav_rename_focus(cx);
            if let Some(view) = self
                .side_views
                .instance(slterm_workspace::SideViewId::Nav)
                .cloned()
            {
                view.update(cx, |view, cx| view.nav_cancel_rename(cx));
            }
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn finish_nav_rename(&mut self, cx: &mut Context<'_, Self>) {
        self.cleanup_nav_rename_focus(cx);
        if let Some(view) = self
            .side_views
            .instance(slterm_workspace::SideViewId::Nav)
            .cloned()
        {
            view.update(cx, |view, cx| view.nav_cancel_rename(cx));
        }
    }

    pub(super) fn cleanup_nav_rename_focus(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(registration) = self.nav_rename_focus.take() {
            let _ = self.focus_manager.unregister(registration.token());
            cx.notify();
        }
    }

    pub(super) fn notify_nav_rename_rejected(&self, cx: &mut Context<'_, Self>) {
        self.notify_nav_notice(Message::NavRenameRejected, cx);
    }

    fn notify_nav_show_failed(&self, cx: &mut Context<'_, Self>) {
        self.notify_nav_notice(Message::NavShowFailed, cx);
    }

    fn notify_nav_notice(&self, message: Message, cx: &mut Context<'_, Self>) {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let text = language.text(message).to_owned();
        crate::notify::deliver_process_alert(
            &crate::notify::Notification::ProcessAlert {
                text,
                severity: crate::notify::AlertSeverity::Warning,
            },
            cx,
        );
    }

    /// 平台目录定位：阻塞调用只在后台执行体，失败只给封闭提示。
    pub(super) fn reveal_project_in_explorer(
        &mut self,
        project_id: ProjectId,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(root) = self
            .snapshot
            .registry()
            .project(project_id)
            .map(|project| project.root().as_path().to_path_buf())
        else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let task = TaskId::ProjectReveal(project_id);
        if self.tasks.is_registered(task) {
            return Ok(());
        }
        let windows = self.windows.clone();
        let executor = cx.background_executor().clone();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let revealed = executor.spawn(async move { windows.reveal_in_explorer(&root) });
                cx.spawn(async move |this, cx| {
                    let revealed = revealed.await;
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task);
                        if let Err(error) = revealed {
                            log::warn!("在资源管理器中定位项目根失败: {error}");
                            root.notify_nav_show_failed(cx);
                        }
                    });
                })
            });
        if registration.is_err() {
            log::debug!("在资源管理器中显示任务未登记");
        }
        Ok(())
    }

    pub(super) fn cancel_nav_remove_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(confirm) = self.nav_remove_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    pub(super) fn accept_nav_remove_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(confirm) = self.nav_remove_confirm.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(confirm.registration.token());
        cx.notify();
        close?;
        unregister?;
        self.remove_project_confirmed(confirm.project_id, window, cx)
    }

    /// 项目移除二次确认：项目名与将关闭终端数来自唯一项目快照。
    pub(super) fn render_nav_remove_confirm(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let confirm = self.nav_remove_confirm.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let project = self.snapshot.registry().project(confirm.project_id)?;
        let count = self
            .snapshot
            .terminals()
            .filter(|terminal| terminal.project_id() == confirm.project_id)
            .count();
        let detail = language.format(
            Message::NavRemoveConfirmDetail,
            &[
                ("name", project.display_name()),
                ("count", &count.to_string()),
            ],
        );
        let dialog = div()
            .debug_selector(|| "nav-remove-confirm".to_owned())
            .track_focus(&confirm.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.cancel_nav_remove_confirm(window, cx)
                {
                    log::warn!("项目移除确认取消失败: {error:?}");
                }
            }))
            .w(ui::px(420.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .text_sm()
                    .child(language.text(Message::NavRemoveConfirmTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("nav-remove-cancel")
                            .debug_selector(|| "nav-remove-cancel".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::EditorCancel))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.cancel_nav_remove_confirm(window, cx) {
                                        log::warn!("项目移除确认取消失败: {error:?}");
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("nav-remove-accept")
                            .debug_selector(|| "nav-remove-accept".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::NavRemoveConfirmAccept))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) = root.accept_nav_remove_confirm(window, cx) {
                                        log::warn!("项目移除确认失败: {error:?}");
                                    }
                                }),
                            ),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(120.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dialog),
                )
                .into_any_element(),
        )
    }
}

/// 历史恢复 cwd 真实解析与授权：词法前缀内的链接/junction 目标不得越出项目根。
pub(super) fn resolve_history_restore_cwd_checked(
    resolver: &std::sync::Arc<dyn crate::platform::document_paths::DocumentPathResolver>,
    saved: &CanonicalPath,
    project_root: &CanonicalPath,
    authorization_generation: u64,
) -> Result<navigation::RestoreCwd, navigation::RestoreCwdError> {
    let Some(root_resolved) = resolver
        .resolve(project_root)
        .ok()
        .filter(|resolved| resolved.canonical_path().as_path().is_dir())
    else {
        return Err(navigation::RestoreCwdError::Unavailable);
    };
    let real_root = root_resolved.canonical_path().clone();
    let saved_resolved = resolver
        .resolve(saved)
        .ok()
        .filter(|resolved| resolved.canonical_path().as_path().is_dir());
    let authorized = saved_resolved.filter(|resolved| {
        let request = slterm_path::PathRequest {
            operation: slterm_path::PathOperation::RestoreTerminalCwd,
            lexical_path: saved.as_path().to_path_buf(),
            root_hints: Vec::new(),
            session_grant: None,
            expected_authorization_generation: authorization_generation,
        };
        let grants = [slterm_path::PathGrant::project_root(real_root.clone())];
        slterm_path::PathPolicy::authorize(
            &request,
            resolved,
            &grants,
            crate::app_shell::authorization::current_generation(),
        )
        .is_ok()
    });
    match authorized {
        Some(resolved) => Ok(navigation::RestoreCwd::Saved(
            resolved.canonical_path().clone(),
        )),
        None => Ok(navigation::RestoreCwd::ProjectRootFallback(real_root)),
    }
}

pub(super) fn notify_history_restore_completed(fallback: bool, cx: &mut Context<'_, AppRoot>) {
    if fallback {
        super::events::notify_terminal_cwd_fallback(cx);
    } else {
        super::events::notify_agent_history_restore_succeeded(cx);
    }
}
