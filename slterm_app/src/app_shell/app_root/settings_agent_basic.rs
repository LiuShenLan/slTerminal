//! Agent 基础配置页渲染与编辑入口：按 ready 门禁展示原因并统一走 AppRoot 提交。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use slterm_settings::{AgentCliConfig, AgentDisplayMode, AgentFilesConfig};

use crate::ai_agents::AgentKind;
use crate::i18n::Message;

use super::settings_agents::agent_files_error_message;
use super::settings_overlay::SettingsView;
use super::settings_overlay::widgets;

/// 新增/移除名称条目的目标列表。
#[derive(Clone, Copy)]
enum AgentNameList {
    CustomNames,
    Aliases,
    RuntimeNames,
}

/// 新增名称条目的校验规则与封闭错误文案。
struct AgentNameEntrySpec {
    list: AgentNameList,
    validate_single: fn(&str) -> bool,
    validate_list: fn(&[String]) -> bool,
    invalid_message: Message,
    duplicate_message: Message,
}

impl AgentNameEntrySpec {
    fn name(list: AgentNameList) -> Self {
        Self {
            list,
            validate_single: |name| slterm_settings::validate_agent_name(name).is_ok(),
            validate_list: |names| slterm_settings::validate_agent_name_list(names).is_ok(),
            invalid_message: Message::SettingsAgentFilesInvalidName,
            duplicate_message: Message::SettingsAgentFilesDuplicateName,
        }
    }

    fn alias() -> Self {
        Self {
            list: AgentNameList::Aliases,
            validate_single: |alias| slterm_settings::validate_agent_alias(alias).is_ok(),
            validate_list: |aliases| slterm_settings::validate_agent_alias_list(aliases).is_ok(),
            invalid_message: Message::SettingsAgentFilesInvalidAlias,
            duplicate_message: Message::SettingsAgentFilesDuplicateAlias,
        }
    }
}

fn name_editor_section(
    hint: impl IntoElement,
    input: Option<AnyElement>,
    add: impl IntoElement,
    chips: impl IntoElement,
) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(hint)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(input)
                .child(add),
        )
        .child(chips)
}

