//! 设置注册表——字段元数据、段归属与派生清单的单源(段嵌套落地)。
//!
//! settings.json 为段嵌套形态:每个设置键归属一个语义段(appearance/
//! scrolling/…),写通道按段浅合并。本表声明键、类型、缺省值、作用域、
//! 校验器、敏感性、导出/重置资格与保存模式;`RawSettings` 校验和缺省
//! 回退、写通道白名单、重置及导出清单均由本表驱动。
//!
//! 派生规则同源(段形态):
//! - 键域枚举 [`SettingsDomain`] = 注册表可归属的段集合;
//! - 普通导出清单 [`SettingsRegistry::export_keys`] = 非敏感且允许导出的键。
//!
//! 域外顶层段(不占注册表条目,结构与消费由所属领域锚定,[`EXTERNAL_SEGMENTS`]):
//! - [`KEYBIND_SEGMENT`][]:键位绑定数组,由键位绑定领域锚定结构,写通道整表替换
//!   语义由其消费;段名常量由该领域模块引用,禁二次字面量。
//! - [`CONPTY_INPUT_MODES_SEGMENT`]:ConPTY 输入模式矩阵,由 ConPTY 输入领域锚定,
//!   段名常量由该领域模块引用。
//! - [`crate::agent_roots::AGENT_ROOTS_SEGMENT`]:自定义 AgentRoot 列表,
//!   结构与消费由 Agent 根领域锚定。
//! - [`crate::agent_roots::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT`][]:内置
//!   AgentRoot 写能力,与自定义根分开存放。
//! - [`crate::agent_files::AGENT_FILES_SEGMENT`]:Agent 展示过滤、别名与
//!   按根运行时清单,结构与消费由 Agent 基础配置领域锚定。
//!
//! 写通道顶层白名单 = 域段([`SettingsDomain::ALL`]) + 域外段([`EXTERNAL_SEGMENTS`])。

use crate::json::Value;
use crate::{AgentHook, RawSettings};

/// 设置键的语义段。段名 = settings.json 顶层键名。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsDomain {
    Appearance,
    Scrolling,
    Interaction,
    Session,
    System,
    AgentHooks,
}

impl SettingsDomain {
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Scrolling,
        Self::Interaction,
        Self::Session,
        Self::System,
        Self::AgentHooks,
    ];

    /// settings.json 顶层段名(持久化契约值,只追加不改名)。
    pub const fn segment(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Scrolling => "scrolling",
            Self::Interaction => "interaction",
            Self::Session => "session",
            Self::System => "system",
            Self::AgentHooks => "agent_hooks",
        }
    }
}

/// 设置字段的持久 JSON 值类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsValueType {
    String,
    Number,
    Integer,
    Boolean,
}

/// 字段缺省值；Unset 表示未设置，而非 JSON null。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsDefault {
    Unset,
    Text(&'static str),
    Number(f64),
    Integer(usize),
    Boolean(bool),
}

/// 设置字段的归属作用域。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsScope {
    Application,
    Agent(AgentHook),
}

/// 设置字段进入保存队列的方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSaveMode {
    Automatic,
    Explicit,
}

/// 单字段恢复后的来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingRecoveryStatus {
    Persisted,
    Missing,
    Invalid,
}

/// 单字段恢复结果；非法字段只替换自身，不影响邻接字段。
#[derive(Clone, Debug, PartialEq)]
pub struct SettingRecovery {
    pub value: Option<Value>,
    pub status: SettingRecoveryStatus,
}

fn valid_non_empty_string(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty())
}

/// 一个设置键的注册条目。
pub struct SettingsKeyDef {
    /// 段内 snake_case 键名。
    pub key: &'static str,
    /// 段归属(= settings.json 顶层段)。
    pub domain: SettingsDomain,
    /// 持久值类型。
    pub value_type: SettingsValueType,
    /// 字段缺省值。
    pub default: SettingsDefault,
    /// 字段作用域。
    pub scope: SettingsScope,
    /// 字段校验器。
    pub validator: fn(&Value) -> bool,
    /// 是否含敏感值。
    pub sensitive: bool,
    /// 是否允许普通设置导出。
    pub exportable: bool,
    /// false = 授权类显式选择(agent hooks 接入状态),重置时保留。
    pub resettable: bool,
    /// 保存模式。
    pub save_mode: SettingsSaveMode,
}

