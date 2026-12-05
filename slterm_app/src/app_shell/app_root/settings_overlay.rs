//! 无项目设置浮层：AppRoot 独立持有实体、应用级 ViewKey 与焦点注册。
//!
//! 页面内容由 `settings_controls` 的字段表驱动：标量控件实时写运行值与
//! 唯一写队列，AppRoot 负责全局快照热应用与字段级副作用。

use crate::app_shell::ui_scale as ui;
use std::collections::BTreeMap;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    div, relative,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputEvent, InputState};
use slterm_settings::SettingsRegistry;
use slterm_settings::json::Value;
use slterm_workspace::{PanelGroupId, ProjectId, SideViewId, ViewKey};

use crate::ai_hook::draft_host::HooksDraftOwner;

use super::AppRoot;
use super::commands::AppRootError;
use super::focus_manager::{FocusRegistration, FocusToken};
use super::keybind_config::current_keybinds;
use super::panel_host::PanelContent;
use super::settings_controls::{
    FIELDS, PathRule, SettingsControl, SettingsFieldUi, fields_for_page, path_rule, path_shape_ok,
    path_target_allowed, typed_value, ui_scale_description,
};
use crate::settings_state::{
    SettingsPageId, SettingsViewState, SettingsViewStateStore, theme_field_followups,
};
use settings_learning::{LearningClearState, LearningPersistenceState};

mod hooks;
mod settings_learning;
mod settings_runtime;
mod shortcuts;

pub(super) struct SettingsView {
    pub(super) focus_handle: gpui::FocusHandle,
    selected_page: SettingsPageId,
    /// 应用级浮层可用 Escape／返回工作区关闭；项目面板走统一面板关闭链。
    overlay: bool,
    view_key: ViewKey,
    view_states: Option<SettingsViewStateStore>,
    /// 字段修改统一交给 AppRoot：运行值、写队列、热应用与副作用单点。
    pub(super) root: WeakEntity<AppRoot>,
    /// Windows 集成端口：设置页展示实际启动项与托盘可用性的只读事实。
    windows: std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
    /// 文本／颜色字段的输入实体按字段键缓存，跨页切换保留未提交编辑。
    inputs: BTreeMap<&'static str, Entity<InputState>>,
    /// 仅用于保持 InputState 订阅存活，不直接读取。
    #[allow(dead_code)]
    input_subscriptions: Vec<Subscription>,
    /// 校验失败瞬态标记：只在本次视图内提示，不进入持久状态。
    invalid_fields: BTreeMap<&'static str, Instant>,
    /// 已回填的运行值世代；与 AppRoot 世代不同即在下一次绘制同步控件。
    synced_settings_revision: u64,
    /// 切页等显式动作要求下一次绘制强制回填，清除未提交文本。
    force_input_sync: bool,
    /// 程序化 set_value 期间抑制 InputEvent::Change，避免回写循环。
    syncing_inputs: bool,
    /// 路径字段的后台真实目标检查；新输入替换旧任务，迟到结果按代次丢弃。
    path_checks: BTreeMap<&'static str, PathCheck>,
    next_path_check: u64,
    /// 后台任务周期输入：按任务缓存，失焦或 Enter 才提交。
    pub(super) task_inputs: BTreeMap<&'static str, Entity<InputState>>,
    /// 只用于保持任务输入订阅存活，不直接读取。
    #[allow(dead_code)]
    pub(super) task_input_subscriptions: Vec<Subscription>,
    /// 非法周期草稿标记；保留输入文本并显示范围，不覆盖。
    pub(super) task_interval_errors: std::collections::BTreeSet<&'static str>,
    /// 导航过滤输入与瞬态查询；不进入持久状态。
    nav_filter: Entity<InputState>,
    #[allow(dead_code)]
    nav_filter_subscription: Subscription,
    nav_query: String,
    global_group_collapsed: bool,
    agent_group_collapsed: bool,
    /// 稳定面板身份；项目设置面板安装后绑定，Hooks 草稿键据此隔离。
    panel_id: Option<slterm_workspace::PanelId>,
    hooks_layer: crate::ai_hook::draft_host::HooksDraftLayer,
    /// Hooks JSON 多行编辑器；内容由帧间同步与草稿一致。
    hooks_input: Option<Entity<InputState>>,
    #[allow(dead_code)]
    hooks_input_subscription: Option<Subscription>,
    hooks_sync_key: Option<crate::ai_hook::draft_host::HooksDraftKey>,
    hooks_synced_generation: u64,
    /// JSON／GUI 编辑模式；瞬态，不进入 ViewState。
    hooks_mode: super::hooks_page::HooksEditMode,
    /// GUI 表单的输入实体、待新增 handler 与行内诊断。
    hooks_form: super::hooks_page::HooksFormState,
    /// 完整诊断列表是否展开；瞬态。
    hooks_diagnostics_expanded: bool,
    /// 「关于」页第三方声明是否展开；瞬态，不进入 ViewState。
    pub(super) about_notices_open: bool,
    /// 外观页壁纸预览；瞬态，路径变化时后台重载。
    pub(super) wallpaper_preview: super::settings_wallpaper::WallpaperPreviewState,
    /// Hooks 草稿的危险动作确认：重载/丢弃同一键。
    pub(super) hooks_confirm: Option<(
        crate::ai_hook::draft_host::HooksDraftKey,
        super::hooks_page::HooksConfirm,
    )>,
    /// 学习清空的确认／回执瞬态。
    learning_clear_state: LearningClearState,
    /// 等待学习写线程回执的后台任务；页面销毁即取消接收。
    learning_clear_task: Option<gpui::Task<()>>,
    /// 学习持久化重试/重置的确认／回执瞬态。
    learning_persistence_state: LearningPersistenceState,
    /// 等待学习写线程持久化回执的后台任务；页面销毁即取消接收。
    learning_persistence_task: Option<gpui::Task<()>>,
    /// Agent 基础页当前 CLI；瞬态，不进入 ViewState。
    pub(super) agent_cli: Option<&'static str>,
    /// Agent 基础页三个新增输入；按页面生命周期存在。
    pub(super) agent_custom_input: Option<Entity<InputState>>,
    pub(super) agent_alias_input: Option<Entity<InputState>>,
    pub(super) agent_runtime_input: Option<Entity<InputState>>,
    /// 基础配置页内联形状校验错误；切页或切 CLI 清除。
    pub(super) agent_basic_error: Option<crate::i18n::Message>,
    /// 设置「未完成操作」区待确认的损坏侧栏记录；瞬态，切页或取消即清除。
    pub(super) unfinished_reset_confirm: Option<SideViewId>,
}

/// 单个路径字段的后台检查身份；任务释放即取消，代次拦截迟到回执。
struct PathCheck {
    generation: u64,
    _task: gpui::Task<()>,
}