pub(super) fn render_agent_basic_config(
    view: &mut SettingsView,
    window: &mut Window,
    cx: &mut Context<'_, SettingsView>,
) -> AnyElement {
    view.ensure_agent_basic_inputs(window, cx);
    let language = cx.global::<crate::app_shell::config::Settings>().language;
    let selected = view.agent_cli_slug();
    let kind = AgentKind::ALL
        .into_iter()
        .find(|kind| kind.slug() == selected)
        .unwrap_or(AgentKind::Claude);
    let root_handle = view.root.upgrade();
    let (config, error, block_reason) = root_handle
        .as_ref()
        .map(|root| {
            let root = root.read(cx);
            (
                root.agent_files_config.clone(),
                root.agent_files_config_error(),
                root.agent_files_config_block_reason(),
            )
        })
        .unwrap_or((AgentFilesConfig::default(), None, None));
    let ready = block_reason.is_none();
    let cli_config = config.cli(kind.slug()).cloned().unwrap_or_default();
    let builtin_root = kind.builtin_root_id();
    let runtime_names = config.runtime_names(builtin_root).to_vec();

    let cli_pills = AgentKind::ALL.into_iter().map(|kind| {
        let slug = kind.slug();
        widgets::pill_button(
            cx,
            format!("settings-agent-cli-{slug}"),
            kind.display_name(),
            slug == selected,
            true,
            widgets::PillDisabled::DimText,
            move |view, window, cx| view.select_agent_cli(slug, window, cx),
        )
    });

    let mode_pill = |mode: AgentDisplayMode, label: Message, id: &'static str| {
        widgets::pill_button(
            cx,
            format!("settings-agent-display-{id}"),
            language.text(label),
            cli_config.display_mode == mode,
            ready,
            widgets::PillDisabled::DimWhole,
            move |view, _window, cx| view.agent_set_display_mode(mode, cx),
        )
    };

    let runtime_toggle = {
        let enabled = cli_config.show_runtime_files;
        let custom_mode = cli_config.display_mode == AgentDisplayMode::Custom;
        let clickable = !custom_mode && ready;
        div()
            .id("settings-agent-show-runtime")
            .debug_selector(|| "settings-agent-show-runtime".to_owned())
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .when(custom_mode || !ready, |element| element.opacity(0.5))
            .child(if enabled { "✓" } else { "–" })
            .child(language.text(Message::SettingsAgentFilesShowRuntimeFiles))
            // 自定义模式忽略运行时开关，但保留其值；禁用点击避免误以为生效。
            .when(clickable, |element| {
                element.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.agent_toggle_show_runtime_files(cx);
                    }),
                )
            })
    };

    let custom_input = view
        .agent_custom_input
        .as_ref()
        .map(|input| Input::new(input).into_any_element());
    let alias_input = view
        .agent_alias_input
        .as_ref()
        .map(|input| Input::new(input).into_any_element());
    let runtime_input = view
        .agent_runtime_input
        .as_ref()
        .map(|input| Input::new(input).into_any_element());

    let mut name_chips = div().flex().flex_wrap().gap_1();
    for (index, name) in cli_config.custom_names.iter().enumerate() {
        let action_name = name.clone();
        name_chips = name_chips.child(widgets::removable_chip(
            cx,
            format!("settings-agent-custom-chip-{index}"),
            format!("settings-agent-custom-chip-{index}-remove"),
            name.clone(),
            ready,
            move |view, window, cx| view.agent_remove_custom_name(action_name.clone(), window, cx),
        ));
    }
    if cli_config.custom_names.is_empty() {
        name_chips = name_chips.child(widgets::muted_xs(
            cx,
            language.text(Message::SettingsAgentFilesEmpty),
        ));
    }
    let mut alias_chips = div().flex().flex_wrap().gap_1();
    for (index, alias) in cli_config.aliases.iter().enumerate() {
        let action_alias = alias.clone();
        alias_chips = alias_chips.child(widgets::removable_chip(
            cx,
            format!("settings-agent-alias-chip-{index}"),
            format!("settings-agent-alias-chip-{index}-remove"),
            alias.clone(),
            ready,
            move |view, window, cx| view.agent_remove_alias(action_alias.clone(), window, cx),
        ));
    }
    if cli_config.aliases.is_empty() {
        alias_chips = alias_chips.child(widgets::muted_xs(
            cx,
            language.text(Message::SettingsAgentFilesEmpty),
        ));
    }
    let mut runtime_chips = div().flex().flex_wrap().gap_1();
    for (index, name) in runtime_names.iter().enumerate() {
        let action_name = name.clone();
        runtime_chips = runtime_chips.child(widgets::removable_chip(
            cx,
            format!("settings-agent-runtime-chip-{index}"),
            format!("settings-agent-runtime-chip-{index}-remove"),
            name.clone(),
            ready,
            move |view, window, cx| view.agent_remove_runtime_name(action_name.clone(), window, cx),
        ));
    }
    if runtime_names.is_empty() {
        runtime_chips = runtime_chips.child(widgets::muted_xs(
            cx,
            language.text(Message::SettingsAgentFilesEmpty),
        ));
    }

    let add_button =
        |id: &'static str,
         label: Message,
         action: fn(&mut SettingsView, &mut Window, &mut Context<'_, SettingsView>)| {
            let element = widgets::framed_trigger(
                id,
                language.text(label),
                cx.theme().border,
                if ready {
                    cx.theme().accent
                } else {
                    cx.theme().muted_foreground
                },
            )
            .px_2()
            .h(ui::px(22.0))
            .text_xs();
            if ready {
                element.cursor_pointer().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _, window, cx| action(view, window, cx)),
                )
            } else {
                element
            }
        };

    let error_block = view.agent_basic_error.map(|message| {
        widgets::danger_xs(cx, language.text(message))
            .debug_selector(|| "settings-agent-basic-error".to_owned())
    });
    let persisted_error = error.map(|error| {
        widgets::danger_xs(cx, language.text(agent_files_error_message(error)))
            .debug_selector(|| "settings-agent-files-error".to_owned())
    });
    let load_failed = error == Some(super::settings_agents::AgentFilesConfigError::Read);
    let saving_block = block_reason.map(|reason| {
        let block = widgets::danger_xs(cx, language.text(reason))
            .debug_selector(|| "settings-agent-files-saving".to_owned());
        if load_failed {
            block.child(
                widgets::action_trigger(
                    cx,
                    "settings-agent-files-retry",
                    language.text(Message::SettingsAgentFilesRetry),
                    |view, _window, cx| view.agent_retry_files_load(cx),
                )
                .text_xs()
                .text_color(cx.theme().accent)
                .into_any_element(),
            )
        } else {
            block
        }
    });

    let custom_section = name_editor_section(
        widgets::muted_xs(
            cx,
            language.text(Message::SettingsAgentFilesCustomNamesHint),
        ),
        custom_input,
        add_button(
            "settings-agent-custom-add",
            Message::SettingsAgentFilesAdd,
            SettingsView::agent_add_custom_name,
        ),
        name_chips,
    );
    let alias_section = name_editor_section(
        widgets::muted_xs(cx, language.text(Message::SettingsAgentFilesAliasesHint)),
        alias_input,
        add_button(
            "settings-agent-alias-add",
            Message::SettingsAgentFilesAdd,
            SettingsView::agent_add_alias,
        ),
        alias_chips,
    );
    let reset_label = language.text(Message::SettingsAgentFilesResetRuntime);
    let runtime_reset = if ready {
        widgets::action_trigger(
            cx,
            "settings-agent-runtime-reset",
            reset_label,
            |view, _window, cx| view.agent_reset_builtin_runtime(cx),
        )
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .into_any_element()
    } else {
        widgets::muted_xs(cx, reset_label)
            .id("settings-agent-runtime-reset")
            .debug_selector(|| "settings-agent-runtime-reset".to_owned())
            .into_any_element()
    };
    let runtime_section = name_editor_section(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(widgets::muted_xs(
                cx,
                language.text(Message::SettingsAgentFilesRuntimeHint),
            ))
            .child(runtime_reset),
        runtime_input,
        add_button(
            "settings-agent-runtime-add",
            Message::SettingsAgentFilesAdd,
            SettingsView::agent_add_runtime_name,
        ),
        runtime_chips,
    );

    div()
        .flex()
        .flex_col()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            widgets::sm_text(language.text(Message::SettingsAgentFilesTitle))
                .text_color(cx.theme().foreground),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .debug_selector(|| "settings-agent-cli-list".to_owned())
                .children(cli_pills),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(widgets::muted_xs(
                    cx,
                    language.text(Message::SettingsAgentFilesDisplayMode),
                ))
                .child(mode_pill(
                    AgentDisplayMode::All,
                    Message::SettingsAgentFilesModeAll,
                    "all",
                ))
                .child(mode_pill(
                    AgentDisplayMode::Custom,
                    Message::SettingsAgentFilesModeCustom,
                    "custom",
                ))
                .child(runtime_toggle),
        )
        .child(custom_section)
        .child(alias_section)
        .child(runtime_section)
        .children(error_block)
        .children(persisted_error)
        .children(saving_block)
        .into_any_element()
}