impl SettingsKeyDef {
    /// 将声明的缺省值转换为内部 JSON 值。
    pub fn default_value(&self) -> Option<Value> {
        match self.default {
            SettingsDefault::Unset => None,
            SettingsDefault::Text(text) => Some(Value::String(text.to_owned())),
            SettingsDefault::Number(number) => Some(Value::Number(number)),
            SettingsDefault::Integer(number) => Some(Value::from(number)),
            SettingsDefault::Boolean(flag) => Some(Value::Bool(flag)),
        }
    }

    pub(crate) fn default_text(&self) -> &'static str {
        match self.default {
            SettingsDefault::Text(text) => text,
            _ => panic!("键 {} 的缺省值不是字符串", self.key),
        }
    }

    pub(crate) fn default_number(&self) -> f64 {
        match self.default {
            SettingsDefault::Number(number) => number,
            _ => panic!("键 {} 的缺省值不是数值", self.key),
        }
    }

    pub(crate) fn default_integer(&self) -> usize {
        match self.default {
            SettingsDefault::Integer(number) => number,
            _ => panic!("键 {} 的缺省值不是整数", self.key),
        }
    }

    pub(crate) fn default_boolean(&self) -> bool {
        match self.default {
            SettingsDefault::Boolean(flag) => flag,
            _ => panic!("键 {} 的缺省值不是布尔", self.key),
        }
    }
}

/// 应用设置唯一字段目录。
#[derive(Clone, Copy, Debug, Default)]
pub struct SettingsRegistry;

impl SettingsRegistry {
    pub const fn new() -> Self {
        Self
    }

    pub fn fields(&self) -> &'static [SettingsKeyDef] {
        KEYS
    }

    pub fn lookup(&self, key: &str) -> Option<&'static SettingsKeyDef> {
        lookup(key)
    }

    /// 校验一个字段值；未登记键不进入设置通道。
    pub fn validate(&self, key: &str, value: &Value) -> Option<bool> {
        lookup(key).map(|def| (def.validator)(value))
    }

    /// 恢复一个字段；未登记键返回 None。
    pub fn recover(&self, raw: &RawSettings, key: &str) -> Option<SettingRecovery> {
        let def = lookup(key)?;
        let recovery = match raw.segment_value(key) {
            None | Some(Value::Null) => SettingRecovery {
                value: def.default_value(),
                status: SettingRecoveryStatus::Missing,
            },
            Some(value) if (def.validator)(value) => SettingRecovery {
                value: Some(
                    value
                        .as_str()
                        .and_then(|text| crate::canonical_string_value(def.key, text))
                        .map(|canonical| Value::String(canonical.to_owned()))
                        .unwrap_or_else(|| value.clone()),
                ),
                status: SettingRecoveryStatus::Persisted,
            },
            Some(_) => SettingRecovery {
                value: def.default_value(),
                status: SettingRecoveryStatus::Invalid,
            },
        };
        Some(recovery)
    }

    /// 普通设置导出允许的键；未知命名空间不在目录中。
    pub fn export_keys(&self) -> impl Iterator<Item = &'static str> {
        KEYS.iter()
            .filter(|def| def.exportable && !def.sensitive)
            .map(|def| def.key)
    }
}

const fn entry(
    key: &'static str,
    domain: SettingsDomain,
    value_type: SettingsValueType,
    default: SettingsDefault,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    SettingsKeyDef {
        key,
        domain,
        value_type,
        default,
        scope: SettingsScope::Application,
        validator,
        sensitive: false,
        exportable: true,
        resettable: true,
        save_mode: SettingsSaveMode::Automatic,
    }
}

/// 可选非空字符串。
const fn key(key: &'static str, domain: SettingsDomain) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::String,
        SettingsDefault::Unset,
        valid_non_empty_string,
    )
}

/// 有缺省值且由领域解析器校验的字符串。
const fn text(
    key: &'static str,
    domain: SettingsDomain,
    default: &'static str,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::String,
        SettingsDefault::Text(default),
        validator,
    )
}

/// 可选且由领域解析器校验的字符串。
const fn validated(
    key: &'static str,
    domain: SettingsDomain,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::String,
        SettingsDefault::Unset,
        validator,
    )
}

