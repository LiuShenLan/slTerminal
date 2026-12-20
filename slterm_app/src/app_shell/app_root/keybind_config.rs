//! 快捷键用户覆盖的唯一模型：默认目录 + 持久键位段的行为等价映射。
//!
//! 本模块只做纯值转换；GPUI 绑定应用与设置写盘由 AppRoot 负责。

use gpui::{
    App, DummyKeyboardMapper, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, Unbind,
    WeakEntity,
};
use slterm_settings::json::Value;
use slterm_settings::keys::{KEYBIND_SEGMENT, keybind_pairs_from_json, keybind_value};

use super::AppRoot;
use super::command_registry::{CommandId, CommandRegistry};
use super::settings_overlay::SettingsView;

/// 持久动作字符串的解除绑定前缀。
pub(crate) const UNBIND_PREFIX: &str = "unbind:";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InvalidKeybindReason {
    UnknownCommand,
    InvalidCombo,
    Reserved,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct InvalidKeybind {
    pub(crate) combo: String,
    pub(crate) action: String,
    pub(crate) reason: InvalidKeybindReason,
}

/// `keybind` 段的运行期视图；所有行保持原顺序，坏行不静默删除。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct KeybindConfig {
    rows: Vec<(String, String)>,
}

impl KeybindConfig {
    pub(crate) fn from_pairs(pairs: &[(String, String)]) -> Self {
        Self {
            rows: pairs.to_vec(),
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn pairs(&self) -> Vec<(String, String)> {
        self.rows.clone()
    }

    pub(crate) fn value(&self) -> Value {
        keybind_value(&self.rows)
    }

    fn unbind_slug(action: &str) -> Option<&str> {
        action.strip_prefix(UNBIND_PREFIX)
    }

    /// 按持久行序解析命令的有效绑定行（组合, 行优先级）。
    ///
    /// 解绑行清除此前绑定，其后再次绑定恢复有效；无任何合法用户行时返回 None，
    /// 由调用方回退目录默认。
    fn active_binding_rows(&self, id: CommandId) -> Option<Vec<(String, usize)>> {
        let mut customized = false;
        let mut bindings = Vec::new();
        for (index, (combo, action)) in self.rows.iter().enumerate() {
            if Self::unbind_slug(action) == Some(id.slug()) {
                customized = true;
                bindings.clear();
                continue;
            }
            if action == id.slug() && valid_combo(combo) && !self.reserved(id, combo) {
                customized = true;
                bindings.push((combo.to_ascii_lowercase(), index + 1));
            }
        }
        customized.then_some(bindings)
    }

    pub(crate) fn is_unbound(&self, id: CommandId) -> bool {
        self.active_binding_rows(id)
            .is_some_and(|bindings| bindings.is_empty())
    }

    /// 最终生效绑定及每个组合的持久行优先级；默认绑定优先级最低。
    pub(crate) fn effective_bindings(&self, id: CommandId) -> Vec<(String, usize)> {
        match self.active_binding_rows(id) {
            Some(bindings) => bindings,
            None => default_combos(id)
                .into_iter()
                .map(|combo| (combo, 0))
                .collect(),
        }
    }

    /// 生效组合：用户覆盖优先；没有合法覆盖时回退目录默认。
    pub(crate) fn effective_combos(&self, id: CommandId) -> Vec<String> {
        self.effective_bindings(id)
            .into_iter()
            .map(|(combo, _)| combo)
            .collect()
    }

    /// 首个生效组合的显示文本；解绑或无绑定返回 None。
    pub(crate) fn first_display_combo(&self, id: CommandId) -> Option<String> {
        self.effective_combos(id)
            .first()
            .map(|combo| display_keystroke(combo))
    }

    /// 是否存在生效的用户覆盖（含解绑）；坏行不算定制。
    pub(crate) fn is_customized(&self, id: CommandId) -> bool {
        self.active_binding_rows(id).is_some()
    }

    pub(crate) fn invalid(&self) -> Vec<InvalidKeybind> {
        let mut invalid = Vec::new();
        for (combo, action) in &self.rows {
            if let Some(slug) = Self::unbind_slug(action) {
                if CommandId::from_slug(slug).is_none() {
                    invalid.push(InvalidKeybind {
                        combo: combo.clone(),
                        action: action.clone(),
                        reason: InvalidKeybindReason::UnknownCommand,
                    });
                }
                continue;
            }
            let Some(id) = CommandId::from_slug(action) else {
                invalid.push(InvalidKeybind {
                    combo: combo.clone(),
                    action: action.clone(),
                    reason: InvalidKeybindReason::UnknownCommand,
                });
                continue;
            };
            if !valid_combo(combo) {
                invalid.push(InvalidKeybind {
                    combo: combo.clone(),
                    action: action.clone(),
                    reason: InvalidKeybindReason::InvalidCombo,
                });
                continue;
            }
            if self.reserved(id, combo) {
                invalid.push(InvalidKeybind {
                    combo: combo.clone(),
                    action: action.clone(),
                    reason: InvalidKeybindReason::Reserved,
                });
            }
        }
        invalid
    }

    pub(crate) fn without_invalid_rows(&self) -> Self {
        let invalid = self.invalid();
        Self {
            rows: self
                .rows
                .iter()
                .filter(|row| {
                    !invalid
                        .iter()
                        .any(|item| item.combo == row.0 && item.action == row.1)
                })
                .cloned()
                .collect(),
        }
    }

    /// 同上下文、同组合的其他命令；冲突允许保存但必须展示。
    pub(crate) fn conflicts(&self, id: CommandId, combo: &str) -> Vec<CommandId> {
        let combo = combo.to_ascii_lowercase();
        let command_contexts = contexts(id);
        CommandRegistry::all_definitions()
            .map(|definition| definition.id)
            .filter(|other| *other != id)
            .filter(|other| {
                command_contexts
                    .iter()
                    .any(|context| contexts(*other).contains(context))
            })
            .filter(|other| {
                self.effective_combos(*other)
                    .iter()
                    .any(|candidate| candidate == &combo)
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// 终端及全局上下文永久保留 Ctrl+C 为中断。
    pub(crate) fn reserved(&self, id: CommandId, combo: &str) -> bool {
        primary_context(id).is_none() && combo.eq_ignore_ascii_case("ctrl-c")
    }

    /// 录制覆盖：替换该命令全部用户行（含解绑）。
    pub(crate) fn record(&mut self, id: CommandId, combo: &str) {
        self.reset(id);
        self.rows
            .push((combo.to_ascii_lowercase(), id.slug().to_owned()));
    }

    /// 追加额外绑定：首次定制先物化默认组合，解绑行被移除。
    pub(crate) fn add_extra(&mut self, id: CommandId, combo: &str) {
        if !self.is_customized(id) {
            for default in default_combos(id) {
                self.rows.push((default, id.slug().to_owned()));
            }
        }
        self.rows
            .retain(|(_, action)| Self::unbind_slug(action) != Some(id.slug()));
        self.rows
            .push((combo.to_ascii_lowercase(), id.slug().to_owned()));
    }

    pub(crate) fn unbind(&mut self, id: CommandId) {
        self.reset(id);
        // 空 combo 会被键位段宽容解析丢弃；解绑行用固定哨兵占据组合位置
        self.rows.push((
            "unbound".to_owned(),
            format!("{UNBIND_PREFIX}{}", id.slug()),
        ));
    }

    pub(crate) fn reset(&mut self, id: CommandId) {
        self.rows.retain(|(_, action)| {
            action != id.slug() && Self::unbind_slug(action) != Some(id.slug())
        });
    }

    pub(crate) fn remove_row(&mut self, combo: &str, action: &str) {
        self.rows
            .retain(|(row_combo, row_action)| row_combo != combo || row_action != action);
    }
}

/// 默认键位字符串转显示格式：修饰键与命名键固定写法，其余首字母大写。
///
/// `-` 是组合分隔符，减号键写作 `ctrl--`；连续空段折叠为一个 `-` 键。
pub(crate) fn display_keystroke(raw: &str) -> String {
    let mut parts = Vec::new();
    let mut skip_empty = false;
    for part in raw.split('-') {
        if part.is_empty() {
            if !skip_empty {
                parts.push("-".to_owned());
                skip_empty = true;
            }
            continue;
        }
        skip_empty = false;
        parts.push(display_part(part));
    }
    parts.join("+")
}

fn display_part(part: &str) -> String {
    match part {
        "ctrl" => "Ctrl".to_owned(),
        "shift" => "Shift".to_owned(),
        "alt" => "Alt".to_owned(),
        "meta" => "Meta".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "enter" => "Enter".to_owned(),
        "escape" => "Esc".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" => "Space".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

/// 当前生效键位配置；运行期尚未初始化时回退空覆盖（即目录默认）。
pub(crate) fn current_keybinds(cx: &App) -> KeybindConfig {
    cx.try_global::<KeybindRuntime>()
        .map(|runtime| runtime.config.clone())
        .unwrap_or_default()
}

/// 组合必须是非空键名结尾的完整键位；修饰键单独结尾不算。
fn valid_combo(combo: &str) -> bool {
    let last = combo.rsplit('-').next().unwrap_or_default();
    !last.is_empty()
        && !matches!(
            last.to_ascii_lowercase().as_str(),
            "ctrl" | "control" | "shift" | "alt" | "meta" | "super" | "win"
        )
        && Keystroke::parse(combo).is_ok()
}

/// 目录默认组合，按定义顺序去重。
pub(crate) fn default_combos(id: CommandId) -> Vec<String> {
    let mut combos = Vec::new();
    for definition in CommandRegistry::all_definitions() {
        if definition.id != id {
            continue;
        }
        if definition.keystroke.is_empty() {
            continue;
        }
        let combo = definition.keystroke.to_ascii_lowercase();
        if !combos.contains(&combo) {
            combos.push(combo);
        }
    }
    combos
}

/// 命令的全部派发上下文；同一命令可同时服务正文与查找栏。
pub(crate) fn contexts(id: CommandId) -> Vec<Option<&'static str>> {
    let mut contexts = Vec::new();
    for definition in CommandRegistry::all_definitions() {
        if definition.id == id && !contexts.contains(&definition.context) {
            contexts.push(definition.context);
        }
    }
    contexts
}

/// 命令的首个派发上下文；保留键与页面提示使用。
pub(crate) fn primary_context(id: CommandId) -> Option<&'static str> {
    contexts(id).first().copied().flatten()
}

/// 快捷键页读取的生效配置与最近一次冲突/录制错误。
#[derive(Clone, Debug, Default)]
pub(crate) struct KeybindRuntime {
    pub(crate) config: KeybindConfig,
    pub(crate) conflicts: Vec<CommandId>,
    pub(crate) recording_error: Option<RecordingError>,
    pub(crate) recording_error_combo: String,
}

impl Global for KeybindRuntime {}

/// 录制目标由 AppRoot 的全局按键拦截器消费；视图只负责发起与重绘。
#[derive(Clone, Debug, Default)]
pub(crate) struct KeybindRecording {
    pub(crate) command: Option<CommandId>,
    pub(crate) append: bool,
    pub(in crate::app_shell::app_root) owner: Option<WeakEntity<SettingsView>>,
}

impl Global for KeybindRecording {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecordingError {
    Reserved,
    Invalid,
}

/// 把配置差异写入 GPUI 键位：旧组合先解绑，新组合后绑定。
///
/// 仅追加绑定与 `Unbind`，不清空其他模块键位；重置时在更高位置重新绑定默认动作，
/// 使其重新胜过更早的解绑记录。
pub(crate) fn apply_bindings(old: &KeybindConfig, new: &KeybindConfig, cx: &mut App) {
    // 目录内全部命令重建：先解绑旧生效组合，再按持久行序重绑。
    // 只重绑差异命令无法保持冲突的“后录制者优先”，重置也可能逆序。
    let ids = CommandRegistry::all_definitions()
        .map(|definition| definition.id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    for id in &ids {
        let Some(action) = CommandRegistry::action_for(*id) else {
            continue;
        };
        let action_name = action.name();
        for context in contexts(*id) {
            for combo in old.effective_combos(*id) {
                bind(cx, &combo, Box::new(Unbind(action_name.into())), context);
            }
        }
    }
    // 冲突优先级按每个 (context, combo) 的最后一条持久行计算，而不是按命令
    // 最大行号：追加绑定不得让命令的旧组合越过其他命令的后录制行。
    let mut plans = Vec::new();
    for id in ids {
        if CommandRegistry::action_for(id).is_none() {
            continue;
        }
        for (combo, priority) in new.effective_bindings(id) {
            for context in contexts(id) {
                plans.push((priority, id, context, combo.clone()));
            }
        }
    }
    plans.sort_by_key(|(priority, _, _, _)| *priority);
    for (_, id, context, combo) in plans {
        if let Some(action) = CommandRegistry::action_for(id) {
            bind(cx, &combo, action, context);
        }
    }
}

fn bind(cx: &mut App, combo: &str, action: Box<dyn gpui::Action>, context: Option<&'static str>) {
    let predicate = context.map(|context| {
        KeyBindingContextPredicate::parse(context)
            .expect("命令上下文必须可解析")
            .into()
    });
    let binding = KeyBinding::load(combo, action, predicate, false, None, &DummyKeyboardMapper)
        .expect("键位组合必须有效");
    cx.bind_keys([binding]);
}

impl AppRoot {
    /// 启动装载持久键位段并把差异应用到默认键位之上。
    pub(crate) fn initialize_keybind_config(&mut self, cx: &mut App) {
        let pairs = self
            .settings
            .values()
            .external_value(KEYBIND_SEGMENT)
            .map(keybind_pairs_from_json)
            .unwrap_or_default();
        let config = KeybindConfig::from_pairs(&pairs);
        let old = std::mem::take(&mut self.keybind_config);
        apply_bindings(&old, &config, cx);
        self.keybind_config = config.clone();
        cx.set_global(KeybindRuntime {
            config,
            conflicts: Vec::new(),
            recording_error: None,
            recording_error_combo: String::new(),
        });
        cx.set_global(KeybindRecording::default());
    }

    /// 录制或修复后的配置：热应用键位、写入键位段并广播运行值。
    pub(crate) fn apply_keybind_config(
        &mut self,
        config: KeybindConfig,
        conflicts: Vec<CommandId>,
        recording_error: Option<RecordingError>,
        cx: &mut App,
    ) {
        let old = std::mem::replace(&mut self.keybind_config, config.clone());
        apply_bindings(&old, &config, cx);
        let now = std::time::Instant::now();
        let _ = self
            .settings
            .queue_explicit(&[(KEYBIND_SEGMENT, config.value())], now);
        self.bump_settings_revision();
        cx.set_global(KeybindRuntime {
            config,
            conflicts,
            recording_error,
            recording_error_combo: String::new(),
        });
    }
}
