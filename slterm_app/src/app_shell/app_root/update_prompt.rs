//! 更新提示：启动检查结果、下载进度与安装预约的唯一交互面。
//!
//! 检查与下载都在后台；提示只读取封闭结果与下载状态，安装经既有
//! `begin_update_install` 统一关闭守卫。

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;

use super::AppRoot;
use super::focus_manager::FocusRegistration;
use super::task_service::{CancellationToken, TaskId};
use crate::i18n::Message;
use crate::update_check::{UpdateAsset, UpdateCheckResult};
use crate::update_download::DownloadStatus;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdateStage {
    Available,
    Downloading { downloaded: u64, total: Option<u64> },
    Ready,
    Failed(String),
}

pub(super) struct UpdatePrompt {
    result: UpdateCheckResult,
    stage: UpdateStage,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
    /// 动作顺序：主操作、稍后提醒、跳过；默认稍后提醒。
    action_focus: super::modal_actions::ActionFocus,
}

/// 更新提示的封闭动作集；主操作随阶段变化。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdatePromptAction {
    Download,
    OpenPage,
    CancelDownload,
    Install,
    Retry,
    Remind,
    Skip,
}

fn prompt_actions(prompt: &UpdatePrompt) -> [UpdatePromptAction; 3] {
    let primary = match &prompt.stage {
        UpdateStage::Available
            if prompt.result.asset.is_some() && !prompt.result.manual_reinstall =>
        {
            UpdatePromptAction::Download
        }
        UpdateStage::Available => UpdatePromptAction::OpenPage,
        UpdateStage::Downloading { .. } => UpdatePromptAction::CancelDownload,
        UpdateStage::Ready => UpdatePromptAction::Install,
        UpdateStage::Failed(_) => UpdatePromptAction::Retry,
    };
    [
        primary,
        UpdatePromptAction::Remind,
        UpdatePromptAction::Skip,
    ]
}

/// 下载阶段文案：未知总长只显示已下载字节。
fn download_progress_text(
    language: crate::i18n::UiLanguage,
    downloaded: u64,
    total: Option<u64>,
) -> String {
    use crate::i18n::Message;
    match total.filter(|total| *total > 0) {
        Some(total) => {
            let percent = downloaded.saturating_mul(100) / total;
            if percent >= 1 || downloaded == 0 {
                language.format(
                    Message::UpdateDownloadingPercent,
                    &[("percent", &percent.min(100).to_string())],
                )
            } else {
                language.format(
                    Message::UpdateDownloadingBytes,
                    &[
                        ("done", &downloaded.to_string()),
                        ("total", &total.to_string()),
                    ],
                )
            }
        }
        None => language.format(
            Message::UpdateDownloadingUnknown,
            &[("done", &downloaded.to_string())],
        ),
    }
}

impl AppRoot {
    /// 一次性后台动作的唯一登记入口：任务句柄归 TaskService，完成即注销。
    /// 提示面的写盘与系统调用都必须经此，不得 detach 成游离任务。
    fn register_owned_task(
        &mut self,
        id: TaskId,
        cx: &mut Context<'_, Self>,
        work: impl FnOnce() + Send + 'static,
    ) {
        if self.tasks.is_registered(id) {
            return;
        }
        let executor = cx.background_executor().clone();
        let registration = self
            .tasks
            .register_with(id, CancellationToken::new(), move || {
                let work = executor.spawn(async move { work() });
                cx.spawn(async move |this, cx| {
                    work.await;
                    let _ = this.update(cx, |root, _| root.tasks.complete(id));
                })
            });
        if registration.is_err() {
            log::debug!("更新提示后台任务未登记: {id:?}");
        }
    }