const fn boolean(key: &'static str, domain: SettingsDomain, default: bool) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::Boolean,
        SettingsDefault::Boolean(default),
        valid_boolean,
    )
}

const fn optional_boolean(key: &'static str, domain: SettingsDomain) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::Boolean,
        SettingsDefault::Unset,
        valid_boolean,
    )
}

const fn number_validated(
    key: &'static str,
    domain: SettingsDomain,
    default: f64,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::Number,
        SettingsDefault::Number(default),
        validator,
    )
}

const fn optional_number_validated(
    key: &'static str,
    domain: SettingsDomain,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::Number,
        SettingsDefault::Unset,
        validator,
    )
}

fn valid_font_size(value: &Value) -> bool {
    value.as_f64().is_some_and(|size| {
        size.is_finite()
            && size.fract() == 0.0
            && (crate::EDITOR_FONT_SIZE_MIN..=crate::EDITOR_FONT_SIZE_MAX).contains(&size)
    })
}

fn valid_ui_scale(value: &Value) -> bool {
    value.as_f64().is_some_and(|scale| {
        scale.is_finite()
            && scale.fract() == 0.0
            && (crate::UI_SCALE_MIN..=crate::UI_SCALE_MAX).contains(&scale)
            && ((scale - crate::UI_SCALE_MIN) % crate::UI_SCALE_STEP).abs() < f64::EPSILON
    })
}

const fn integer(
    key: &'static str,
    domain: SettingsDomain,
    default: usize,
    validator: fn(&Value) -> bool,
) -> SettingsKeyDef {
    entry(
        key,
        domain,
        SettingsValueType::Integer,
        SettingsDefault::Integer(default),
        validator,
    )
}

/// 已退休键：注册表不再登记；旧导出/旧备份按已知退役丢弃。
pub const RETIRED_KEYS: [(&str, &str); 16] = [
    ("appearance", "ui_font_family"),
    ("appearance", "ui_font_size"),
    ("appearance", "custom_theme"),
    ("appearance", "opacity"),
    ("appearance", "blur"),
    ("appearance", "background_image"),
    ("appearance", "background_image_opacity"),
    ("appearance", "background_image_fit"),
    ("appearance", "background_image_alignment"),
    ("appearance", "background_image_cover_chrome"),
    ("interaction", "ctrl_wheel_font_zoom"),
    ("interaction", "ghost"),
    ("interaction", "learn_commands"),
    ("interaction", "learn_directories"),
    ("interaction", "accept"),
    ("interaction", "completion_style"),
];

/// 键名是否属于已退休集合。
pub fn is_retired(key: &str) -> bool {
    RETIRED_KEYS.iter().any(|(_, retired)| *retired == key)
}

/// 全局授权键显式保存，不进入普通导出或恢复默认。
const fn protected(key: &'static str, domain: SettingsDomain) -> SettingsKeyDef {
    SettingsKeyDef {
        key,
        domain,
        value_type: SettingsValueType::Boolean,
        default: SettingsDefault::Boolean(true),
        scope: SettingsScope::Application,
        validator: valid_boolean,
        sensitive: false,
        exportable: false,
        resettable: false,
        save_mode: SettingsSaveMode::Explicit,
    }
}

/// 单 CLI 授权键缺省为未设置，由全局键与内置默认集继续解析。
const fn agent(agent: AgentHook) -> SettingsKeyDef {
    SettingsKeyDef {
        key: agent.settings_key(),
        domain: SettingsDomain::AgentHooks,
        value_type: SettingsValueType::Boolean,
        default: SettingsDefault::Unset,
        scope: SettingsScope::Agent(agent),
        validator: valid_boolean,
        sensitive: false,
        exportable: false,
        resettable: false,
        save_mode: SettingsSaveMode::Explicit,
    }
}

fn valid_boolean(value: &Value) -> bool {
    matches!(value, Value::Bool(_))
}

pub(crate) fn integer_value(value: &Value) -> Option<usize> {
    let number = value.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 || number < 0.0 {
        return None;
    }
    let upper = (1u128 << usize::BITS) as f64;
    if number >= upper {
        return None;
    }
    Some(number as usize)
}

fn valid_scroll_speed(value: &Value) -> bool {
    value.as_f64().is_some_and(|speed| {
        let projected = speed as f32;
        speed.is_finite()
            && projected.is_finite()
            && speed >= f64::from(crate::MIN_SCROLL_SPEED)
            && speed <= f64::from(crate::MAX_SCROLL_SPEED)
    })
}

