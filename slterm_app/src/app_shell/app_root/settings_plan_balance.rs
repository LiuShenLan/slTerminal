//! 设置页套餐余量：专用凭据、后台自动调度与只读结果展示。
//!
//! 查询状态机在 `plan_balance::service`，网络在 `plan_balance::client`。
//! 本模块只负责运行期协调：注册表订阅驱动、凭据读写、迟到回执代次与
//! 封闭文案。凭据值只在保存任务内以即用即焚句柄存在，不进入日志或 DTO。

use crate::app_shell::ui_scale as ui;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

#[cfg(all(test, feature = "gpui-test-support"))]
use gpui::Focusable as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::FocusRegistration;
use super::settings_overlay::SettingsView;
use super::task_service::{CancellationToken, TaskId};
use crate::i18n::Message;
use crate::plan_balance::client::{PlanBalanceClient, PlanBalanceError};
use crate::plan_balance::service::{
    Clock, FetchToken, PlanBalanceService, PlanBalanceView, SystemClock,
};
use crate::plan_balance::{PlanBalanceCredentials, PlanBalanceInfo, PlanBalanceSource};
use crate::secrets::CredentialStore;

/// 运行期协调器：状态机、凭据端口与注册表订阅守卫。
pub(super) struct PlanBalanceRuntime {
    service: PlanBalanceService,
    credentials: PlanBalanceCredentials,
    store: Arc<dyn CredentialStore + Send + Sync>,
    local_root: std::path::PathBuf,
    configured: [bool; 2],
    configured_refresh_pending: bool,
    /// 同一来源查询任务仍在途时保存的最新令牌；旧任务结束后补投。
    pending_fetch: [Option<FetchToken>; 2],
    #[cfg(all(test, feature = "gpui-test-support"))]
    forced_inflight_for_test: [Option<FetchToken>; 2],
    clock: Arc<dyn Clock>,
    _subscription: crate::background_tasks::TaskSubscription,
}

/// 套餐查询端：生产走固定端点客户端，测试可注入罐装结果。
pub(crate) type PlanBalanceFetchHook =
    Arc<dyn Fn(PlanBalanceSource) -> Result<PlanBalanceInfo, PlanBalanceError> + Send + Sync>;

pub(super) struct PlanBalanceDialog {
    generation: u64,
    selected: PlanBalanceSource,
    token: Entity<InputState>,
    busy: bool,
    /// 删除 Token 的行内二次确认：首次点击只进入确认态。
    delete_armed: bool,
    error: Option<Message>,
    notice: Option<Message>,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

#[cfg(test)]
struct NullCredentialStore;

#[cfg(test)]
impl CredentialStore for NullCredentialStore {
    fn load(&self, _target: &str) -> std::io::Result<Option<crate::secrets::SecretBytes>> {
        Ok(None)
    }