    /// 设置页手动检查入口：联网在后台，结果回前台统一结算。
    /// 手动检查绕过版本抑制（跳过／稍后提醒只约束自动提示）。
    pub(super) fn check_for_updates_now(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let task = TaskId::UpdateCheck;
        if self.tasks.is_registered(task) {
            return;
        }
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let checked = executor.spawn(async { crate::update_check::check_now() });
                cx.spawn(async move |this, cx| {
                    let result = checked.await;
                    let _ = window_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.tasks.complete(task);
                            root.finish_manual_update_check(result, window, cx);
                        });
                    });
                })
            });
        if registration.is_err() {
            log::debug!("手动检查更新任务未登记");
        }
    }

    /// 手动检查结算：有更新走统一提示面，其余只给应用内反馈。
    pub(super) fn finish_manual_update_check(
        &mut self,
        result: Result<UpdateCheckResult, String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        match result {
            Ok(result) if result.update_available => {
                self.on_update_available(result, window, cx);
            }
            Ok(_) => super::events::notify_update_up_to_date(cx),
            Err(error) => {
                log::debug!("手动检查更新失败: {error}");
                super::events::notify_update_check_failed(cx);
            }
        }
    }

    pub(super) fn on_update_available(
        &mut self,
        result: UpdateCheckResult,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !result.update_available {
            return;
        }
        let stage = result
            .asset
            .as_ref()
            .map(|asset| match crate::update_download::status(asset) {
                DownloadStatus::Ready { .. } => UpdateStage::Ready,
                DownloadStatus::Downloading { downloaded, total } => {
                    UpdateStage::Downloading { downloaded, total }
                }
                DownloadStatus::Failed(error) | DownloadStatus::InstallFailed(error) => {
                    UpdateStage::Failed(error)
                }
                DownloadStatus::Absent => UpdateStage::Available,
            })
            .unwrap_or(UpdateStage::Available);
        if let Err(error) = self.open_update_prompt(result.clone(), stage, window, cx) {
            if matches!(
                error,
                super::commands::AppRootError::Focus(super::focus_manager::FocusError::ModalActive)
            ) {
                // 模态占用：排队等待，提示真正打开前不登记 prompted。
                self.pending_update_prompt = Some(result);
                log::debug!("更新提示等待模态释放");
            } else {
                log::warn!("更新提示打开失败: {error:?}");
            }
            return;
        }
        self.after_update_prompt_open(&result.latest, cx);
        self.maybe_auto_download_update(window, cx);
    }

    /// 应用页自动下载开关是唯一门控；仅对可自动安装的可用资产生效。
    fn maybe_auto_download_update(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let auto_download = cx
            .try_global::<crate::app_shell::config::Settings>()
            .is_some_and(|settings| settings.auto_download_updates);
        if auto_download
            && matches!(
                self.update_prompt.as_ref().map(|prompt| &prompt.stage),
                Some(UpdateStage::Available)
            )
            && self.update_prompt.as_ref().is_some_and(|prompt| {
                prompt.result.asset.is_some() && !prompt.result.manual_reinstall
            })
        {
            self.start_update_download(window, cx);
        }
    }

    /// 提示真正打开后才登记 prompted，并按设置触发自动下载。
    fn after_update_prompt_open(&mut self, version: &str, cx: &mut Context<'_, Self>) {
        let version = version.to_owned();
        // 提示状态写盘是阻塞 I/O：只放后台，失败只记日志。
        self.register_owned_task(TaskId::UpdatePromptMarkPrompted, cx, move || {
            if let Err(error) = crate::update_check::mark_prompted(&version) {
                log::warn!("更新提示状态写入失败: {error}");
            }
        });
    }

    /// 事件泵节拍：模态释放后重试排队中的更新提示。
    pub(super) fn retry_pending_update_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.pending_update_prompt.is_none()
            || self.close_in_progress
            || self.close_completed
            || self.application_close.is_some()
        {
            return;
        }
        if self.update_prompt.is_some() {
            return;
        }
        let Some(result) = self.pending_update_prompt.clone() else {
            return;
        };
        let stage = match result.asset.as_ref().map(crate::update_download::status) {
            Some(crate::update_download::DownloadStatus::Ready { .. }) => UpdateStage::Ready,
            Some(crate::update_download::DownloadStatus::Downloading { downloaded, total }) => {
                UpdateStage::Downloading { downloaded, total }
            }
            Some(crate::update_download::DownloadStatus::Failed(error))
            | Some(crate::update_download::DownloadStatus::InstallFailed(error)) => {
                UpdateStage::Failed(error)
            }
            _ => UpdateStage::Available,
        };
        match self.open_update_prompt(result.clone(), stage, window, cx) {
            Ok(()) => {
                self.pending_update_prompt = None;
                self.after_update_prompt_open(&result.latest, cx);
                self.maybe_auto_download_update(window, cx);
            }
            Err(super::commands::AppRootError::Focus(
                super::focus_manager::FocusError::ModalActive,
            )) => {}
            Err(error) => {
                self.pending_update_prompt = None;
                log::warn!("更新提示重试打开失败: {error:?}");
            }
        }
    }

    pub(super) fn open_update_prompt(
        &mut self,
        result: UpdateCheckResult,
        stage: UpdateStage,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        if self.update_prompt.is_some() {
            return Ok(());
        }
        let focus_handle = cx.focus_handle();
        let registration = self.focus_manager.register(
            &focus_handle,
            self.focus_manager.workspace_token(),
            None,
            true,
        )?;
        if let Err(error) = self.focus_manager.open_modal(
            self.focus_manager.workspace_token(),
            self.focus_manager.workspace_token(),
            registration.token(),
            window,
            cx,
        ) {
            let _ = self.focus_manager.unregister(registration.token());
            return Err(error.into());
        }
        self.update_prompt = Some(UpdatePrompt {
            result,
            stage,
            focus_handle,
            registration,
            action_focus: super::modal_actions::ActionFocus::new(3, 1),
        });
        cx.notify();
        Ok(())
    }

    fn close_update_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(prompt) = self.update_prompt.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(prompt.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    fn update_asset(prompt: &UpdatePrompt) -> Option<UpdateAsset> {
        prompt.result.asset.clone()
    }

    /// 下载入口：会话建立与后台下载任务都只在前台发起。
    pub(super) fn start_update_download(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(prompt) = self.update_prompt.as_ref() else {
            return;
        };
        let Some(asset) = Self::update_asset(prompt) else {
            return;
        };
        if matches!(
            prompt.stage,
            UpdateStage::Downloading { .. } | UpdateStage::Ready
        ) {
            return;
        }
        let task = TaskId::UpdateDownload;
        if self.tasks.is_registered(task) {
            return;
        }
        let job = match crate::update_download::begin(&asset) {
            Ok(Some(job)) => job,
            Ok(None) => return,
            Err(error) => {
                log::warn!("更新下载无法开始: {error}");
                if let Some(prompt) = self.update_prompt.as_mut() {
                    prompt.stage = UpdateStage::Failed(error);
                    cx.notify();
                }
                return;
            }
        };
        if let Some(prompt) = self.update_prompt.as_mut() {
            prompt.stage = UpdateStage::Downloading {
                downloaded: 0,
                total: None,
            };
            cx.notify();
        }
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let finished = executor.spawn(async move {
                    crate::update_download::run(job);
                });
                cx.spawn(async move |this, cx| {
                    finished.await;
                    let _ = window_handle.update(cx, |_, _window, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.tasks.complete(task);
                            root.finish_update_download(asset, cx);
                        });
                    });
                })
            });
        if registration.is_err() {
            log::debug!("更新下载任务未登记");
        }
    }

    fn finish_update_download(&mut self, asset: UpdateAsset, cx: &mut Context<'_, Self>) {
        let status = crate::update_download::status(&asset);
        let Some(prompt) = self.update_prompt.as_mut() else {
            return;
        };
        prompt.stage = match status {
            DownloadStatus::Ready { .. } => UpdateStage::Ready,
            DownloadStatus::Failed(error) | DownloadStatus::InstallFailed(error) => {
                UpdateStage::Failed(error)
            }
            DownloadStatus::Downloading { downloaded, total } => {
                UpdateStage::Downloading { downloaded, total }
            }
            DownloadStatus::Absent => UpdateStage::Available,
        };
        cx.notify();
    }

    /// 事件泵节拍：把后台下载进度投影到提示面。
    pub(super) fn refresh_update_download_progress(&mut self, cx: &mut Context<'_, Self>) {
        let Some(prompt) = self.update_prompt.as_ref() else {
            return;
        };
        if !matches!(prompt.stage, UpdateStage::Downloading { .. }) {
            return;
        }
        let Some(asset) = Self::update_asset(prompt) else {
            return;
        };
        let status = crate::update_download::status(&asset);
        let Some(prompt) = self.update_prompt.as_mut() else {
            return;
        };
        match status {
            DownloadStatus::Downloading { downloaded, total } => {
                let next = UpdateStage::Downloading { downloaded, total };
                if prompt.stage != next {
                    prompt.stage = next;
                    cx.notify();
                }
            }
            DownloadStatus::Ready { .. }
            | DownloadStatus::Failed(_)
            | DownloadStatus::InstallFailed(_)
            | DownloadStatus::Absent => {
                prompt.stage = match status {
                    DownloadStatus::Ready { .. } => UpdateStage::Ready,
                    DownloadStatus::Failed(error) | DownloadStatus::InstallFailed(error) => {
                        UpdateStage::Failed(error)
                    }
                    _ => UpdateStage::Available,
                };
                cx.notify();
            }
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn update_download_progress_for_test(&self) -> Option<(u64, Option<u64>)> {
        match self.update_prompt.as_ref()?.stage {
            UpdateStage::Downloading { downloaded, total } => Some((downloaded, total)),
            _ => None,
        }
    }

    /// 取消下载：作废会话与后台任务登记，提示回到可再次下载。
    pub(super) fn cancel_update_download(&mut self, cx: &mut Context<'_, Self>) {
        let Some(prompt) = self.update_prompt.as_mut() else {
            return;
        };
        if let Some(asset) = Self::update_asset(prompt) {
            crate::update_download::cancel(&asset);
        }
        prompt.stage = UpdateStage::Available;
        self.tasks.cancel(TaskId::UpdateDownload);
        cx.notify();
    }

    pub(super) fn install_downloaded_update(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(prompt) = self.update_prompt.as_ref() else {
            return Ok(());
        };
        if !matches!(prompt.stage, UpdateStage::Ready) {
            return Ok(());
        }
        let result = prompt.result.clone();
        if result.asset.is_none() {
            return Ok(());
        }
        self.close_update_prompt(window, cx)?;
        match self.begin_update_install(result.clone(), window, cx)? {
            crate::app_shell::app_root::update_install::UpdateInstallStart::Started
            | crate::app_shell::app_root::update_install::UpdateInstallStart::NeedsDecision => {
                Ok(())
            }
            crate::app_shell::app_root::update_install::UpdateInstallStart::Rejected => {
                // 关闭被拒绝且未开出决定面：预约已撤销，恢复提示说明未安装。
                let stage = match result.asset.as_ref().map(crate::update_download::status) {
                    Some(crate::update_download::DownloadStatus::Ready { .. }) => {
                        UpdateStage::Ready
                    }
                    _ => UpdateStage::Available,
                };
                self.open_update_prompt(result, stage, window, cx)
            }
        }
    }

    pub(super) fn remind_update_later(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(prompt) = self.update_prompt.as_ref() else {
            return Ok(());
        };
        let version = prompt.result.latest.clone();
        self.close_update_prompt(window, cx)?;
        self.register_owned_task(TaskId::UpdateRemindLater, cx, move || {
            if let Err(error) = crate::update_check::remind_later(&version) {
                log::warn!("更新稍后提醒写入失败: {error}");
            }
        });
        Ok(())
    }

    pub(super) fn skip_update_version(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), super::commands::AppRootError> {
        let Some(prompt) = self.update_prompt.as_ref() else {
            return Ok(());
        };
        let version = prompt.result.latest.clone();
        self.close_update_prompt(window, cx)?;
        self.register_owned_task(TaskId::UpdateSkipVersion, cx, move || {
            if let Err(error) = crate::update_check::skip_version(&version) {
                log::warn!("更新跳过写入失败: {error}");
            }
        });
        Ok(())
    }

    pub(super) fn open_update_page(&mut self, cx: &mut Context<'_, Self>) {
        let url = crate::update_check::RELEASES_PAGE;
        self.register_owned_task(TaskId::UpdateReleasePage, cx, move || {
            if let Err(error) = crate::platform::file_operations::open_url_in_system(url) {
                log::warn!("打开发布页失败: {error}");
            }
        });
    }

    /// 更新提示键盘激活；所有动作复用既有按钮命令。
    fn activate_update_prompt_action(
        &mut self,
        action: UpdatePromptAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            UpdatePromptAction::Download | UpdatePromptAction::Retry => {
                self.start_update_download(window, cx);
            }
            UpdatePromptAction::OpenPage => self.open_update_page(cx),
            UpdatePromptAction::CancelDownload => self.cancel_update_download(cx),
            UpdatePromptAction::Install => {
                if let Err(error) = self.install_downloaded_update(window, cx) {
                    log::warn!("更新安装失败: {error:?}");
                }
            }
            UpdatePromptAction::Remind => {
                if let Err(error) = self.remind_update_later(window, cx) {
                    log::warn!("更新稍后提醒失败: {error:?}");
                }
            }
            UpdatePromptAction::Skip => {
                if let Err(error) = self.skip_update_version(window, cx) {
                    log::warn!("更新跳过失败: {error:?}");
                }
            }
        }
    }

    pub(super) fn render_update_prompt(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let prompt = self.update_prompt.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let app = crate::brand::NAME;
        let version = &prompt.result.latest;
        let current = &prompt.result.current;
        let body = if prompt.result.manual_reinstall {
            language.format(
                Message::UpdateBodyManualReinstall,
                &[("app", app), ("version", version), ("current", current)],
            )
        } else if prompt.result.asset.is_none() {
            language.format(
                Message::UpdateBodyManualDownload,
                &[("app", app), ("version", version), ("current", current)],
            )
        } else {
            language.format(
                Message::UpdateBodyAvailable,
                &[("app", app), ("version", version), ("current", current)],
            )
        };
        let title = language.format(Message::UpdateTitle, &[("app", app), ("version", version)]);
        let mut buttons = div().flex().flex_row().justify_end().gap_2();
        if let UpdateStage::Downloading { downloaded, total } = &prompt.stage {
            buttons = buttons.child(
                div()
                    .debug_selector(|| "update-downloading".to_owned())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(download_progress_text(language, *downloaded, *total)),
            );
        }
        if let UpdateStage::Failed(error) = &prompt.stage {
            buttons = buttons.child(div().text_xs().text_color(cx.theme().danger).child(
                language.format(
                    Message::UpdateDownloadFailedDetail,
                    &[("error", error.as_str())],
                ),
            ));
        }
        for (index, action) in prompt_actions(prompt).into_iter().enumerate() {
            let focused = prompt.action_focus.index() == index;
            match action {
                UpdatePromptAction::Download | UpdatePromptAction::Retry => {
                    let selector = if action == UpdatePromptAction::Retry {
                        "update-retry"
                    } else {
                        "update-download"
                    };
                    buttons = buttons.child(prompt_button(
                        selector,
                        language.text(Message::UpdateDownloadAndInstall),
                        focused,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            root.start_update_download(window, cx);
                        }),
                    ));
                }
                UpdatePromptAction::OpenPage => {
                    buttons = buttons.child(prompt_button(
                        "update-open-page",
                        language.text(Message::UpdateOpenDownloadPage),
                        focused,
                        cx,
                        cx.listener(|root, _, _, cx| root.open_update_page(cx)),
                    ));
                }
                UpdatePromptAction::CancelDownload => {
                    buttons = buttons.child(prompt_button(
                        "update-cancel-download",
                        language.text(Message::UpdateDownloadCancel),
                        focused,
                        cx,
                        cx.listener(|root, _, _, cx| root.cancel_update_download(cx)),
                    ));
                }
                UpdatePromptAction::Install => {
                    buttons = buttons.child(prompt_button(
                        "update-install",
                        language.text(Message::UpdateDownloadAndInstall),
                        focused,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            if let Err(error) = root.install_downloaded_update(window, cx) {
                                log::warn!("更新安装失败: {error:?}");
                            }
                        }),
                    ));
                }
                UpdatePromptAction::Remind => {
                    buttons = buttons.child(prompt_button(
                        "update-remind",
                        language.text(Message::UpdateRemindLater),
                        focused,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            if let Err(error) = root.remind_update_later(window, cx) {
                                log::warn!("更新稍后提醒失败: {error:?}");
                            }
                        }),
                    ));
                }
                UpdatePromptAction::Skip => {
                    buttons = buttons.child(prompt_button(
                        "update-skip",
                        language.text(Message::UpdateSkipVersion),
                        focused,
                        cx,
                        cx.listener(|root, _, window, cx| {
                            if let Err(error) = root.skip_update_version(window, cx) {
                                log::warn!("更新跳过失败: {error:?}");
                            }
                        }),
                    ));
                }
            }
        }
        let dialog = div()
            .debug_selector(|| "update-prompt".to_owned())
            .track_focus(&prompt.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if let Err(error) = root.remind_update_later(window, cx) {
                        log::warn!("更新提示关闭失败: {error:?}");
                    }
                    return;
                }
                let key = root
                    .update_prompt
                    .as_mut()
                    .map(|prompt| prompt.action_focus.handle_key(event));
                match key {
                    Some(super::modal_actions::ActionKey::Moved) => cx.notify(),
                    Some(super::modal_actions::ActionKey::Activate(index)) => {
                        let action = root
                            .update_prompt
                            .as_ref()
                            .and_then(|prompt| prompt_actions(prompt).get(index).copied());
                        if let Some(action) = action {
                            root.activate_update_prompt_action(action, window, cx);
                        }
                    }
                    _ => {}
                }
            }))
            .w(ui::px(520.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(div().text_sm().child(title))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(body),
            )
            .child(buttons);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(110.0))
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

fn prompt_button(
    selector: &'static str,
    label: &'static str,
    focused: bool,
    cx: &Context<'_, AppRoot>,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .cursor_pointer()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(if focused {
            cx.theme().accent
        } else {
            cx.theme().foreground
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_owned())
        .into_any_element()
}