fn valid_scrollback(value: &Value) -> bool {
    integer_value(value).is_some_and(|lines| crate::SCROLLBACK_VALUES.contains(&lines))
}

fn valid_diff_refresh_interval(value: &Value) -> bool {
    integer_value(value).is_some_and(|interval| {
        (crate::MIN_DIFF_REFRESH_INTERVAL_MS..=crate::MAX_DIFF_REFRESH_INTERVAL_MS)
            .contains(&interval)
    })
}

macro_rules! string_validator {
    ($name:ident, $parser:path) => {
        fn $name(value: &Value) -> bool {
            value.as_str().is_some_and(|text| $parser(text).is_some())
        }
    };
}

string_validator!(valid_language, crate::LanguagePref::from_settings);
string_validator!(valid_theme, crate::ThemeName::from_prompt_name);
string_validator!(valid_density, crate::DensityName::from_settings);
string_validator!(valid_tab_reveal, crate::TabRevealName::from_settings);
string_validator!(valid_cell_width, crate::CellWidthModeName::from_settings);
string_validator!(valid_vcs_display, crate::VcsDisplayName::from_settings);
string_validator!(valid_color, crate::parse_hex_rgb);
string_validator!(valid_cursor_shape, crate::CursorShapeName::from_settings);
string_validator!(valid_cursor_motion, crate::CursorMotion::from_settings);
string_validator!(valid_ligatures, crate::Ligatures::from_settings);
string_validator!(valid_bell, crate::BellModeName::from_settings);
string_validator!(valid_new_tab, crate::NewTabPositionName::from_settings);
string_validator!(
    valid_notification_duration,
    crate::NotificationDuration::from_settings
);