/// 设置视图的共享运行根与平台端口：构造参数聚合，避免位置参数继续膨胀。
/// 真实生效主题：自定义定义命中缓存时显示其名，否则显示回退的内置主题。
pub(super) fn active_theme_display(
    root: &gpui::WeakEntity<AppRoot>,
    cx: &gpui::App,
) -> Option<(String, bool)> {
    let root = root.upgrade()?;
    let runtime = root.read(cx).settings.runtime();
    let custom = runtime.custom_theme.as_deref();
    let cached = custom.and_then(crate::theme_library::cache::get);
    Some(match (custom, cached) {
        (Some(_), Some(definition)) => (definition.name.clone(), false),
        (Some(_), None) => (runtime.theme.prompt_name().to_owned(), true),
        (None, _) => (runtime.theme.prompt_name().to_owned(), false),
    })
}

pub(super) struct SettingsViewRoots {
    pub(super) root: WeakEntity<AppRoot>,
    pub(super) windows:
        std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
}

impl SettingsView {
    fn new_overlay(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        view_states: SettingsViewStateStore,
        roots: SettingsViewRoots,
        initial_values: BTreeMap<&'static str, Option<Value>>,
    ) -> Self {
        Self::with_state(
            window,
            cx,
            ViewKey::AppSettingsOverlay,
            Some(view_states),
            true,
            roots,
            initial_values,
        )
    }

