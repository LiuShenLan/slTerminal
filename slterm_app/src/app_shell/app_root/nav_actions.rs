//! 导航项目菜单动作、重命名焦点生命周期、移除确认面与历史恢复辅助。

use gpui::{
    AnyElement, Context, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_path::CanonicalPath;
use slterm_workspace::{ProjectId, SideViewId};

use super::AppRoot;
use super::nav::NavProjectMenuAction;
use super::navigation;
use super::task_service::TaskId;
use crate::i18n::Message;

/// 确认对话框规格：标题、说明与两个动作共用同一焦点模态外壳。
pub(super) struct ModalDialog<'a> {
    pub(super) selector: &'static str,
    pub(super) width: f32,
    pub(super) focus_handle: &'a FocusHandle,
    pub(super) label: &'static str,
    pub(super) cancel_id: &'static str,
    pub(super) accept_id: &'static str,
    pub(super) title: Message,
    pub(super) detail: Option<String>,
    pub(super) accept: Message,
    pub(super) extra: Vec<AnyElement>,
}

/// 统一模态确认面：Escape 等同取消，动作失败只记脱敏诊断。
pub(super) fn render_modal_dialog(
    cx: &Context<'_, AppRoot>,
    dialog: ModalDialog<'_>,
    cancel: impl Fn(
        &mut AppRoot,
        &mut Window,
        &mut Context<'_, AppRoot>,
    ) -> Result<(), super::commands::AppRootError>
    + Clone
    + 'static,
    confirm: impl Fn(
        &mut AppRoot,
        &mut Window,
        &mut Context<'_, AppRoot>,
    ) -> Result<(), super::commands::AppRootError>
    + 'static,
) -> AnyElement {
    let ModalDialog {
        selector,
        width,
        focus_handle,
        label,
        cancel_id,
        accept_id,
        title,
        detail,
        accept,
        extra,
    } = dialog;
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let mut children = vec![
        div()
            .text_sm()
            .child(language.text(title))
            .into_any_element(),
    ];
    if let Some(detail) = detail {
        children.push(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(detail)
                .into_any_element(),
        );
    }
    children.extend(extra);
    let escape_cancel = cancel.clone();
    let dialog = div()
        .debug_selector(move || selector.to_owned())
        .track_focus(focus_handle)
        .on_key_down(
            cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = escape_cancel(root, window, cx)
                {
                    log::warn!("{label}取消失败: {error:?}");
                }
            }),
        )
        .w(crate::app_shell::ui_scale::px(width))
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
        .children(children)
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .id(cancel_id)
                        .debug_selector(move || cancel_id.to_owned())
                        .cursor_pointer()
                        .px_2()
                        .child(language.text(Message::EditorCancel))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |root, _, window, cx| {
                                if let Err(error) = cancel(root, window, cx) {
                                    log::warn!("{label}取消失败: {error:?}");
                                }
                            }),
                        ),
                )
                .child(
                    div()
                        .id(accept_id)
                        .debug_selector(move || accept_id.to_owned())
                        .cursor_pointer()
                        .px_2()
                        .child(language.text(accept))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |root, _, window, cx| {
                                if let Err(error) = confirm(root, window, cx) {
                                    log::warn!("{label}失败: {error:?}");
                                }
                            }),
                        ),
                ),
        );
    super::render::modal_backdrop_top(cx, 120.0, dialog)
}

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

    fn nav_side_view(&self) -> Option<gpui::Entity<super::side_view::SideView>> {
        self.side_views.instance(SideViewId::Nav).cloned()
    }

    fn reset_nav_rename_draft(&mut self, cx: &mut Context<'_, Self>) {
        self.cleanup_nav_rename_focus(cx);
        if let Some(view) = self.nav_side_view() {
            view.update(cx, |view, cx| view.nav_cancel_rename(cx));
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
            self.reset_nav_rename_draft(cx);
        }
        #[allow(unreachable_code)]
        let Some(project) = self.snapshot.registry().project(project_id) else {
            return Err(super::commands::AppRootError::MissingPanel);
        };
        let name = project.display_name().to_owned();
        let Some(view) = self.nav_side_view() else {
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
            self.reset_nav_rename_draft(cx);
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn finish_nav_rename(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_nav_rename_draft(cx);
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
        let registration = self.tasks.register_with_new(task, move || {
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
        let confirm = self.nav_remove_confirm.take();
        self.close_modal_state(confirm, |confirm| &confirm.registration, window, cx)?;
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
        self.close_modal_focus(&confirm.registration, window, cx)?;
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
        Some(render_modal_dialog(
            cx,
            ModalDialog {
                selector: "nav-remove-confirm",
                width: 420.0,
                focus_handle: &confirm.focus_handle,
                label: "项目移除确认",
                cancel_id: "nav-remove-cancel",
                accept_id: "nav-remove-accept",
                title: Message::NavRemoveConfirmTitle,
                detail: Some(detail),
                accept: Message::NavRemoveConfirmAccept,
                extra: Vec::new(),
            },
            AppRoot::cancel_nav_remove_confirm,
            AppRoot::accept_nav_remove_confirm,
        ))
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