/// 全部已登记设置键。新键落地 = 在本表加一行,白名单/重置清单/读取路径
/// 自动入列。`static` 而非 `const`:注册表是单实例单源,const 引用会在
/// 各使用点各自实例化(对账指针比较即依赖唯一实例)。
pub static KEYS: &[SettingsKeyDef] = &[
    // ---- appearance:主题/字体/卡几何/侧栏显示 ----
    text(
        "language",
        SettingsDomain::Appearance,
        "system",
        valid_language,
    ),
    text("theme", SettingsDomain::Appearance, "Linear", valid_theme),
    key("font_family", SettingsDomain::Appearance),
    key("font_family_cjk", SettingsDomain::Appearance),
    optional_number_validated("font_size", SettingsDomain::Appearance, valid_font_size),
    number_validated(
        "editor_font_size",
        SettingsDomain::Appearance,
        // 与 EDITOR_FONT_SIZE_DEFAULT 同值；注册表要求 const 字面量。
        14.0,
        valid_font_size,
    ),
    number_validated(
        "ui_scale",
        SettingsDomain::Appearance,
        // 与 UI_SCALE_DEFAULT 同值；注册表要求 const 字面量。
        100.0,
        valid_ui_scale,
    ),
    text(
        "density",
        SettingsDomain::Appearance,
        "standard",
        valid_density,
    ),
    text(
        "tab_reveal",
        SettingsDomain::Appearance,
        "slide",
        valid_tab_reveal,
    ),
    boolean("tab_close_visible", SettingsDomain::Appearance, true),
    boolean("cjk_bold_regular", SettingsDomain::Appearance, true),
    text(
        "cell_width_mode",
        SettingsDomain::Appearance,
        "compact",
        valid_cell_width,
    ),
    text(
        "vcs_display",
        SettingsDomain::Appearance,
        "auto",
        valid_vcs_display,
    ),
    validated("background", SettingsDomain::Appearance, valid_color),
    validated("theme_foreground", SettingsDomain::Appearance, valid_color),
    // ---- scrolling:回滚与滚速 ----
    integer(
        "scrollback_lines",
        SettingsDomain::Scrolling,
        crate::DEFAULT_SCROLLBACK_LINES,
        valid_scrollback,
    ),
    number_validated(
        "scroll_speed",
        SettingsDomain::Scrolling,
        crate::DEFAULT_SCROLL_SPEED as f64,
        valid_scroll_speed,
    ),
    // ---- interaction:光标/输入/剪贴/响铃/补全/标签行为 ----
    validated(
        "cursor_shape",
        SettingsDomain::Interaction,
        valid_cursor_shape,
    ),
    optional_boolean("cursor_blink", SettingsDomain::Interaction),
    text(
        "cursor_motion",
        SettingsDomain::Interaction,
        "off",
        valid_cursor_motion,
    ),
    boolean("copy_on_select", SettingsDomain::Interaction, false),
    boolean("document_autosave", SettingsDomain::Interaction, false),
    integer(
        "diff_refresh_interval_ms",
        SettingsDomain::Interaction,
        crate::DEFAULT_DIFF_REFRESH_INTERVAL_MS,
        valid_diff_refresh_interval,
    ),
    optional_boolean("focus_follows_mouse", SettingsDomain::Interaction),
    boolean("dim_inactive_panes", SettingsDomain::Interaction, true),
    boolean("multiline_paste_confirm", SettingsDomain::Interaction, true),
    boolean("osc52_unfocused", SettingsDomain::Interaction, false),
    text(
        "ligatures",
        SettingsDomain::Interaction,
        "on",
        valid_ligatures,
    ),
    text("bell", SettingsDomain::Interaction, "both", valid_bell),
    text(
        "new_tab_position",
        SettingsDomain::Interaction,
        "after_current",
        valid_new_tab,
    ),
    boolean("panel_resize", SettingsDomain::Interaction, true),
    // ---- session:启动与会话恢复 ----
    key("shell", SettingsDomain::Session),
    key("startup_directory", SettingsDomain::Session),
    boolean("keep_session", SettingsDomain::Session, false),
    boolean("restore_session", SettingsDomain::Session, true),
    boolean("resume_ai", SettingsDomain::Session, true),
    boolean("silent_start", SettingsDomain::Session, false),
    boolean("launch_at_login", SettingsDomain::Session, false),
    boolean("fetch", SettingsDomain::Session, false),
    // ---- system:系统联动/环境/通知/更新 ----
    boolean("terminal_proxy", SettingsDomain::System, false),
    boolean("refresh_environment", SettingsDomain::System, true),
    boolean("ai_toasts", SettingsDomain::System, true),
    boolean("desktop_notifications", SettingsDomain::System, true),
    boolean("taskbar_flash", SettingsDomain::System, true),
    text(
        "notification_duration",
        SettingsDomain::System,
        "default",
        valid_notification_duration,
    ),
    boolean("tray", SettingsDomain::System, true),
    boolean("auto_check_updates", SettingsDomain::System, true),
    boolean("auto_download_updates", SettingsDomain::System, false),
    // ---- agent_hooks:AI CLI 接入授权(resettable=false,重置保留选择)----
    // 键名单源在 `AgentHook::settings_key`,此处引用常量防双源漂移。
    protected(AgentHook::GLOBAL_SETTINGS_KEY, SettingsDomain::AgentHooks),
    agent(AgentHook::Claude),
    agent(AgentHook::Codex),
    agent(AgentHook::OpenCode),
    agent(AgentHook::Pi),
    agent(AgentHook::Copilot),
    agent(AgentHook::Grok),
    agent(AgentHook::OhMyPi),
    agent(AgentHook::Cursor),
    agent(AgentHook::Kimi),
];

/// 域外顶层段键名:keybind(键位绑定锚定结构;写通道整表替换)。
pub const KEYBIND_SEGMENT: &str = "keybind";

/// 域外顶层段键名:conpty_input_modes(ConPTY 输入模式锚定矩阵)。
pub const CONPTY_INPUT_MODES_SEGMENT: &str = "conpty_input_modes";

/// 全部域外顶层段(不占注册表 leaf 条目,结构由所属领域锚定)。
/// 后台任务运行期配置：`{ task_id: { enabled, interval } }`，由后台任务
/// 领域消费；未知任务与非法项跳过。
pub const BACKGROUND_TASKS_SEGMENT: &str = "backgroundTasks";

pub const EXTERNAL_SEGMENTS: [&str; 6] = [
    KEYBIND_SEGMENT,
    CONPTY_INPUT_MODES_SEGMENT,
    crate::agent_roots::AGENT_ROOTS_SEGMENT,
    crate::agent_roots::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT,
    crate::agent_files::AGENT_FILES_SEGMENT,
    BACKGROUND_TASKS_SEGMENT,
];