    pub(super) fn with_state(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        view_key: ViewKey,
        view_states: Option<SettingsViewStateStore>,
        overlay: bool,
        roots: SettingsViewRoots,
        initial_values: BTreeMap<&'static str, Option<Value>>,
    ) -> Self {
        let SettingsViewRoots { root, windows } = roots;
        // 失效页回退到宿主可用页并提示；回退结果立即写回，后续重开稳定。
        let restored = view_states
            .as_ref()
            .and_then(|store| store.state(&view_key));
        let (global_group_collapsed, agent_group_collapsed) = restored
            .as_ref()
            .map(|state| {
                (
                    state.global_group_collapsed(),
                    state.agent_group_collapsed(),
                )
            })
            .unwrap_or((false, false));
        let (selected_page, fell_back) = match &restored {
            Some(state) => {
                let (state, fell_back) = SettingsViewState::restore(
                    state.selected_page(),
                    state.declared_page_params().clone(),
                    &SettingsPageId::ALL,
                );
                (state.selected_page(), fell_back)
            }
            None => (SettingsPageId::Appearance, false),
        };
        if fell_back {
            super::events::notify_settings_page_fallback(cx);
            if let Some(store) = &view_states {
                store.checkpoint(
                    &view_key,
                    SettingsViewState::new(selected_page)
                        .with_collapsed_groups(global_group_collapsed, agent_group_collapsed),
                );
            }
        }
        // 重建视图（关闭重开、重启）恒回 User 层；项目／Local 层由用户显式切换。
        let hooks_layer = crate::ai_hook::draft_host::HooksDraftLayer::User;
        let mut inputs = BTreeMap::new();
        let mut input_subscriptions = Vec::new();
        for field in FIELDS {
            if !matches!(
                field.control,
                SettingsControl::Text | SettingsControl::Color
            ) {
                continue;
            }
            let initial = text_field_value(initial_values.get(field.key).and_then(Option::as_ref));
            let key = field.key;
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(initial, window, cx);
                state
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |view, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        view.on_input_change(key, input.clone(), window, cx);
                    }
                },
            );
            inputs.insert(key, input);
            input_subscriptions.push(subscription);
        }
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let nav_filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language.text(crate::i18n::Message::SettingsSidebarNavSearch))
        });
        let nav_filter_subscription = cx.subscribe_in(
            &nav_filter,
            window,
            |view, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    view.nav_query = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        let (task_inputs, task_input_subscriptions) = Self::build_task_inputs(window, cx);
        let hooks_input = cx.new(|cx| InputState::new(window, cx).multi_line(true));
        let hooks_input_subscription = cx.subscribe_in(
            &hooks_input,
            window,
            |view, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    view.on_hooks_text_change(input.clone(), window, cx);
                }
            },
        );
        Self {
            focus_handle: cx.focus_handle(),
            selected_page,
            overlay,
            view_key,
            view_states,
            root,
            windows,
            inputs,
            input_subscriptions,
            invalid_fields: BTreeMap::new(),
            synced_settings_revision: 0,
            force_input_sync: false,
            syncing_inputs: false,
            path_checks: BTreeMap::new(),
            next_path_check: 0,
            panel_id: None,
            hooks_layer,
            hooks_input: Some(hooks_input),
            hooks_input_subscription: Some(hooks_input_subscription),
            hooks_sync_key: None,
            hooks_synced_generation: 0,
            task_inputs,
            task_input_subscriptions,
            task_interval_errors: std::collections::BTreeSet::new(),
            nav_filter,
            nav_filter_subscription,
            nav_query: String::new(),
            global_group_collapsed,
            agent_group_collapsed,
            hooks_mode: super::hooks_page::HooksEditMode::Json,
            hooks_form: super::hooks_page::HooksFormState::default(),
            hooks_diagnostics_expanded: false,
            about_notices_open: false,
            wallpaper_preview: super::settings_wallpaper::WallpaperPreviewState::default(),
            hooks_confirm: None,
            learning_clear_state: LearningClearState::Idle,
            learning_clear_task: None,
            learning_persistence_state: LearningPersistenceState::Idle,
            learning_persistence_task: None,
            agent_cli: None,
            agent_custom_input: None,
            agent_alias_input: None,
            agent_runtime_input: None,
            agent_basic_error: None,
            unfinished_reset_confirm: None,
        }
    }

    /// Hooks 层可绑定的项目：仅项目 Settings 面板提供 Project／Local 层。
    pub(super) fn hooks_project(&self) -> Option<ProjectId> {
        match &self.view_key {
            ViewKey::Settings { project_id } => Some(*project_id),
            _ => None,
        }
    }

    /// 应用级浮层身份：没有项目面板 PanelId，Hooks 草稿归 Overlay 所有者。
    pub(super) const fn is_overlay(&self) -> bool {
        self.overlay
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) const fn view_key(&self) -> ViewKey {
        ViewKey::AppSettingsOverlay
    }

    pub(super) const fn current_page(&self) -> SettingsPageId {
        self.selected_page
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) const fn selected_page_for_test(&self) -> SettingsPageId {
        self.selected_page
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn set_nav_query_for_test(&mut self, query: &str, cx: &mut Context<'_, Self>) {
        self.nav_query = query.to_owned();
        cx.notify();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_query_for_test(&self) -> String {
        self.nav_query.clone()
    }

    /// 折叠分组变化即写回同一 ViewState；过滤与临时态仍不持久化。
    fn persist_nav_state(&self) {
        let Some(store) = &self.view_states else {
            return;
        };
        let params = store
            .state(&self.view_key)
            .map(|state| state.declared_page_params().clone())
            .unwrap_or_default();
        let mut state = SettingsViewState::new(self.selected_page)
            .with_collapsed_groups(self.global_group_collapsed, self.agent_group_collapsed);
        for (key, value) in params {
            state = state.with_page_param(&key, &value);
        }
        store.checkpoint(&self.view_key, state);
    }

    pub(super) fn select_page(&mut self, page: SettingsPageId, cx: &mut Context<'_, Self>) {
        if self.selected_page == page {
            return;
        }
        self.selected_page = page;
        // 切页取消未确认的清空/重置；回执进行中则由任务自身结算。
        if self.learning_clear_state == LearningClearState::Confirm {
            self.learning_clear_state = LearningClearState::Idle;
        }
        if self.learning_persistence_state == LearningPersistenceState::ResetConfirm {
            self.learning_persistence_state = LearningPersistenceState::Idle;
        }
        // 切页卸载快捷键页：录制瞬态必须结束并恢复普通命令派发
        cx.set_global(super::keybind_config::KeybindRecording::default());
        // 切页清除上一页未提交的非法文本：下一次绘制从运行值回填全部控件。
        self.force_input_sync = true;
        self.agent_basic_error = None;
        self.unfinished_reset_confirm = None;
        // AgentHooks 页首次进入才探测安装状态：探测是阻塞 I/O，只在后台执行。
        if page == SettingsPageId::AgentBasic
            && let Some(root) = self.root.upgrade()
        {
            root.update(cx, |root, cx| {
                root.request_agent_hooks_inspect(cx);
                root.ensure_agent_files_config_loading(cx);
            });
        }
        if page == SettingsPageId::Hooks {
            self.request_hooks_draft(cx);
        }
        if page == SettingsPageId::Application
            && let Some(root) = self.root.upgrade()
        {
            root.update(cx, |root, cx| root.refresh_runtime_status(cx));
        }
        if let Some(store) = &self.view_states {
            // 声明式页内参数随页面保留；选中页是唯一可变的持久事实。
            let params = store
                .state(&self.view_key)
                .map(|state| state.declared_page_params().clone())
                .unwrap_or_default();
            let mut state = SettingsViewState::new(page)
                .with_collapsed_groups(self.global_group_collapsed, self.agent_group_collapsed);
            for (key, value) in params {
                state = state.with_page_param(&key, &value);
            }
            store.checkpoint(&self.view_key, state);
        }
        cx.notify();
    }

    fn request_close(cx: &mut Context<'_, Self>) {
        cx.emit(SettingsViewEvent::Close);
    }

    /// 各字段当前值快照；借用只在函数内完成，渲染与监听不持有 store 引用。
    fn field_values(&self, cx: &App) -> BTreeMap<&'static str, Option<Value>> {
        let registry = SettingsRegistry::new();
        let root_entity = self.root.upgrade();
        let root_ref = root_entity.as_ref().map(|root| root.read(cx));
        let fallback = slterm_settings::RawSettings::default();
        let raw = root_ref
            .as_ref()
            .map_or(&fallback, |root| root.settings.values());
        FIELDS
            .iter()
            .map(|field| {
                (
                    field.key,
                    registry
                        .recover(raw, field.key)
                        .and_then(|recovery| recovery.value),
                )
            })
            .collect()
    }

    /// 控件提交：注册表校验是唯一闸门；非法值只显示瞬态提示。
    pub(super) fn commit_field(
        &mut self,
        key: &'static str,
        value: Value,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(rule) = path_rule(key) {
            self.commit_path_field(key, value, rule, cx);
            return;
        }
        let registry = SettingsRegistry::new();
        if registry.validate(key, &value) != Some(true) {
            self.invalid_fields.insert(key, Instant::now());
            cx.notify();
            return;
        }
        self.invalid_fields.remove(key);
        if let Some(root) = self.root.upgrade() {
            root.update(cx, |root, cx| root.apply_settings_field(key, value, cx));
        }
        cx.notify();
    }

    /// 路径字段：先做无 I/O 形状校验，再在后台确认真实目标存在且类型匹配。
    fn commit_path_field(
        &mut self,
        key: &'static str,
        value: Value,
        rule: PathRule,
        cx: &mut Context<'_, Self>,
    ) {
        // 新输入取代旧检查；被替换任务的迟到回执由代次丢弃。
        self.path_checks.remove(key);
        let Some(text) = value.as_str().map(str::to_owned) else {
            self.invalid_fields.insert(key, Instant::now());
            cx.notify();
            return;
        };
        if !path_shape_ok(&text, rule) {
            self.invalid_fields.insert(key, Instant::now());
            cx.notify();
            return;
        }
        // 空壁纸路径表示「无壁纸」，直接落运行值，不做后台目标检查。
        if text.trim().is_empty() {
            self.invalid_fields.remove(key);
            if let Some(root) = self.root.upgrade() {
                root.update(cx, |root, cx| {
                    root.apply_settings_field(key, Value::String(String::new()), cx)
                });
            }
            cx.notify();
            return;
        }
        self.next_path_check = self.next_path_check.wrapping_add(1);
        let generation = self.next_path_check;
        let executor = cx.background_executor().clone();
        let check_text = text.clone();
        let task = cx.spawn(async move |this, cx| {
            let allowed = executor
                .spawn(async move { path_target_allowed(&check_text, rule) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.finish_path_check(key, generation, text, allowed, cx);
            });
        });
        self.path_checks.insert(
            key,
            PathCheck {
                generation,
                _task: task,
            },
        );
        cx.notify();
    }

    /// 后台目标检查回执：只有最新代次可清除非法标记并写入运行值。
    fn finish_path_check(
        &mut self,
        key: &'static str,
        generation: u64,
        text: String,
        allowed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.path_checks.get(key).map(|check| check.generation) != Some(generation) {
            return;
        }
        self.path_checks.remove(key);
        if allowed {
            self.invalid_fields.remove(key);
            if let Some(root) = self.root.upgrade() {
                root.update(cx, |root, cx| {
                    root.apply_settings_field(key, Value::String(text), cx);
                });
            }
        } else {
            self.invalid_fields.insert(key, Instant::now());
        }
        cx.notify();
    }

    fn on_input_change(
        &mut self,
        key: &'static str,
        input: Entity<InputState>,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.syncing_inputs {
            // 程序化回填不是用户编辑，不得再次提交。
            return;
        }
        let text = input.read(cx).value().to_string();
        self.commit_field(key, Value::String(text), cx);
    }

    /// 运行值世代变化或切页后回填文本控件；聚焦中的输入保留用户编辑。
    fn sync_inputs_from_runtime(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let (revision, updates) = {
            let root = root.read(cx);
            let registry = SettingsRegistry::new();
            let updates = self
                .inputs
                .keys()
                .map(|key| {
                    let value = registry
                        .recover(root.settings.values(), key)
                        .and_then(|recovery| recovery.value);
                    (*key, text_field_value(value.as_ref()))
                })
                .collect::<Vec<_>>();
            (root.settings_revision, updates)
        };
        self.synced_settings_revision = revision;
        self.force_input_sync = false;
        self.syncing_inputs = true;
        for (key, text) in updates {
            let Some(input) = self.inputs.get(key) else {
                continue;
            };
            let current = input.read(cx).value().to_string();
            let focused = window
                .focused(cx)
                .is_some_and(|handle| handle == input.read(cx).focus_handle(cx));
            if current != text && !focused {
                input.update(cx, |state, cx| state.set_value(text, window, cx));
                self.invalid_fields.remove(key);
            }
        }
        self.sync_task_inputs(window, cx);
        self.syncing_inputs = false;
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn input_value_for_test(&self, key: &str, cx: &App) -> Option<String> {
        self.inputs
            .get(key)
            .map(|input| input.read(cx).value().to_string())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn field_invalid_for_test(&self, key: &str) -> bool {
        self.invalid_fields.contains_key(key)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn status_messages_for_test(
        &self,
        cx: &App,
    ) -> Vec<crate::settings_state::SettingsStatusLine> {
        self.status_messages(cx)
    }

    /// 测试把真实键盘焦点交给字段输入框；生产路径由鼠标命中或键盘导航送焦。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn focus_input_for_test(
        &self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(input) = self.inputs.get(key) {
            let handle = input.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        }
    }

    /// 测试直接以文本走与输入框相同的提交路径。
    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn commit_text_for_test(
        &mut self,
        key: &'static str,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.commit_field(key, Value::String(text.to_owned()), cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn input_is_focused_for_test(&self, key: &str, window: &Window, cx: &App) -> bool {
        self.inputs
            .get(key)
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn select_page_for_test(
        &mut self,
        page: SettingsPageId,
        cx: &mut Context<'_, Self>,
    ) {
        self.select_page(page, cx);
    }

    /// 输入框内容是否已经对应当前草稿键与同步代次。
    pub(super) fn hooks_sync_matches(
        &self,
        key: crate::ai_hook::draft_host::HooksDraftKey,
        generation: u64,
    ) -> bool {
        self.hooks_sync_key == Some(key) && self.hooks_synced_generation == generation
    }

    /// 帧间同步：把草稿文本回填到多行编辑器并记录已同步代次。
    pub(super) fn apply_hooks_sync(
        &mut self,
        key: crate::ai_hook::draft_host::HooksDraftKey,
        text: String,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(input) = &self.hooks_input {
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        }
        self.hooks_sync_key = Some(key);
        self.hooks_synced_generation = generation;
    }

    fn render_page(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        if self.selected_page == SettingsPageId::AgentBasic {
            // 基础配置是结构化字段，但页级恢复默认仍复用统一页头入口。
            let header = self.render_page_header(self.selected_page, window, cx);
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .child(header)
                .child(super::settings_agents::render_agent_basic_page(
                    self, window, cx,
                ))
                .into_any_element();
        }
        if self.selected_page == SettingsPageId::Hooks {
            return super::hooks_page::render_hooks_page(self, window, cx);
        }
        if self.selected_page == SettingsPageId::BackgroundTasks {
            return self.render_background_tasks_page(cx);
        }
        if self.selected_page == SettingsPageId::PlanBalance {
            let header = self.render_page_header(self.selected_page, window, cx);
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .child(header)
                .child(self.render_plan_balance_page(cx))
                .into_any_element();
        }
        if self.selected_page == SettingsPageId::Shortcuts {
            return self.render_shortcuts_page(cx);
        }
        if self.selected_page == SettingsPageId::About {
            return super::settings_about::render_about_page(self, cx);
        }
        if self.selected_page == SettingsPageId::Appearance {
            self.sync_wallpaper_preview(cx);
        }
        let values = self.field_values(cx);
        let mut children: Vec<AnyElement> = Vec::new();
        let mut current_section = None;
        for field in fields_for_page(self.selected_page) {
            if current_section != Some(field.section) {
                current_section = Some(field.section);
                children.push(
                    div()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            cx.global::<crate::app_shell::config::Settings>()
                                .language
                                .text(field.section),
                        )
                        .into_any_element(),
                );
            }
            children.push(self.render_field(
                field,
                values.get(field.key).and_then(Option::as_ref),
                window,
                cx,
            ));
            if field.key == "background_image" {
                children.push(self.render_wallpaper_preview(cx));
            }
        }
        if children.is_empty() {
            children.push(
                div()
                    .p_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        cx.global::<crate::app_shell::config::Settings>()
                            .language
                            .text(self.selected_page.message()),
                    )
                    .into_any_element(),
            );
        }
        let header = self.render_page_header(self.selected_page, window, cx);
        let active_theme_panel = (self.selected_page == SettingsPageId::Appearance)
            .then(|| {
                let (name, fallback) = active_theme_display(&self.root, cx)?;
                let language = cx.global::<crate::app_shell::config::Settings>().language;
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pt_2()
                        .child(
                            div()
                                .debug_selector(|| "settings-active-theme".to_owned())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(language.format(
                                    crate::i18n::Message::SettingsAppearanceActiveTheme,
                                    &[("name", name.as_str())],
                                )),
                        )
                        .when(fallback, |element| {
                            element.child(
                                div()
                                    .debug_selector(|| "settings-active-theme-fallback".to_owned())
                                    .text_xs()
                                    .text_color(cx.theme().danger)
                                    .child(language.text(
                                        crate::i18n::Message::SettingsAppearanceActiveThemeFallback,
                                    )),
                            )
                        })
                        .into_any_element(),
                )
            })
            .flatten();
        let runtime_panel = (self.selected_page == SettingsPageId::Application)
            .then(|| super::settings_runtime_panel::render_runtime_panel(&self.root, cx));
        let learning_panel = (self.selected_page == SettingsPageId::Terminal)
            .then(|| self.render_learning_panel(cx));
        let sidebar_panel = (self.selected_page == SettingsPageId::Application)
            .then(|| super::settings_sidebar_panel::render_sidebar_panel(&self.root, cx));
        let startup_report_panel = (self.selected_page == SettingsPageId::Application)
            .then(|| super::settings_startup_report::render_startup_report_panel(&self.root, cx));
        let unfinished_panel = (self.selected_page == SettingsPageId::Application)
            .then(|| {
                super::settings_unfinished::render_unfinished_panel(
                    &self.root,
                    self.unfinished_reset_confirm,
                    cx,
                )
            })
            .flatten();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(header)
            .children(active_theme_panel)
            .children(learning_panel)
            .children(runtime_panel)
            .children(children)
            .children(startup_report_panel)
            .children(sidebar_panel)
            .children(unfinished_panel)
            .into_any_element()
    }

    /// 自绘控件的焦点句柄按稳定键持久化；重新渲染不得更换焦点身份。
    pub(super) fn control_focus(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        key: impl Into<String>,
    ) -> FocusHandle {
        window
            .use_keyed_state(
                format!("settings-control-focus-{}", key.into()),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone()
    }

    fn render_field(
        &mut self,
        field: &'static SettingsFieldUi,
        current: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let registry = SettingsRegistry::new();
        let def = registry
            .lookup(field.key)
            .expect("控件字段必须已在注册表登记");
        let key = field.key;
        let control: AnyElement = match &field.control {
            SettingsControl::Toggle => {
                let enabled = matches!(current, Some(Value::Bool(true)));
                let next = Value::Bool(!enabled);
                let next_key = next.clone();
                let focus = Self::control_focus(window, cx, format!("toggle-{key}"));
                div()
                    .id(gpui::ElementId::Name(
                        format!("settings-toggle-{key}").into(),
                    ))
                    .track_focus(&focus)
                    .tab_stop(true)
                    .focus_visible(|_| super::sidebar::side_button_focus_style(cx.theme().accent))
                    .w(ui::px(36.0))
                    .h(ui::px(20.0))
                    .rounded_full()
                    .border_1()
                    .border_color(if enabled {
                        cx.theme().accent
                    } else {
                        cx.theme().border
                    })
                    .bg(if enabled {
                        cx.theme().accent.opacity(0.35)
                    } else {
                        cx.theme().transparent
                    })
                    .cursor_pointer()
                    .debug_selector(move || format!("settings-field-{key}-toggle"))
                    .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            view.commit_field(key, next_key.clone(), cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| view.commit_field(key, next.clone(), cx)),
                    )
                    .child(
                        div()
                            .size(ui::px(14.0))
                            .m(ui::px(3.0))
                            .rounded_full()
                            .when(enabled, |dot| dot.ml(ui::px(19.0)))
                            .bg(if enabled {
                                cx.theme().accent
                            } else {
                                cx.theme().muted_foreground
                            }),
                    )
                    .into_any_element()
            }
            SettingsControl::Choice(options) => {
                let current_text = value_text(current);
                let pills = options.iter().map(|option| {
                    let is_selected = current_text.as_deref() == Some(option.value);
                    let value = typed_value(def, option.value);
                    let label = option
                        .label
                        .map(|message| language.text(message))
                        .unwrap_or(option.value);
                    let pill_key = option.value;
                    // 不受支持的材质档位不可选：不提供点击入口，不宣称静默生效。
                    let disabled = !crate::platform::windows_integration::choice_is_selectable(
                        key,
                        option.value,
                        &*self.windows,
                    );
                    let focus = Self::control_focus(window, cx, format!("choice-{key}-{pill_key}"));
                    let key_value = value.clone();
                    div()
                        .id(gpui::ElementId::Name(
                            format!("settings-choice-{key}-{pill_key}").into(),
                        ))
                        .track_focus(&focus)
                        .tab_stop(!disabled)
                        .focus_visible(|_| {
                            super::sidebar::side_button_focus_style(cx.theme().accent)
                        })
                        .px_2()
                        .h(ui::px(22.0))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .border_1()
                        .text_xs()
                        .border_color(if is_selected {
                            cx.theme().accent
                        } else {
                            cx.theme().border
                        })
                        .text_color(if is_selected {
                            cx.theme().foreground
                        } else {
                            cx.theme().muted_foreground
                        })
                        .debug_selector(move || format!("settings-choice-{key}-{pill_key}"))
                        .when(disabled, |pill| pill.opacity(0.4))
                        .when(!disabled, |pill| {
                            pill.cursor_pointer()
                                .on_key_down(cx.listener(
                                    move |view, event: &KeyDownEvent, _, cx| {
                                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                                        {
                                            view.commit_field(key, key_value.clone(), cx);
                                        }
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, _, _, cx| {
                                        view.commit_field(key, value.clone(), cx)
                                    }),
                                )
                        })
                        .child(label)
                });
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(pills)
                    .into_any_element()
            }
            SettingsControl::Stepper { min, max, step } => {
                let (min, max, step) = (*min, *max, *step);
                let current_number = current.and_then(value_number);
                let display = current_number
                    .map(format_number)
                    .unwrap_or_else(|| "—".to_owned());
                let step_value = move |direction: f64| {
                    let base = current_number.unwrap_or(min);
                    let next = (base + direction * step).clamp(min, max);
                    let snapped = min + ((next - min) / step).round() * step;
                    Value::Number(if (snapped - snapped.round()).abs() < 1e-9 {
                        snapped.round()
                    } else {
                        snapped
                    })
                };
                let down = step_value(-1.0);
                let up = step_value(1.0);
                let focus = Self::control_focus(window, cx, format!("step-{key}"));
                let focus_for_mouse = focus.clone();
                let up_key = up.clone();
                let down_key = down.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(gpui::ElementId::Name(
                                format!("settings-step-down-{key}").into(),
                            ))
                            .px_2()
                            .h(ui::px(22.0))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .cursor_pointer()
                            .debug_selector(move || format!("settings-field-{key}-down"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, _, cx| {
                                    view.commit_field(key, down.clone(), cx)
                                }),
                            )
                            .child("−"),
                    )
                    .child(
                        div()
                            .id(gpui::ElementId::Name(
                                format!("settings-step-value-{key}").into(),
                            ))
                            .track_focus(&focus)
                            .tab_stop(true)
                            .focus_visible(|_| {
                                super::sidebar::side_button_focus_style(cx.theme().accent)
                            })
                            .debug_selector(move || format!("settings-field-{key}-stepper"))
                            .min_w(ui::px(44.0))
                            .text_center()
                            .text_sm()
                            .text_color(cx.theme().foreground)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_, _, window, cx| {
                                    focus_for_mouse.focus(window, cx);
                                }),
                            )
                            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                                match event.keystroke.key.as_str() {
                                    "up" | "right" => {
                                        view.commit_field(key, up_key.clone(), cx);
                                    }
                                    "down" | "left" => {
                                        view.commit_field(key, down_key.clone(), cx);
                                    }
                                    _ => {}
                                }
                            }))
                            .child(display),
                    )
                    .child(
                        div()
                            .id(gpui::ElementId::Name(
                                format!("settings-step-up-{key}").into(),
                            ))
                            .px_2()
                            .h(ui::px(22.0))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .cursor_pointer()
                            .debug_selector(move || format!("settings-field-{key}-up"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _, _, cx| {
                                    view.commit_field(key, up.clone(), cx)
                                }),
                            )
                            .child("+"),
                    )
                    .into_any_element()
            }
            SettingsControl::Text | SettingsControl::Color => {
                let input = self.inputs.get(key).expect("文本字段的输入实体必须已创建");
                let field = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w(relative(0.5))
                    .max_w(ui::px(220.0))
                    .min_w(ui::px(120.0))
                    .debug_selector(move || format!("settings-field-{key}-input"))
                    .child(Input::new(input));
                if key == "background_image" {
                    // 选择与清除共用字段行；文本输入保留为直接路径入口。
                    let pick_root = self.root.clone();
                    let pick = field_action(
                        window,
                        cx,
                        "settings-wallpaper-picker",
                        language
                            .text(crate::i18n::Message::SettingsAppearanceWallpaperPickPrompt)
                            .to_owned()
                            .into(),
                        move |_view, window, cx| {
                            if let Some(root) = pick_root.upgrade() {
                                root.update(cx, |root, cx| root.pick_wallpaper_image(window, cx));
                            }
                        },
                    );
                    let clear = field_action(
                        window,
                        cx,
                        "settings-wallpaper-clear",
                        language
                            .text(crate::i18n::Message::SettingsAppearanceWallpaperClear)
                            .to_owned()
                            .into(),
                        |view, _, cx| view.clear_wallpaper(cx),
                    );
                    field
                        .child(div().flex().flex_row().gap_2().child(pick).child(clear))
                        .into_any_element()
                } else {
                    field.into_any_element()
                }
            }
        };
        let invalid = self.invalid_fields.contains_key(key);
        // Windows 实际状态说明：设置值只表达意图，外部改动必须显形。
        let note =
            crate::platform::windows_integration::settings_note(key, current, &*self.windows);
        div()
            .py_1()
            .flex()
            .justify_between()
            .items_start()
            .gap_4()
            .debug_selector(move || format!("settings-field-{key}"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().foreground)
                            .child(language.text(field.label)),
                    )
                    .when_some(field.description, |element, description| {
                        let text = if key == "ui_scale" {
                            ui_scale_description(language, &current_keybinds(cx))
                        } else {
                            language.text(description).to_owned()
                        };
                        element.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(text),
                        )
                    })
                    .when(matches!(key, "font_size" | "editor_font_size"), |element| {
                        match effective_font_size_text(
                            language,
                            current.and_then(value_number),
                            ui::ui_scale(),
                        ) {
                            Some(text) => element.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .debug_selector(move || {
                                        format!("settings-field-{key}-effective")
                                    })
                                    .child(text),
                            ),
                            None => element,
                        }
                    })
                    .when(invalid, |element| {
                        element.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .debug_selector(move || format!("settings-field-{key}-invalid"))
                                .child(
                                    language.text(crate::i18n::Message::SettingsStatusInvalidValue),
                                ),
                        )
                    })
                    .when_some(note, |element, note| {
                        let (message, path) = integration_note_message(&note);
                        let text = match path {
                            Some(path) => language.format(message, &[("path", &path)]),
                            None => language.text(message).to_owned(),
                        };
                        element.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .debug_selector(move || format!("settings-field-{key}-actual"))
                                .child(text),
                        )
                    }),
            )
            .child(control)
            .into_any_element()
    }
}