impl SettingsView {
    /// 当前 Agent 基础页 CLI；未选择时回退 catalog 首个已注册项。
    pub(super) fn agent_cli_slug(&self) -> &'static str {
        self.agent_cli
            .filter(|slug| AgentKind::ALL.iter().any(|kind| kind.slug() == *slug))
            .unwrap_or_else(|| AgentKind::ALL[0].slug())
    }

    pub(super) fn select_agent_cli(
        &mut self,
        slug: &'static str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent_cli == Some(slug) {
            return;
        }
        self.agent_cli = Some(slug);
        self.agent_basic_error = None;
        self.clear_agent_basic_inputs(window, cx);
        cx.notify();
    }

    fn clear_agent_basic_inputs(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        for input in [
            self.agent_custom_input.as_ref(),
            self.agent_alias_input.as_ref(),
            self.agent_runtime_input.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    /// 首次绘制时创建输入实体；占位文案随语言快照固定。
    pub(super) fn ensure_agent_basic_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent_custom_input.is_some()
            && self.agent_alias_input.is_some()
            && self.agent_runtime_input.is_some()
        {
            return;
        }
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let name_placeholder = language.text(Message::SettingsAgentFilesNamePlaceholder);
        let alias_placeholder = language.text(Message::SettingsAgentFilesAliasPlaceholder);
        if self.agent_custom_input.is_none() {
            self.agent_custom_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(name_placeholder)));
        }
        if self.agent_alias_input.is_none() {
            self.agent_alias_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(alias_placeholder)));
        }
        if self.agent_runtime_input.is_none() {
            self.agent_runtime_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(name_placeholder)));
        }
    }

    /// 读取失败后的显式重试：清空失败态并重新走唯一后台读取链。
    pub(super) fn agent_retry_files_load(&mut self, cx: &mut Context<'_, Self>) {
        let Some(root) = self.root.upgrade() else {
            return;
        };
        self.agent_basic_error = None;
        root.update(cx, |root, cx| {
            root.ensure_agent_files_config_loading(cx);
            cx.notify();
        });
    }

    /// 统一 ready 门禁：未就绪时显示与根相同的封闭原因并拒绝修改。
    fn reject_agent_files_edit(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let Some(root) = self.root.upgrade() else {
            return true;
        };
        let reason = root.read(cx).agent_files_config_block_reason();
        if let Some(reason) = reason {
            self.agent_basic_error = Some(reason);
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn agent_set_display_mode(
        &mut self,
        mode: AgentDisplayMode,
        cx: &mut Context<'_, Self>,
    ) {
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let Some((kind, config, mut cli)) = self.agent_files_config_handle(cx) else {
            return;
        };
        cli.display_mode = mode;
        self.agent_basic_error = None;
        self.commit_agent_cli_config(kind, config, cli, cx);
    }

    pub(super) fn agent_toggle_show_runtime_files(&mut self, cx: &mut Context<'_, Self>) {
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let Some((kind, config, mut cli)) = self.agent_files_config_handle(cx) else {
            return;
        };
        if cli.display_mode == AgentDisplayMode::Custom {
            return;
        }
        cli.show_runtime_files = !cli.show_runtime_files;
        self.agent_basic_error = None;
        self.commit_agent_cli_config(kind, config, cli, cx);
    }

    pub(super) fn agent_reset_builtin_runtime(&mut self, cx: &mut Context<'_, Self>) {
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let Some((kind, mut config, _)) = self.agent_files_config_handle(cx) else {
            return;
        };
        config.reset_runtime_names(kind.builtin_root_id());
        self.agent_basic_error = None;
        let Some(root) = self.root.upgrade() else {
            return;
        };
        root.update(cx, |root, cx| {
            root.commit_agent_files_config(config, cx);
        });
    }

    fn agent_files_config_handle(
        &self,
        cx: &mut Context<'_, Self>,
    ) -> Option<(AgentKind, AgentFilesConfig, AgentCliConfig)> {
        let root = self.root.upgrade()?;
        let kind = AgentKind::ALL
            .into_iter()
            .find(|kind| kind.slug() == self.agent_cli_slug())
            .unwrap_or(AgentKind::Claude);
        let config = root.read(cx).agent_files_config.clone();
        let cli = config.cli(kind.slug()).cloned().unwrap_or_default();
        Some((kind, config, cli))
    }

    fn commit_agent_cli_config(
        &mut self,
        kind: AgentKind,
        config: AgentFilesConfig,
        cli: AgentCliConfig,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let mut candidate = config;
        candidate.set_cli(kind.slug(), cli);
        root.update(cx, |root, cx| {
            root.commit_agent_files_config(candidate, cx);
        });
    }

    /// 名称列表新增目标：自定义名单、别名或当前 CLI 内置根的运行时清单。
    fn agent_add_name_entry(
        &mut self,
        input: Option<gpui::Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        spec: AgentNameEntrySpec,
    ) {
        let AgentNameEntrySpec {
            list,
            validate_single,
            validate_list,
            invalid_message,
            duplicate_message,
        } = spec;
        let Some(input) = input else {
            return;
        };
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let value = input.read(cx).value().trim().to_owned();
        if !validate_single(&value) {
            self.agent_basic_error = Some(invalid_message);
            cx.notify();
            return;
        }
        let Some((kind, config, mut cli)) = self.agent_files_config_handle(cx) else {
            return;
        };
        let existing = match list {
            AgentNameList::CustomNames => cli.custom_names.clone(),
            AgentNameList::Aliases => cli.aliases.clone(),
            AgentNameList::RuntimeNames => config.runtime_names(kind.builtin_root_id()).to_vec(),
        };
        let mut combined = existing;
        combined.push(value.clone());
        if !validate_list(&combined) {
            self.agent_basic_error = Some(duplicate_message);
            cx.notify();
            return;
        }
        self.agent_basic_error = None;
        input.update(cx, |state, cx| state.set_value("", window, cx));
        match list {
            AgentNameList::CustomNames => {
                cli.custom_names.push(value);
                self.commit_agent_cli_config(kind, config, cli, cx);
            }
            AgentNameList::Aliases => {
                cli.aliases.push(value);
                self.commit_agent_cli_config(kind, config, cli, cx);
            }
            AgentNameList::RuntimeNames => {
                let root_id = kind.builtin_root_id();
                let mut names = config.runtime_names(root_id).to_vec();
                names.push(value);
                let mut candidate = config;
                candidate.set_runtime_names(root_id, names);
                let Some(root) = self.root.upgrade() else {
                    return;
                };
                root.update(cx, |root, cx| {
                    root.commit_agent_files_config(candidate, cx);
                });
            }
        }
    }

    fn agent_remove_name_entry(
        &mut self,
        name: String,
        list: AgentNameList,
        cx: &mut Context<'_, Self>,
    ) {
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let Some((kind, config, mut cli)) = self.agent_files_config_handle(cx) else {
            return;
        };
        match list {
            AgentNameList::CustomNames => {
                cli.custom_names.retain(|candidate| candidate != &name);
                self.commit_agent_cli_config(kind, config, cli, cx);
            }
            AgentNameList::Aliases => {
                cli.aliases.retain(|candidate| candidate != &name);
                self.commit_agent_cli_config(kind, config, cli, cx);
            }
            AgentNameList::RuntimeNames => {
                let root_id = kind.builtin_root_id();
                let mut names = config.runtime_names(root_id).to_vec();
                names.retain(|candidate| candidate != &name);
                let mut candidate = config;
                candidate.set_runtime_names(root_id, names);
                let Some(root) = self.root.upgrade() else {
                    return;
                };
                root.update(cx, |root, cx| {
                    root.commit_agent_files_config(candidate, cx);
                });
            }
        }
    }

    pub(super) fn agent_add_custom_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_add_name_entry(
            self.agent_custom_input.clone(),
            window,
            cx,
            AgentNameEntrySpec::name(AgentNameList::CustomNames),
        );
    }

    pub(super) fn agent_remove_custom_name(
        &mut self,
        name: String,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_remove_name_entry(name, AgentNameList::CustomNames, cx);
    }

    pub(super) fn agent_add_alias(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.agent_add_name_entry(
            self.agent_alias_input.clone(),
            window,
            cx,
            AgentNameEntrySpec::alias(),
        );
    }

    pub(super) fn agent_remove_alias(
        &mut self,
        alias: String,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_remove_name_entry(alias, AgentNameList::Aliases, cx);
    }

    pub(super) fn agent_add_runtime_name(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_add_name_entry(
            self.agent_runtime_input.clone(),
            window,
            cx,
            AgentNameEntrySpec::name(AgentNameList::RuntimeNames),
        );
    }

    pub(super) fn agent_remove_runtime_name(
        &mut self,
        name: String,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent_remove_name_entry(name, AgentNameList::RuntimeNames, cx);
    }

    /// 页级恢复默认：当前 CLI 展示配置与内置根运行时清单；自定义根不受影响。
    pub(super) fn reset_agent_basic_page(&mut self, cx: &mut Context<'_, Self>) {
        if self.reject_agent_files_edit(cx) {
            return;
        }
        let Some(root) = self.root.upgrade() else {
            return;
        };
        let kind = AgentKind::ALL
            .into_iter()
            .find(|kind| kind.slug() == self.agent_cli_slug())
            .unwrap_or(AgentKind::Claude);
        let slug = kind.slug();
        let builtin_root = kind.builtin_root_id();
        root.update(cx, |root, cx| {
            root.reset_agent_basic_page(slug, builtin_root, cx);
        });
    }
}