/// 域外段判定:写通道按段整体替换,不做段内 leaf 校验。
pub fn is_external_segment(name: &str) -> bool {
    EXTERNAL_SEGMENTS.contains(&name)
}

/// `keybind` 段宽容解析:元素缺 `combo`/`action`、类型不符或空串 → 跳过
/// 该行;行序即优先级(数组顺序原样保留)。
pub fn keybind_pairs_from_json(value: &crate::json::Value) -> Vec<(String, String)> {
    let crate::json::Value::Array(entries) = value else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let combo = entry.get("combo")?.as_str()?.trim();
            let action = entry.get("action")?.as_str()?.trim();
            (!combo.is_empty() && !action.is_empty()).then(|| (combo.to_owned(), action.to_owned()))
        })
        .collect()
}

/// `(combo, action)` 对表 → `keybind` 段值(整表形态)。
/// 与解析侧同口径规范化：首尾空白裁去，空 combo/action 行丢弃。
pub fn keybind_value(pairs: &[(String, String)]) -> crate::json::Value {
    crate::json::Value::Array(
        pairs
            .iter()
            .filter_map(|(combo, action)| {
                let combo = combo.trim();
                let action = action.trim();
                (!combo.is_empty() && !action.is_empty()).then(|| {
                    crate::json::Value::Object(vec![
                        (
                            "combo".to_owned(),
                            crate::json::Value::String(combo.to_owned()),
                        ),
                        (
                            "action".to_owned(),
                            crate::json::Value::String(action.to_owned()),
                        ),
                    ])
                })
            })
            .collect(),
    )
}

/// 段内键名 → 注册条目。未登记键返回 None——读取路径经此解析段,
/// 未登记键读不出,注册表因此成为读取面的机械边界。
pub fn lookup(key: &str) -> Option<&'static SettingsKeyDef> {
    KEYS.iter().find(|def| def.key == key)
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keys_are_unique_and_segments_are_stable() {
        let mut seen = HashSet::new();
        for def in KEYS {
            assert!(seen.insert(def.key), "duplicate key: {}", def.key);
            assert!(!def.domain.segment().is_empty());
        }
        assert_eq!(
            SettingsDomain::ALL.map(SettingsDomain::segment),
            [
                "appearance",
                "scrolling",
                "interaction",
                "session",
                "system",
                "agent_hooks"
            ]
        );
    }

    #[test]
    fn every_registered_key_looks_up_its_own_entry() {
        for def in KEYS {
            let found = lookup(def.key).unwrap();
            assert!(std::ptr::eq(found, def));
        }
        assert!(lookup("unknown_key").is_none());
        assert!(
            lookup(KEYBIND_SEGMENT).is_none(),
            "keybind 是键位绑定域外段,不占注册表条目"
        );
        assert!(
            lookup(CONPTY_INPUT_MODES_SEGMENT).is_none(),
            "conpty_input_modes 是 ConPTY 输入模式域外段,不占注册表条目"
        );
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    #[test]
    fn integer_value_rejects_unrepresentable_upper_boundary() {
        assert_eq!(integer_value(&Value::from(10usize)), Some(10));
        let upper = (1u128 << usize::BITS) as f64;
        assert_eq!(integer_value(&Value::Number(upper)), None);
        assert_eq!(integer_value(&Value::Number(-0.0)), Some(0));
        assert_eq!(integer_value(&Value::Number(-1.0)), None);
        assert_eq!(integer_value(&Value::Number(1.5)), None);
        assert_eq!(integer_value(&Value::Number(f64::NAN)), None);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(integer_value(&Value::Number(18446744073709551616.0)), None);
    }

    #[test]
    fn keybind_value_roundtrips_normalized_pairs() {
        let pairs = vec![
            ("ctrl+c".to_owned(), "copy".to_owned()),
            ("ctrl+v".to_owned(), "paste".to_owned()),
        ];
        let value = keybind_value(&pairs);
        assert_eq!(keybind_pairs_from_json(&value), pairs);
        let messy = vec![
            (String::new(), "copy".to_owned()),
            (" ctrl+x ".to_owned(), " cut ".to_owned()),
        ];
        let normalized = keybind_value(&messy);
        assert_eq!(
            keybind_pairs_from_json(&normalized),
            vec![("ctrl+x".to_owned(), "cut".to_owned())]
        );
    }
}