/// 当前字段值的文本形态；数值去掉多余的 `.0`。
fn value_text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(format_number(*number)),
        Some(Value::Bool(flag)) => Some(flag.to_string()),
        Some(Value::Null) | None => None,
        Some(Value::Array(_)) | Some(Value::Object(_)) => None,
    }
}

fn text_field_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn value_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

/// 字号字段的有效值提示：基准 × 界面缩放；无基准值时不展示。
pub(super) fn effective_font_size_text(
    language: crate::i18n::UiLanguage,
    base: Option<f64>,
    scale: f32,
) -> Option<String> {
    let base = base?;
    let size = format_number(base * f64::from(scale));
    Some(language.format(
        crate::i18n::Message::SettingsAppearanceEffectiveFontSize,
        &[("size", &size)],
    ))
}

fn format_number(number: f64) -> String {
    if (number - number.round()).abs() < 1e-9 {
        format!("{}", number.round() as i64)
    } else {
        let mut text = format!("{number:.2}");
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
        text
    }
}

enum SettingsViewEvent {
    Close,
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

impl SettingsView {
    /// 设置页可见状态：加载降级、单字段回退与写盘失败都必须显式提示。
    fn status_messages(&self, cx: &App) -> Vec<crate::settings_state::SettingsStatusLine> {
        use crate::settings_state::{SettingsStatusLine, StatusTone};

        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let mut messages = Vec::new();
        let Some(root) = self.root.upgrade() else {
            return messages;
        };
        let root = root.read(cx);
        let mut danger = |text: String| {
            messages.push(SettingsStatusLine {
                text,
                tone: StatusTone::Danger,
            })
        };
        match root.settings_load_warning {
            Some(crate::settings_state::SettingsLoadWarning::Corrupted) => {
                danger(
                    language
                        .text(crate::i18n::Message::SettingsStatusCorrupted)
                        .to_owned(),
                );
            }
            Some(crate::settings_state::SettingsLoadWarning::UnsupportedVersion(version)) => {
                let version = version.to_string();
                danger(language.format(
                    crate::i18n::Message::SettingsStatusUnsupportedVersion,
                    &[("version", &version)],
                ));
            }
            Some(crate::settings_state::SettingsLoadWarning::ReadFailed) => {
                danger(
                    language
                        .text(crate::i18n::Message::SettingsStatusReadFailed)
                        .to_owned(),
                );
            }
            None => {}
        }
        let registry = SettingsRegistry::new();
        let invalid = registry
            .fields()
            .iter()
            .filter(|definition| {
                matches!(
                    registry
                        .recover(root.settings.values(), definition.key)
                        .map(|recovery| recovery.status),
                    Some(slterm_settings::keys::SettingRecoveryStatus::Invalid)
                )
            })
            .count();
        if invalid > 0 {
            let count = invalid.to_string();
            danger(language.format(
                crate::i18n::Message::SettingsStatusInvalidFields,
                &[("count", &count)],
            ));
        }
        if let Some(level) = crate::settings_state::save_status_level(
            root.settings.persist_failed(),
            root.settings.is_saving(),
            root.settings.pending_len(),
            root.settings.has_saved(),
        ) {
            use crate::settings_state::SaveStatusLevel;
            let (message, tone) = match level {
                SaveStatusLevel::Failed => (
                    crate::i18n::Message::SettingsStatusSaveFailed,
                    StatusTone::Danger,
                ),
                SaveStatusLevel::Saving => {
                    (crate::i18n::Message::SettingsStatusSaving, StatusTone::Info)
                }
                SaveStatusLevel::Saved => (
                    crate::i18n::Message::SettingsStatusSaved,
                    StatusTone::Success,
                ),
            };
            messages.push(SettingsStatusLine {
                text: language.text(message).to_owned(),
                tone,
            });
        }
        messages
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let revision = self
            .root
            .upgrade()
            .map(|root| root.read(cx).settings_revision);
        if self.force_input_sync || revision.is_some_and(|rev| rev != self.synced_settings_revision)
        {
            self.sync_inputs_from_runtime(window, cx);
        }
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let status_messages = self.status_messages(cx);
        let status_has_danger = status_messages
            .iter()
            .any(|line| line.tone == crate::settings_state::StatusTone::Danger);
        let retry_read = self.root.upgrade().is_some_and(|root| {
            root.read(cx).settings_load_warning
                == Some(crate::settings_state::SettingsLoadWarning::ReadFailed)
        });
        let retry_save = self
            .root
            .upgrade()
            .is_some_and(|root| root.read(cx).settings.persist_failed());
        let reset_file = self.root.upgrade().is_some_and(|root| {
            matches!(
                root.read(cx).settings_load_warning,
                Some(crate::settings_state::SettingsLoadWarning::UnsupportedVersion(_))
            )
        });
        let selected = self.selected_page;
        let filtered = crate::settings_state::filter_settings_pages(&self.nav_query, language);
        let import_focus = Self::control_focus(window, cx, "import");
        let export_focus = Self::control_focus(window, cx, "export");
        let restore_focus = Self::control_focus(window, cx, "restore-all");
        let back_focus = Self::control_focus(window, cx, "back");
        let nav_focus: Vec<(SettingsPageId, FocusHandle)> = SettingsPageId::ALL
            .iter()
            .map(|page| {
                (
                    *page,
                    Self::control_focus(window, cx, format!("nav-{}", page.slug())),
                )
            })
            .collect();
        let page_row = |page: SettingsPageId| {
            let is_selected = page == selected;
            let slug = page.slug();
            let focus = nav_focus
                .iter()
                .find(|(candidate, _)| *candidate == page)
                .map(|(_, focus)| focus.clone())
                .expect("设置页焦点句柄必须已建立");
            div()
                .id(gpui::ElementId::Name(
                    format!("settings-page-{slug}").into(),
                ))
                .track_focus(&focus)
                .tab_stop(true)
                .focus_visible(|_| super::sidebar::side_button_focus_style(cx.theme().accent))
                .h(ui::px(24.0))
                .pl(ui::px(20.0))
                .pr_2()
                .flex()
                .items_center()
                .min_w_0()
                .cursor_pointer()
                .text_sm()
                .when(is_selected, |element| {
                    element.text_color(cx.theme().foreground)
                })
                .when(!is_selected, |element| {
                    element.text_color(cx.theme().muted_foreground)
                })
                .debug_selector(move || format!("settings-page-{slug}"))
                .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        view.select_page(page, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, _, cx| view.select_page(page, cx)),
                )
                .child(super::sidebar_ui::truncated_label(
                    format!("settings-page-label-{slug}"),
                    language.text(page.message()).to_owned(),
                    Some(language.text(page.message()).to_owned()),
                ))
        };
        let group_pages = |group: crate::settings_state::SettingsPageGroup| {
            filtered
                .iter()
                .copied()
                .filter(|page| page.group() == group)
                .collect::<Vec<_>>()
        };
        let global_pages = group_pages(crate::settings_state::SettingsPageGroup::Global);
        let agent_pages = group_pages(crate::settings_state::SettingsPageGroup::Agent);
        let mut page_list = div()
            .id("settings-nav-pages")
            .flex()
            .flex_col()
            .gap_1()
            .debug_selector(|| "settings-nav-pages".to_owned());
        for (group, title, collapsed, pages, selector) in [
            (
                crate::settings_state::SettingsPageGroup::Global,
                crate::i18n::Message::SettingsSidebarGroupGlobal,
                self.global_group_collapsed,
                global_pages,
                "settings-nav-group-global",
            ),
            (
                crate::settings_state::SettingsPageGroup::Agent,
                crate::i18n::Message::SettingsSidebarGroupAgents,
                self.agent_group_collapsed,
                agent_pages,
                "settings-nav-group-agent",
            ),
        ] {
            if pages.is_empty() {
                continue;
            }
            let state_selector = format!(
                "{selector}-{}",
                if collapsed { "collapsed" } else { "expanded" }
            );
            page_list = page_list.child(
                div()
                    .id(selector)
                    .debug_selector(move || selector.to_owned())
                    .pt_1()
                    .px_2()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .cursor_pointer()
                    .text_color(cx.theme().muted_foreground)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            match group {
                                crate::settings_state::SettingsPageGroup::Global => {
                                    view.global_group_collapsed = !view.global_group_collapsed;
                                }
                                crate::settings_state::SettingsPageGroup::Agent => {
                                    view.agent_group_collapsed = !view.agent_group_collapsed;
                                }
                            }
                            view.persist_nav_state();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .debug_selector(move || state_selector.clone())
                            .child(format!(
                                "{} {}",
                                if collapsed { "▸" } else { "▾" },
                                language.text(title)
                            )),
                    ),
            );
            if !collapsed {
                for page in pages {
                    page_list = page_list.child(page_row(page));
                }
            }
        }
        div()
            .size_full()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .key_context("SettingsPanel")
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if !view.nav_query.is_empty() {
                    view.nav_query.clear();
                    let filter = view.nav_filter.clone();
                    filter.update(cx, |state, cx| state.set_value("", window, cx));
                    cx.notify();
                } else if view.overlay {
                    Self::request_close(cx);
                }
            }))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_color(cx.theme().foreground)
                            .child(language.text(crate::i18n::Message::SettingsTitle)),
                    )
                    .when(self.overlay, |element| {
                        element.child(
                            div()
                                .id("settings-back")
                                .debug_selector(|| "settings-back".to_owned())
                                .track_focus(&back_focus)
                                .tab_stop(true)
                                .focus_visible(|_| {
                                    super::sidebar::side_button_focus_style(cx.theme().accent)
                                })
                                .text_color(cx.theme().accent)
                                .cursor_pointer()
                                .on_key_down(cx.listener(|_view, event: &KeyDownEvent, _, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        Self::request_close(cx);
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|_view, _event, _window, cx| {
                                        Self::request_close(cx)
                                    }),
                                )
                                .child(language.text(crate::i18n::Message::SettingsNavBack)),
                        )
                    }),
            )
            .when(!status_messages.is_empty(), |element| {
                element.child(
                    div()
                        .debug_selector(|| "settings-status".to_owned())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(if status_has_danger {
                            cx.theme().danger.opacity(0.4)
                        } else {
                            cx.theme().border
                        })
                        .children(status_messages.into_iter().map(|line| {
                            let color = match line.tone {
                                crate::settings_state::StatusTone::Danger => cx.theme().danger,
                                crate::settings_state::StatusTone::Success => cx.theme().success,
                                crate::settings_state::StatusTone::Info => {
                                    cx.theme().muted_foreground
                                }
                            };
                            div().text_xs().text_color(color).child(line.text)
                        }))
                        .when(retry_read, |element| {
                            element.child(
                                div()
                                    .debug_selector(|| "settings-retry-load".to_owned())
                                    .text_xs()
                                    .text_color(cx.theme().accent)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|view, _, _, cx| {
                                            if let Some(root) = view.root.upgrade() {
                                                root.update(cx, |root, cx| {
                                                    root.retry_settings_load(cx)
                                                });
                                            }
                                        }),
                                    )
                                    .child(language.text(crate::i18n::Message::PagedRetry)),
                            )
                        })
                        .when(retry_save, |element| {
                            element.child(
                                div()
                                    .debug_selector(|| "settings-retry-save".to_owned())
                                    .text_xs()
                                    .text_color(cx.theme().accent)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|view, _, _, cx| {
                                            if let Some(root) = view.root.upgrade() {
                                                root.update(cx, |root, cx| {
                                                    root.retry_settings_save(cx)
                                                });
                                            }
                                        }),
                                    )
                                    .child(language.text(crate::i18n::Message::PagedRetry)),
                            )
                        })
                        .when(reset_file, |element| {
                            element.child(
                                div()
                                    .debug_selector(|| "settings-reset-file".to_owned())
                                    .text_xs()
                                    .text_color(cx.theme().accent)
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|view, _, _, cx| {
                                            if let Some(root) = view.root.upgrade() {
                                                root.update(cx, |root, cx| {
                                                    root.reset_settings_file(cx)
                                                });
                                            }
                                        }),
                                    )
                                    .child(
                                        language
                                            .text(crate::i18n::Message::SettingsStatusResetFile),
                                    ),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_grow(1.0)
                    .min_h_0()
                    .child(
                        div()
                            .w(ui::px(180.0))
                            .max_w(relative(0.35))
                            .min_w(ui::px(96.0))
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(cx.theme().border)
                            .py_1()
                            .child(
                                div()
                                    .id("settings-nav-filter")
                                    .debug_selector(|| "settings-nav-filter".to_owned())
                                    .px_2()
                                    .py_1()
                                    .child(Input::new(&self.nav_filter)),
                            )
                            .child(page_list)
                            .child(div().flex_grow(1.0))
                            .child(
                                div()
                                    .id("settings-import")
                                    .debug_selector(|| "settings-import".to_owned())
                                    .track_focus(&import_focus)
                                    .tab_stop(true)
                                    .focus_visible(|_| {
                                        super::sidebar::side_button_focus_style(cx.theme().accent)
                                    })
                                    .on_key_down(cx.listener(
                                        |view, event: &KeyDownEvent, window, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                let root = view.root.clone();
                                                let _ = root.update(cx, |root, cx| {
                                                    root.start_import_settings(window, cx);
                                                });
                                            }
                                        },
                                    ))
                                    .mx_2()
                                    .mb_1()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(cx.theme().muted_foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|view, _, window, cx| {
                                            let root = view.root.clone();
                                            let _ = root.update(cx, |root, cx| {
                                                root.start_import_settings(window, cx);
                                            });
                                        }),
                                    )
                                    .child(
                                        cx.global::<crate::app_shell::config::Settings>()
                                            .language
                                            .text(crate::i18n::Message::SettingsImport),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-export")
                                    .debug_selector(|| "settings-export".to_owned())
                                    .track_focus(&export_focus)
                                    .tab_stop(true)
                                    .focus_visible(|_| {
                                        super::sidebar::side_button_focus_style(cx.theme().accent)
                                    })
                                    .on_key_down(cx.listener(
                                        |view, event: &KeyDownEvent, window, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                let root = view.root.clone();
                                                let _ = root.update(cx, |root, cx| {
                                                    root.start_export_settings(window, cx);
                                                });
                                            }
                                        },
                                    ))
                                    .mx_2()
                                    .mb_1()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(cx.theme().muted_foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|view, _, window, cx| {
                                            let root = view.root.clone();
                                            let _ = root.update(cx, |root, cx| {
                                                root.start_export_settings(window, cx);
                                            });
                                        }),
                                    )
                                    .child(
                                        cx.global::<crate::app_shell::config::Settings>()
                                            .language
                                            .text(crate::i18n::Message::SettingsExport),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-restore-all")
                                    .debug_selector(|| "settings-restore-all".to_owned())
                                    .track_focus(&restore_focus)
                                    .tab_stop(true)
                                    .focus_visible(|_| {
                                        super::sidebar::side_button_focus_style(cx.theme().accent)
                                    })
                                    .on_key_down(cx.listener(
                                        |view, event: &KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                let root = view.root.clone();
                                                let _ = root.update(cx, |root, cx| {
                                                    root.restore_all_settings_defaults(cx);
                                                });
                                            }
                                        },
                                    ))
                                    .mx_2()
                                    .mb_1()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(cx.theme().muted_foreground)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_view, _, _, cx| {
                                            let root = _view.root.clone();
                                            let _ = root.update(cx, |root, cx| {
                                                root.restore_all_settings_defaults(cx);
                                            });
                                        }),
                                    )
                                    .child(
                                        cx.global::<crate::app_shell::config::Settings>()
                                            .language
                                            .text(crate::i18n::Message::SettingsRestoreAll),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-page-scroll")
                            .flex()
                            .flex_col()
                            .flex_grow(1.0)
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .overflow_x_scroll()
                            .p_4()
                            .debug_selector(|| "settings-page-content".to_owned())
                            .child(self.render_page(window, cx)),
                    ),
            )
    }
}