    fn store(&self, _target: &str, _secret: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn delete(&self, _target: &str) -> std::io::Result<()> {
        Ok(())
    }
}

fn source_label(source: PlanBalanceSource) -> Message {
    match source {
        PlanBalanceSource::DeepSeek => Message::SettingsPlanBalanceSourceDeepseek,
        PlanBalanceSource::Kimi => Message::SettingsPlanBalanceSourceKimi,
    }
}

fn error_message(error: PlanBalanceError) -> Message {
    match error {
        PlanBalanceError::MissingCredential => Message::SettingsPlanBalanceErrorMissingCredential,
        PlanBalanceError::Credential => Message::SettingsPlanBalanceErrorCredential,
        PlanBalanceError::Request => Message::SettingsPlanBalanceErrorRequest,
        PlanBalanceError::Status(_) => Message::SettingsPlanBalanceErrorStatus,
        PlanBalanceError::ResponseTooLarge => Message::SettingsPlanBalanceErrorTooLarge,
        PlanBalanceError::Parse => Message::SettingsPlanBalanceErrorParse,
    }
}

impl AppRoot {
    /// 装配运行期协调器：订阅注册表节拍并在后台到期时查询。
    pub(super) fn start_plan_balance_runtime(&mut self, cx: &mut Context<'_, Self>) {
        if self.plan_balance.is_some() {
            return;
        }
        let Some(subscription) =
            crate::background_tasks::subscribe(crate::background_tasks::PLAN_BALANCE)
        else {
            return;
        };
        #[cfg(all(test, feature = "gpui-test-support"))]
        let store: Arc<dyn CredentialStore + Send + Sync> = self
            .plan_balance_store_for_test
            .clone()
            .unwrap_or_else(|| Arc::new(NullCredentialStore));
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        let store: Arc<dyn CredentialStore + Send + Sync> =
            Arc::new(crate::secrets::WindowsCredentialStore);
        let local_root = {
            #[cfg(all(test, feature = "gpui-test-support"))]
            {
                std::path::PathBuf::new()
            }
            #[cfg(not(all(test, feature = "gpui-test-support")))]
            {
                crate::platform::dirs::app_paths()
                    .local_root()
                    .to_path_buf()
            }
        };
        #[cfg(all(test, feature = "gpui-test-support"))]
        let clock = self
            .plan_balance_clock_for_test
            .clone()
            .unwrap_or_else(|| Arc::new(SystemClock));
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        self.plan_balance = Some(PlanBalanceRuntime {
            service: PlanBalanceService::new(clock.clone()),
            clock,
            credentials: PlanBalanceCredentials::new(store.clone(), local_root.clone()),
            store,
            local_root,
            configured: [false; 2],
            configured_refresh_pending: false,
            pending_fetch: [None, None],
            #[cfg(all(test, feature = "gpui-test-support"))]
            forced_inflight_for_test: [None, None],
            _subscription: subscription,
        });
        self.refresh_plan_balance_configured(cx);
        let cancellation = CancellationToken::new();
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this
                    .update(cx, |root, cx| root.poll_plan_balance(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        if let Err(error) = self.tasks.register(TaskId::PlanBalance, cancellation, task) {
            log::warn!("套餐余量调度任务登记失败: {error:?}");
        }
    }

    /// 凭据存在性只在后台读取；结果按来源写入运行期状态。
    fn refresh_plan_balance_configured(&mut self, cx: &mut Context<'_, Self>) {
        let task = TaskId::PlanBalanceCredentials;
        if self.tasks.is_registered(task) {
            // 在途检查完成后自动重跑一次，避免保存/删除后的状态停留在旧代次。
            if let Some(runtime) = self.plan_balance.as_mut() {
                runtime.configured_refresh_pending = true;
            }
            return;
        }
        let Some(runtime) = self.plan_balance.as_ref() else {
            return;
        };
        let store = runtime.store.clone();
        let local_root = runtime.local_root.clone();
        let targets = PlanBalanceSource::ALL.map(|source| source.credential_target(&local_root));
        let checked = cx.background_spawn(async move {
            targets.map(|target| store.exists(&target).unwrap_or(false))
        });
        let spawned = cx.spawn(async move |this, cx| {
            let configured = checked.await;
            let _ = this.update(cx, |root, cx| {
                root.tasks.complete(task);
                let mut rerun = false;
                if let Some(runtime) = root.plan_balance.as_mut() {
                    runtime.configured = configured;
                    if runtime.configured_refresh_pending {
                        runtime.configured_refresh_pending = false;
                        rerun = true;
                    }
                }
                if rerun {
                    root.refresh_plan_balance_configured(cx);
                }
                cx.notify();
            });
        });
        if let Err(error) = self.tasks.register(task, CancellationToken::new(), spawned) {
            log::debug!("套餐凭据状态任务登记跳过: {error:?}");
        }
    }

    /// 单次调度拍：提交任务配置，按到期且已配置的来源发起后台查询。
    fn poll_plan_balance(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = self.plan_balance.as_mut() else {
            return;
        };
        let enabled = crate::background_tasks::enabled(crate::background_tasks::PLAN_BALANCE);
        let period = Duration::from_secs(crate::background_tasks::interval_sec(
            crate::background_tasks::PLAN_BALANCE,
        ));
        runtime.service.apply_settings(enabled, Some(period));
        let now = runtime.clock.now();
        let due = runtime.service.due(now);
        let configured = runtime.configured;
        let mut tokens = Vec::new();
        for source in due {
            if !configured[source.index()] {
                continue;
            }
            if let Some(token) = runtime.service.begin_auto(source, now) {
                tokens.push(token);
            }
        }
        for token in tokens {
            self.start_plan_balance_fetch(token, cx);
        }
    }

    fn start_plan_balance_fetch(&mut self, token: FetchToken, cx: &mut Context<'_, Self>) {
        let Some(runtime) = self.plan_balance.as_ref() else {
            return;
        };
        let credentials = runtime.credentials.clone();
        let source = token.source();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let fetch_override = self.plan_balance_fetch_for_test.clone();
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        let fetch_override: Option<PlanBalanceFetchHook> = None;
        let clock = runtime.clock.clone();
        let id = TaskId::PlanBalanceFetch(source);
        let registration = self.tasks.register_with(id, CancellationToken::new(), || {
            let fetched = cx.background_spawn(async move {
                match fetch_override {
                    Some(fetch) => fetch(source),
                    None => PlanBalanceClient::new(credentials).fetch(source),
                }
            });
            cx.spawn(async move |this, cx| {
                let result = fetched.await;
                let now = clock.now();
                let _ = this.update(cx, |root, cx| {
                    root.tasks.complete(id);
                    root.finish_plan_balance_fetch(source, token, result, now, cx);
                    cx.notify();
                });
            })
        });
        if let Err(error) = registration {
            // 旧代次任务仍占同名身份：保留最新令牌，旧任务结束补投；
            // 若旧任务已不再对应在途代次则直接丢弃，避免服务停在伪 in_flight。
            log::debug!("套餐查询任务登记延后: {error:?}");
            if let Some(runtime) = self.plan_balance.as_mut()
                && runtime.service.is_current_in_flight(token)
            {
                runtime.pending_fetch[source.index()] = Some(token);
            }
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_plan_balance_store_for_test(
        &mut self,
        store: Arc<dyn CredentialStore + Send + Sync>,
    ) {
        self.plan_balance_store_for_test = Some(store);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_plan_balance_fetch_for_test(&mut self, fetch: PlanBalanceFetchHook) {
        self.plan_balance_fetch_for_test = Some(fetch);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_plan_balance_clock_for_test(&mut self, clock: Arc<dyn Clock>) {
        self.plan_balance_clock_for_test = Some(clock);
    }

    /// 测试：替换凭据/查询端后重建协调器（旧订阅与调度任务一并回收）。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn restart_plan_balance_runtime_for_test(&mut self, cx: &mut Context<'_, Self>) {
        self.tasks.complete(TaskId::PlanBalance);
        self.tasks.complete(TaskId::PlanBalanceCredentials);
        self.tasks
            .complete(TaskId::PlanBalanceFetch(PlanBalanceSource::DeepSeek));
        self.tasks
            .complete(TaskId::PlanBalanceFetch(PlanBalanceSource::Kimi));
        self.tasks.complete(TaskId::PlanBalanceTokenSave);
        self.tasks.complete(TaskId::PlanBalanceTokenDelete);
        self.plan_balance = None;
        self.plan_balance_dialog = None;
        self.start_plan_balance_runtime(cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_plan_balance_token_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.plan_balance_dialog.as_ref() {
            let text = text.to_owned();
            dialog
                .token
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    pub(super) fn open_plan_balance_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.ensure_not_closing().is_err() {
            return Ok(());
        }
        if self.plan_balance_dialog.is_some() {
            return Ok(());
        }
        self.start_plan_balance_runtime(cx);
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
        let placeholder = cx
            .global::<crate::app_shell::config::Settings>()
            .language
            .text(Message::SettingsPlanBalanceTokenPlaceholder);
        let token = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_masked(true, window, cx);
            state
        });
        let generation = self.next_settings_dialog_generation();
        self.plan_balance_dialog = Some(PlanBalanceDialog {
            generation,
            selected: PlanBalanceSource::DeepSeek,
            token,
            busy: false,
            delete_armed: false,
            error: None,
            notice: None,
            focus_handle,
            registration,
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn close_plan_balance_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(dialog) = self.plan_balance_dialog.take() else {
            return Ok(());
        };
        if let Err(error) = self.focus_manager.close_modal(window, cx) {
            self.plan_balance_dialog = Some(dialog);
            cx.notify();
            return Err(error.into());
        }
        if let Err(error) = self.focus_manager.unregister(dialog.registration.token()) {
            let token = dialog.registration.token();
            let _ = self.focus_manager.open_modal(
                self.focus_manager.workspace_token(),
                self.focus_manager.workspace_token(),
                token,
                window,
                cx,
            );
            self.plan_balance_dialog = Some(dialog);
            cx.notify();
            return Err(error.into());
        }
        cx.notify();
        Ok(())
    }

    pub(super) fn select_plan_balance_source(
        &mut self,
        source: PlanBalanceSource,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.plan_balance_dialog.as_mut() {
            dialog.selected = source;
            // 切换来源后旧的删除确认不再对应当前 Token。
            dialog.delete_armed = false;
            dialog.error = None;
            dialog.notice = None;
            cx.notify();
        }
    }

    /// 保存凭据：明文只存在于即用即焚句柄内，成功后递增代次清空旧结果。
    pub(super) fn save_plan_balance_token(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.plan_balance_dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let generation = dialog.generation;
        let source = dialog.selected;
        let secret = {
            let value = dialog.token.read(cx).value();
            let trimmed = value.trim();
            if trimmed.is_empty() {
                if let Some(dialog) = self.plan_balance_dialog.as_mut() {
                    dialog.error = Some(Message::SettingsPlanBalanceErrorMissingCredential);
                }
                cx.notify();
                return;
            }
            crate::secrets::SecretBytes::new(trimmed.as_bytes().to_vec())
        };
        let Some(runtime) = self.plan_balance.as_ref() else {
            return;
        };
        let store = runtime.store.clone();
        let target = source.credential_target(&runtime.local_root);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::PlanBalanceTokenSave;
        if let Some(dialog) = self.plan_balance_dialog.as_mut() {
            dialog.busy = true;
            dialog.error = None;
            dialog.notice = None;
        }
        cx.notify();
        let future = {
            let saved = executor.spawn(async move {
                store
                    .store(&target, secret.as_bytes())
                    .map_err(|error| error.to_string())
            });
            cx.spawn(async move |this, cx| {
                let result = saved.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task);
                        root.finish_plan_balance_credential(
                            generation, source, result, true, window, cx,
                        );
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err()
            && let Some(dialog) = self.plan_balance_dialog.as_mut()
        {
            dialog.busy = false;
            dialog.error = Some(Message::SettingsPlanBalanceSaveFailed);
            cx.notify();
        }
    }

    pub(super) fn delete_plan_balance_token(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(dialog) = self.plan_balance_dialog.as_mut() else {
            return;
        };
        if dialog.busy {
            return;
        }
        if !dialog.delete_armed {
            // 首次点击只进入确认态；取消／切换来源／关闭零副作用。
            dialog.delete_armed = true;
            dialog.error = None;
            dialog.notice = None;
            cx.notify();
            return;
        }
        let generation = dialog.generation;
        let source = dialog.selected;
        let Some(runtime) = self.plan_balance.as_ref() else {
            return;
        };
        let store = runtime.store.clone();
        let target = source.credential_target(&runtime.local_root);
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let task = TaskId::PlanBalanceTokenDelete;
        if let Some(dialog) = self.plan_balance_dialog.as_mut() {
            dialog.busy = true;
            dialog.delete_armed = false;
            dialog.error = None;
            dialog.notice = None;
        }
        cx.notify();
        let future = {
            let deleted = executor
                .spawn(async move { store.delete(&target).map_err(|error| error.to_string()) });
            cx.spawn(async move |this, cx| {
                let result = deleted.await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |root, cx| {
                        root.tasks.complete(task);
                        root.finish_plan_balance_credential(
                            generation, source, result, false, window, cx,
                        );
                    });
                });
            })
        };
        let registration = self.tasks.register(task, CancellationToken::new(), future);
        if registration.is_err()
            && let Some(dialog) = self.plan_balance_dialog.as_mut()
        {
            dialog.busy = false;
            dialog.error = Some(Message::SettingsPlanBalanceDeleteFailed);
            cx.notify();
        }
    }

    fn finish_plan_balance_fetch(
        &mut self,
        source: PlanBalanceSource,
        token: FetchToken,
        result: Result<PlanBalanceInfo, PlanBalanceError>,
        now: SystemTime,
        cx: &mut Context<'_, Self>,
    ) {
        let mut next = None;
        if let Some(runtime) = self.plan_balance.as_mut() {
            runtime.service.complete(token, result, now);
            if let Some(pending) = runtime.pending_fetch[source.index()].take()
                && runtime.service.is_current_in_flight(pending)
            {
                next = Some(pending);
            }
        }
        if let Some(next) = next {
            self.start_plan_balance_fetch(next, cx);
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn force_plan_balance_inflight_for_test(
        &mut self,
        source: PlanBalanceSource,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = self.plan_balance.as_mut() else {
            return;
        };
        let now = runtime.clock.now();
        let Some(token) = runtime.service.begin_refresh(source, now) else {
            return;
        };
        runtime.forced_inflight_for_test[source.index()] = Some(token);
        let id = TaskId::PlanBalanceFetch(source);
        let task = cx.spawn(async move |_, _| {
            std::future::pending::<()>().await;
        });
        if let Err(error) = self.tasks.register(id, CancellationToken::new(), task) {
            log::debug!("测试在途查询任务未登记: {error:?}");
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn finish_forced_plan_balance_inflight_for_test(
        &mut self,
        source: PlanBalanceSource,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = self.plan_balance.as_mut() else {
            return;
        };
        let Some(token) = runtime.forced_inflight_for_test[source.index()].take() else {
            return;
        };
        let now = runtime.clock.now();
        self.tasks.complete(TaskId::PlanBalanceFetch(source));
        self.finish_plan_balance_fetch(source, token, Err(PlanBalanceError::Parse), now, cx);
    }

    fn finish_plan_balance_credential(
        &mut self,
        generation: u64,
        source: PlanBalanceSource,
        result: Result<(), String>,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match result {
            Ok(()) => {
                let mut immediate = None;
                if let Some(runtime) = self.plan_balance.as_mut() {
                    let now = runtime.clock.now();
                    runtime.configured[source.index()] = saved;
                    runtime.service.invalidate(source, now);
                    if saved {
                        immediate = runtime.service.begin_refresh(source, now);
                    }
                }
                if let Some(dialog) = self.plan_balance_dialog.as_mut()
                    && dialog.generation == generation
                {
                    dialog.busy = false;
                    dialog.notice = Some(if saved {
                        Message::SettingsPlanBalanceSaved
                    } else {
                        Message::SettingsPlanBalanceDeleted
                    });
                    if saved {
                        dialog
                            .token
                            .update(cx, |state, cx| state.set_value("", window, cx));
                    }
                }
                if let Some(token) = immediate {
                    self.start_plan_balance_fetch(token, cx);
                }
                self.refresh_plan_balance_configured(cx);
            }
            Err(error) => {
                log::warn!("套餐凭据写入失败: {error}");
                if let Some(dialog) = self.plan_balance_dialog.as_mut()
                    && dialog.generation == generation
                {
                    dialog.busy = false;
                    dialog.error = Some(if saved {
                        Message::SettingsPlanBalanceSaveFailed
                    } else {
                        Message::SettingsPlanBalanceDeleteFailed
                    });
                }
            }
        }
        cx.notify();
    }

    /// 手动全量刷新：5 秒冷却由状态机裁定，只查询已配置来源。
    pub(super) fn manual_plan_balance_refresh(&mut self, cx: &mut Context<'_, Self>) {
        let Some(runtime) = self.plan_balance.as_mut() else {
            return;
        };
        let now = runtime.clock.now();
        let configured = runtime.configured;
        let tokens = runtime.service.begin_manual_refresh(now, configured);
        for token in tokens {
            self.start_plan_balance_fetch(token, cx);
        }
        cx.notify();
    }

    /// 单来源只读视图；未启动运行期时返回 None。
    pub(super) fn plan_balance_view(&self, source: PlanBalanceSource) -> Option<PlanBalanceView> {
        let runtime = self.plan_balance.as_ref()?;
        Some(runtime.service.view(source, runtime.clock.now()))
    }

    pub(super) fn plan_balance_configured(&self, source: PlanBalanceSource) -> bool {
        self.plan_balance
            .as_ref()
            .is_some_and(|runtime| runtime.configured[source.index()])
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn plan_balance_token_focused_for_test(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> bool {
        self.plan_balance_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.token.read(cx).focus_handle(cx).is_focused(window))
    }

    /// 后台任务页的套餐摘要：只读同一运行态，不复制状态。
    pub(super) fn plan_balance_task_summary(&self, cx: &gpui::App) -> String {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let configured = PlanBalanceSource::ALL
            .into_iter()
            .filter(|source| self.plan_balance_configured(*source))
            .count();
        if configured == 0 {
            return language
                .text(Message::SettingsPlanBalanceUnconfigured)
                .to_owned();
        }
        PlanBalanceSource::ALL
            .into_iter()
            .filter(|source| self.plan_balance_configured(*source))
            .map(|source| {
                let summary = plan_balance_summary_text(
                    language,
                    self.plan_balance_view(source).as_ref(),
                    true,
                );
                format!("{}: {summary}", language.text(source_label(source)))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub(super) fn render_plan_balance_dialog(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let dialog = self.plan_balance_dialog.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mut body = div().flex().flex_col().gap_3().child(
            div()
                .text_sm()
                .child(language.text(Message::SettingsPlanBalanceTitle)),
        );
        let mut rows = div().flex().flex_col().gap_2();
        for source in PlanBalanceSource::ALL {
            let index = source.index();
            let selected = dialog.selected == source;
            let configured = self.plan_balance_configured(source);
            let view = self.plan_balance_view(source);
            let status = plan_balance_status_text(language, view.as_ref(), configured);
            let row = div()
                .id(gpui::ElementId::Name(
                    format!("plan-balance-source-{index}").into(),
                ))
                .debug_selector(move || format!("plan-balance-source-{index}"))
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(if selected {
                    cx.theme().accent
                } else {
                    cx.theme().border
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |root, _, _, cx| {
                        root.select_plan_balance_source(source, cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().text_sm().child(language.text(source_label(source))))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(language.text(if configured {
                                    Message::SettingsPlanBalanceConfigured
                                } else {
                                    Message::SettingsPlanBalanceUnconfigured
                                })),
                        ),
                )
                .child(
                    div()
                        .debug_selector(move || format!("plan-balance-status-{index}"))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(status),
                );
            rows = rows.child(row);
        }
        body = body.child(rows).child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.text(Message::SettingsPlanBalanceToken)),
                )
                .child(
                    div()
                        .debug_selector(|| "plan-balance-token-input".to_owned())
                        .child(Input::new(&dialog.token)),
                ),
        );
        if let Some(message) = dialog.notice {
            body = body.child(
                div()
                    .debug_selector(|| "plan-balance-notice".to_owned())
                    .text_xs()
                    .text_color(cx.theme().accent)
                    .child(language.text(message)),
            );
        }
        if let Some(message) = dialog.error {
            body = body.child(
                div()
                    .debug_selector(|| "plan-balance-error".to_owned())
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(language.text(message)),
            );
        }
        let mut actions = div().flex().flex_row().justify_end().items_center().gap_3();
        if dialog.busy {
            actions = actions.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsPlanBalanceLoading)),
            );
        } else {
            actions = actions
                .child(plan_balance_action(
                    cx,
                    "plan-balance-save-token",
                    language.text(Message::SettingsPlanBalanceSave),
                    cx.theme().accent,
                    |root, window, cx| root.save_plan_balance_token(window, cx),
                ))
                .child(plan_balance_action(
                    cx,
                    "plan-balance-delete-token",
                    language.text(if dialog.delete_armed {
                        Message::SettingsPlanBalanceDeleteConfirm
                    } else {
                        Message::SettingsPlanBalanceDelete
                    }),
                    cx.theme().danger,
                    |root, window, cx| root.delete_plan_balance_token(window, cx),
                ))
                .child(plan_balance_action(
                    cx,
                    "plan-balance-refresh",
                    language.text(Message::SettingsPlanBalanceRefresh),
                    cx.theme().accent,
                    |root, _window, cx| root.manual_plan_balance_refresh(cx),
                ));
            if dialog.delete_armed {
                actions = actions.child(
                    div()
                        .debug_selector(|| "plan-balance-delete-armed".to_owned())
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(language.text(Message::SettingsPlanBalanceDeleteArmedHint)),
                );
            }
        }
        actions = actions.child(plan_balance_action(
            cx,
            "plan-balance-close",
            language.text(Message::EditorCancel),
            cx.theme().foreground,
            |root, window, cx| {
                if let Err(error) = root.close_plan_balance_dialog(window, cx) {
                    log::warn!("套餐余量对话框关闭失败: {error:?}");
                }
            },
        ));
        body = body.child(actions);
        let dialog_element = div()
            .debug_selector(|| "plan-balance-dialog".to_owned())
            .track_focus(&dialog.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.close_plan_balance_dialog(window, cx)
                {
                    log::warn!("套餐余量对话框关闭失败: {error:?}");
                }
            }))
            .w(ui::px(560.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(body);
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(90.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dialog_element),
                )
                .into_any_element(),
        )
    }
}

impl SettingsView {
    /// 套餐余量独立页：只读运行态，凭据入口在页头。
    pub(super) fn render_plan_balance_page(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let root = self.root.upgrade();
        let root = root.as_ref().map(|root| root.read(cx));
        let mut panel = div()
            .debug_selector(|| "settings-plan-balance-page".to_owned())
            .flex()
            .flex_col()
            .gap_2()
            .pt_2();
        for source in PlanBalanceSource::ALL {
            let index = source.index();
            let configured = root
                .as_ref()
                .is_some_and(|root| root.plan_balance_configured(source));
            let view = root
                .as_ref()
                .and_then(|root| root.plan_balance_view(source));
            let status = plan_balance_page_status_text(language, view.as_ref(), configured);
            let status_color = plan_balance_status_color(
                view.as_ref().is_some_and(|view| view.error.is_some()),
                cx.theme().muted_foreground,
                cx.theme().danger,
            );
            let mut details = div().flex().flex_col().gap_1();
            if let Some(info) = view.as_ref().and_then(|view| view.result.as_ref()) {
                if info.frozen {
                    details = details.child(
                        div()
                            .debug_selector(move || format!("settings-plan-balance-frozen-{index}"))
                            .text_xs()
                            .text_color(cx.theme().danger)
                            .child(language.text(Message::SettingsPlanBalanceFrozen)),
                    );
                }
                if let Some(amount) = &info.amount {
                    details = details.child(
                        div()
                            .debug_selector(move || format!("settings-plan-balance-amount-{index}"))
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child(format!(
                                "{}: {} {}",
                                language.text(Message::SettingsPlanBalanceAmount),
                                amount.value,
                                amount.currency
                            )),
                    );
                }
                if let Some(windows) = &info.windows {
                    for (label, window, selector_suffix) in [
                        (
                            Message::SettingsPlanBalanceFiveHour,
                            &windows.five_hour,
                            "five",
                        ),
                        (
                            Message::SettingsPlanBalanceSevenDay,
                            &windows.seven_day,
                            "seven",
                        ),
                    ] {
                        details =
                            details.child(div().text_xs().text_color(cx.theme().foreground).child(
                                format!("{}: {}%", language.text(label), window.used_percent),
                            ));
                        if let Some(reset) = &window.resets_at {
                            let reset_selector = if selector_suffix == "five" {
                                format!("settings-plan-balance-reset-{index}")
                            } else {
                                format!("settings-plan-balance-reset-{index}-seven")
                            };
                            details = details.child(
                                div()
                                    .debug_selector(move || reset_selector.clone())
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.format(
                                        Message::SettingsPlanBalanceResetAt,
                                        &[("value", reset)],
                                    )),
                            );
                        }
                    }
                }
            }
            if let Some(last_success) = view.as_ref().and_then(|view| view.last_success) {
                details = details.child(
                    div()
                        .debug_selector(move || {
                            format!("settings-plan-balance-last-success-{index}")
                        })
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(language.format(
                            Message::SettingsPlanBalanceLastSuccess,
                            &[("value", &crate::time_format::utc_label(last_success))],
                        )),
                );
            }
            panel = panel.child(
                div()
                    .debug_selector(move || format!("settings-plan-balance-source-{index}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().child(language.text(source_label(source))))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(language.text(if configured {
                                        Message::SettingsPlanBalanceConfigured
                                    } else {
                                        Message::SettingsPlanBalanceUnconfigured
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("settings-plan-balance-status-{index}"))
                            .text_xs()
                            .text_color(status_color)
                            .child(status),
                    )
                    .child(details),
            );
        }
        panel.into_any_element()
    }
}

fn plan_balance_action(
    cx: &Context<'_, AppRoot>,
    id: &'static str,
    label: &'static str,
    color: gpui::Hsla,
    action: impl Fn(&mut AppRoot, &mut Window, &mut Context<'_, AppRoot>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px_2()
        .text_xs()
        .cursor_pointer()
        .text_color(color)
        .child(label)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |root, _, window, cx| {
                cx.stop_propagation();
                action(root, window, cx);
            }),
        )
        .into_any_element()
}

fn plan_balance_status_text(
    language: crate::i18n::UiLanguage,
    view: Option<&PlanBalanceView>,
    configured: bool,
) -> String {
    if !configured {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    }
    let Some(view) = view else {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    };
    if view.loading {
        return language
            .text(Message::SettingsPlanBalanceLoading)
            .to_owned();
    }
    let mut parts = Vec::new();
    if let Some(error) = view.error {
        parts.push(language.text(error_message(error)).to_owned());
    }
    if let Some(info) = &view.result {
        if info.frozen {
            parts.push(language.text(Message::SettingsPlanBalanceFrozen).to_owned());
        }
        parts.extend(plan_balance_info_text(language, info));
    }
    if view.stale {
        parts.push(language.text(Message::SettingsPlanBalanceStale).to_owned());
    }
    parts.join(" · ")
}

/// 任务行摘要：错误、最后成功时间、加载与过期，不复制结果正文。
fn plan_balance_summary_text(
    language: crate::i18n::UiLanguage,
    view: Option<&PlanBalanceView>,
    configured: bool,
) -> String {
    if !configured {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    }
    let Some(view) = view else {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    };
    let mut parts = Vec::new();
    if let Some(error) = view.error {
        parts.push(language.text(error_message(error)).to_owned());
    }
    if let Some(last_success) = view.last_success {
        parts.push(language.format(
            Message::SettingsPlanBalanceLastSuccess,
            &[("value", &crate::time_format::utc_label(last_success))],
        ));
    } else if view.error.is_none() {
        parts.push(
            language
                .text(Message::SettingsPlanBalanceNeverQueried)
                .to_owned(),
        );
    }
    if view.loading {
        parts.push(
            language
                .text(Message::SettingsPlanBalanceLoading)
                .to_owned(),
        );
    }
    if view.stale {
        parts.push(language.text(Message::SettingsPlanBalanceStale).to_owned());
    }
    parts.join(" · ")
}

/// 页面状态行只显示错误/加载/过期；结果明细由结构化行渲染。
fn plan_balance_page_status_text(
    language: crate::i18n::UiLanguage,
    view: Option<&PlanBalanceView>,
    configured: bool,
) -> String {
    if !configured {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    }
    let Some(view) = view else {
        return language
            .text(Message::SettingsPlanBalanceUnconfigured)
            .to_owned();
    };
    if view.loading {
        return language
            .text(Message::SettingsPlanBalanceLoading)
            .to_owned();
    }
    let mut parts = Vec::new();
    if let Some(error) = view.error {
        parts.push(language.text(error_message(error)).to_owned());
    }
    if view.stale {
        parts.push(language.text(Message::SettingsPlanBalanceStale).to_owned());
    }
    parts.join(" · ")
}

/// 错误状态使用危险色，其余使用次要文字色。
fn plan_balance_status_color(has_error: bool, muted: gpui::Hsla, danger: gpui::Hsla) -> gpui::Hsla {
    if has_error { danger } else { muted }
}

fn plan_balance_info_text(
    language: crate::i18n::UiLanguage,
    info: &PlanBalanceInfo,
) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(amount) = &info.amount {
        parts.push(format!(
            "{}: {} {}",
            language.text(Message::SettingsPlanBalanceAmount),
            amount.value,
            amount.currency
        ));
    }
    if let Some(windows) = &info.windows {
        parts.push(format!(
            "{}: {}%",
            language.text(Message::SettingsPlanBalanceFiveHour),
            windows.five_hour.used_percent
        ));
        if let Some(reset) = &windows.five_hour.resets_at {
            parts.push(language.format(Message::SettingsPlanBalanceResetAt, &[("value", reset)]));
        }
        parts.push(format!(
            "{}: {}%",
            language.text(Message::SettingsPlanBalanceSevenDay),
            windows.seven_day.used_percent
        ));
        if let Some(reset) = &windows.seven_day.resets_at {
            parts.push(language.format(Message::SettingsPlanBalanceResetAt, &[("value", reset)]));
        }
    }
    parts
}

#[cfg(test)]
mod settings_plan_balance_tests {
    use super::*;

    #[test]
    fn task_summary_reports_last_success_and_error() {
        let view = PlanBalanceView {
            result: None,
            error: Some(PlanBalanceError::Parse),
            loading: false,
            stale: false,
            last_success: Some(std::time::UNIX_EPOCH),
        };
        let text = plan_balance_summary_text(crate::i18n::UiLanguage::ZhCn, Some(&view), true);
        assert!(text.contains("最后成功"), "摘要必须包含最后成功时间");
        assert!(text.contains("1970-01-01"), "最后成功时间必须格式化");
        assert!(text.contains("响应格式"), "摘要必须包含封闭错误文案");
    }

    #[test]
    fn page_status_text_keeps_loading_and_closed_errors() {
        let language = crate::i18n::UiLanguage::ZhCn;
        let loading = PlanBalanceView {
            result: None,
            error: None,
            loading: true,
            stale: false,
            last_success: None,
        };
        assert_eq!(
            plan_balance_page_status_text(language, Some(&loading), true),
            language.text(Message::SettingsPlanBalanceLoading)
        );
        let failed = PlanBalanceView {
            loading: false,
            error: Some(PlanBalanceError::Parse),
            ..loading
        };
        let text = plan_balance_page_status_text(language, Some(&failed), true);
        assert!(text.contains(language.text(Message::SettingsPlanBalanceErrorParse)));
    }

    #[test]
    fn plan_balance_status_color_uses_danger_only_for_errors() {
        let muted = gpui::hsla(0.0, 0.0, 0.5, 1.0);
        let danger = gpui::hsla(0.0, 1.0, 0.5, 1.0);
        assert_eq!(
            plan_balance_status_color(true, muted, danger),
            danger,
            "错误状态必须使用危险色"
        );
        assert_eq!(
            plan_balance_status_color(false, muted, danger),
            muted,
            "普通状态不得使用危险色"
        );
    }
}