pub(super) struct SettingsOverlayHost {
    pub(super) view: Entity<SettingsView>,
    registration: FocusRegistration,
    return_focus: FocusToken,
    _close: Subscription,
}

/// 字段行内动作：鼠标与键盘 Enter/Space 共用同一激活闭包，焦点身份按 id 持久化。
fn field_action(
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
    id: &'static str,
    label: SharedString,
    activate: impl Fn(&mut SettingsView, &mut Window, &mut Context<'_, SettingsView>) + Clone + 'static,
) -> AnyElement {
    let focus = SettingsView::control_focus(window, cx, format!("action-{id}"));
    let activate_key = activate.clone();
    div()
        .id(gpui::ElementId::Name(id.into()))
        .track_focus(&focus)
        .tab_stop(true)
        .focus_visible(|_| super::sidebar::side_button_focus_style(cx.theme().accent))
        .debug_selector(move || id.to_owned())
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .cursor_pointer()
        .text_color(cx.theme().muted_foreground)
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                activate_key(view, window, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| activate(view, window, cx)),
        )
        .child(label)
        .into_any_element()
}

/// Windows 实际状态说明 → typed 文案；只有「指向其他程序」携带路径参数。
fn integration_note_message(
    note: &crate::platform::windows_integration::IntegrationNote,
) -> (crate::i18n::Message, Option<String>) {
    use crate::i18n::Message;
    use crate::platform::windows_integration::IntegrationNote;
    match note {
        IntegrationNote::LoginStartMissing => (Message::SettingsAdvancedLoginStartMissing, None),
        IntegrationNote::LoginStartOtherTarget(target) => (
            Message::SettingsAdvancedLoginStartOtherTarget,
            Some(target.to_string_lossy().into_owned()),
        ),
        IntegrationNote::LoginStartUnreadable => {
            (Message::SettingsAdvancedLoginStartUnreadable, None)
        }
        IntegrationNote::LoginStartEnabledButOff => {
            (Message::SettingsAdvancedLoginStartEnabledButOff, None)
        }
        IntegrationNote::TrayUnavailable => (Message::SettingsAdvancedTrayUnavailable, None),
        IntegrationNote::BlurFallback => (Message::SettingsAppearanceBlurFallback, None),
        IntegrationNote::BlurUnsupported => (Message::SettingsAppearanceBlurUnsupported, None),
    }
}
