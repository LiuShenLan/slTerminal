//! slTerminal 运行时设置(`settings.json`)与主题终端色表的权威实现。
//!
//! 分层原则:本 crate 是零生产依赖的值权威——值模型零序列化框架依赖,
//! JSON 值层由内部 `json` 模块自包含承载;本 crate 不执行文件或环境 I/O。
//! 读取由 application 读字节后交本 crate 解析,写通道硬机制(白名单校验/
//! 保存锁/原子写/.bak/损坏三态/恢复默认落盘)归应用侧
//! `slterm_app::settings_store`,本 crate 只保留纯合并、纯解析与纯重置投影。
//!
//! 持久化契约:段嵌套形态——每个设置键归属一个语义段(appearance/scrolling/…),
//! 「键 → 段」映射单源在 `keys` 注册表;未知键与用户手改段在对象树原位保留。

use std::io;

/// 设置枚举单源表：枚举、ALL/VALUES、from_settings（去空白+ASCII 小写归一）与
/// settings_value 由同一份候选表生成；`|` 后为仅解析接受的旧值别名。
macro_rules! settings_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident => $value:literal $(| $alias:literal)*
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $( $(#[$variant_meta])* $variant, )+
        }

        impl $name {
            pub const ALL: [Self; [$(stringify!($variant)),+].len()] =
                [ $( Self::$variant, )+ ];
            pub const VALUES: [&'static str; [$(stringify!($variant)),+].len()] =
                [ $( $value, )+ ];

            pub fn from_settings(value: &str) -> Option<Self> {
                match value.trim().to_ascii_lowercase().as_str() {
                    $( $value => Some(Self::$variant), $( $alias => Some(Self::$variant), )* )+
                    _ => None,
                }
            }

            pub const fn settings_value(self) -> &'static str {
                match self {
                    $( Self::$variant => $value, )+
                }
            }
        }
    };
}
pub(crate) use settings_enum;

mod agent_files;
mod agent_hooks;
mod agent_roots;
pub use agent_files::{
    AGENT_FILES_SEGMENT, AgentAliasError, AgentCliConfig, AgentDisplayMode, AgentFilesConfig,
    AgentFilesConfigError, AgentNameError, AgentRootVisibility, MAX_ALIAS_CHARS,
    validate_agent_alias, validate_agent_alias_list, validate_agent_name, validate_agent_name_list,
};
pub use agent_hooks::AgentHook;
pub use agent_roots::{
    AGENT_ROOTS_SEGMENT, AgentRoot, AgentRootCapabilities, AgentRootError, AgentRootsDecoded,
    BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT, UnresolvedAgentRoot, agent_roots_from_segment,
    agent_roots_from_segment_lenient, agent_roots_to_segment, agent_roots_to_segment_preserving,
    builtin_agent_root_writes_from_segment, builtin_agent_root_writes_to_segment,
};
mod cursor_motion;
mod identity;
pub use cursor_motion::CursorMotion;
pub use identity::{AgentRootId, StableIdError};
pub mod json;
pub mod keys;
pub use keys::{
    SettingRecovery, SettingRecoveryStatus, SettingsDefault, SettingsKeyDef, SettingsRegistry,
    SettingsSaveMode, SettingsScope, SettingsValueType,
};
mod language;
mod ligatures;
pub use ligatures::Ligatures;
mod notifications;
pub use notifications::NotificationDuration;
mod reset;
pub use reset::default_settings_tree;

/// 界面缩放契约：整数百分比，50–200，步进 10。
pub const UI_SCALE_MIN: f64 = 50.0;
pub const UI_SCALE_MAX: f64 = 200.0;
pub const UI_SCALE_STEP: f64 = 10.0;
pub const UI_SCALE_DEFAULT: f32 = 100.0;

/// 编辑器字号契约：8–32 逻辑像素，默认 14。
pub const EDITOR_FONT_SIZE_MIN: f64 = 8.0;
pub const EDITOR_FONT_SIZE_MAX: f64 = 32.0;
pub const EDITOR_FONT_SIZE_STEP: f64 = 1.0;
pub const EDITOR_FONT_SIZE_DEFAULT: f32 = 14.0;

/// 将任意百分比归一为合法步进值；越界夹取，非整数四舍五入。
pub fn normalize_ui_scale(percent: f32) -> f32 {
    if !percent.is_finite() {
        return UI_SCALE_DEFAULT;
    }
    let steps = ((percent as f64 - UI_SCALE_MIN) / UI_SCALE_STEP).round();
    let normalized = UI_SCALE_MIN + steps * UI_SCALE_STEP;
    normalized.clamp(UI_SCALE_MIN, UI_SCALE_MAX) as f32
}
mod scrolling;
pub use scrolling::{
    DEFAULT_SCROLL_SPEED, DEFAULT_SCROLLBACK_LINES, MAX_SCROLL_SPEED, MIN_SCROLL_SPEED,
    SCROLL_SPEED_STEP, SCROLLBACK_VALUES, normalize_scroll_speed,
};
mod theme_colors;
mod themes;
pub use language::{LanguageInfo, LanguagePref};
pub use theme_colors::{ThemeUiColors, xterm_indexed_color};
pub use themes::ReviewedPalette;

use json::Value;

/// settings.json 写盘上界(契约数值):超出即拒绝落盘。
pub const MAX_PERSIST_BYTES: usize = 1024 * 1024;

/// Diff 共享编辑重算间隔缺省值(毫秒)。
pub const DEFAULT_DIFF_REFRESH_INTERVAL_MS: usize = 300;
/// Diff 重算间隔下限(毫秒)。
pub const MIN_DIFF_REFRESH_INTERVAL_MS: usize = 100;
/// Diff 重算间隔上限(毫秒)。
pub const MAX_DIFF_REFRESH_INTERVAL_MS: usize = 2_000;

/// `settings.json` 的宽容读取视图。键缺失/类型不符/值为 null 一律 None =
/// 「键未设置」,由调用方回退默认——逐字段宽容语义只换载体(txt → JSON),
/// 不改语义。未知键不在本结构表达,它们留在原始值树里由写通道浅合并保留。
///
/// 段嵌套:读取经 `keys` 注册表解析「键 → 段」,未登记键读不出。
#[derive(Default)]
pub struct RawSettings {
    tree: Value,
}

impl RawSettings {
    /// 授权路径(安装器)不许把损坏当默认:解析失败是 Err,缺失语义归调用方。
    /// 只解析已由 application 读取的字节,本 crate 不执行文件 I/O。
    pub fn try_from_json_bytes(bytes: &[u8]) -> io::Result<Self> {
        let tree = json::parse(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        match tree {
            Value::Object(_) => Ok(Self { tree }),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "设置文档根必须是对象",
            )),
        }
    }

    /// 宽容入口:解析失败 = 空树(不 panic),所有键 None → 全默认。
    pub fn from_json_bytes(bytes: &[u8]) -> Self {
        json::parse(bytes).map(Self::from_tree).unwrap_or_default()
    }

    /// 根非对象 = 空树(损坏但可解析的文档不炸)。
    fn from_tree(tree: Value) -> Self {
        match tree {
            Value::Object(_) => Self { tree },
            _ => Self::default(),
        }
    }

    /// 段内查找:键 → 注册表段 → 段内成员。
    pub(crate) fn segment_value(&self, key: &str) -> Option<&Value> {
        let def = keys::lookup(key)?;
        self.tree.get(def.domain.segment())?.get(key)
    }

    /// 域外段整体读取；只放行白名单段，注册表段不得经此绕过字段校验。
    pub fn external_segment(&self, name: &str) -> Option<&Value> {
        if !keys::is_external_segment(name) {
            return None;
        }
        self.tree.get(name)
    }

    /// 只返回通过所属注册字段校验器的持久值。
    fn valid_value(&self, key: &str) -> Option<&Value> {
        let def = keys::lookup(key)?;
        let value = self.segment_value(key)?;
        (!matches!(value, Value::Null) && (def.validator)(value)).then_some(value)
    }

    /// 通过字段校验的字符串；缺失、空串、类型或领域值非法均返回 None。
    pub fn value(&self, key: &str) -> Option<&str> {
        self.valid_value(key)?.as_str()
    }

    /// 通过字段校验的有限数值。
    pub fn f32(&self, key: &str) -> Option<f32> {
        self.valid_value(key)?
            .as_f64()
            .map(|number| number as f32)
            .filter(|projected| projected.is_finite())
    }

    /// 通过字段校验的非负整数。
    pub fn usize(&self, key: &str) -> Option<usize> {
        keys::integer_value(self.valid_value(key)?)
    }

    /// 通过字段校验的布尔；字符串拼写不是合法布尔。
    pub fn bool_on(&self, key: &str) -> Option<bool> {
        self.valid_value(key)?.as_bool()
    }

    /// 内部读取有字符串缺省值的已登记字段。
    pub(crate) fn value_or_default(&self, key: &str) -> &str {
        let def = keys::lookup(key).expect("缺省读取必须使用已登记设置键");
        self.value(key).unwrap_or_else(|| def.default_text())
    }

    /// 内部读取有数值缺省值的已登记字段。
    pub(crate) fn f32_or_default(&self, key: &str) -> f32 {
        let def = keys::lookup(key).expect("缺省读取必须使用已登记设置键");
        self.f32(key).unwrap_or_else(|| def.default_number() as f32)
    }

    /// 内部读取有整数缺省值的已登记字段。
    pub(crate) fn usize_or_default(&self, key: &str) -> usize {
        let def = keys::lookup(key).expect("缺省读取必须使用已登记设置键");
        self.usize(key).unwrap_or_else(|| def.default_integer())
    }

    /// 内部读取有布尔缺省值的已登记字段。
    pub(crate) fn bool_or_default(&self, key: &str) -> bool {
        let def = keys::lookup(key).expect("缺省读取必须使用已登记设置键");
        self.bool_on(key).unwrap_or_else(|| def.default_boolean())
    }

    /// 域外段原样读取(`keybind` / `conpty_input_modes`);未登记段名 = None。
    pub fn external_value(&self, name: &str) -> Option<&Value> {
        if !keys::is_external_segment(name) {
            return None;
        }
        self.tree.get(name)
    }

    /// 纯更新：已登记键落到所属段，域外段整段替换，未知键与用户手改段原位保留。
    pub fn with_updates(&self, updates: &[(&str, Value)]) -> Self {
        Self {
            tree: apply_updates(&self.tree, updates),
        }
    }

    /// 原始值树只读视图（设置页初始化与导出投影）。
    pub fn tree(&self) -> &Value {
        &self.tree
    }

    /// 登记键的持久原值（不校验；普通设置导出投影用）。
    pub fn persisted_value(&self, key: &str) -> Option<&Value> {
        self.segment_value(key)
    }

    /// 文件树中实际出现且已登记的键名遍历。
    pub fn keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        keys::KEYS
            .iter()
            .filter(|def| self.segment_value(def.key).is_some())
            .map(|def| def.key)
    }
}

pub(crate) fn canonical_string_value(key: &str, text: &str) -> Option<&'static str> {
    match key {
        "language" => LanguagePref::from_settings(text).map(LanguagePref::settings_value),
        "theme" => ThemeName::from_prompt_name(text).map(ThemeName::prompt_name),
        "density" => DensityName::from_settings(text).map(DensityName::settings_value),
        "tab_reveal" => TabRevealName::from_settings(text).map(TabRevealName::settings_value),
        "cell_width_mode" => {
            CellWidthModeName::from_settings(text).map(CellWidthModeName::settings_value)
        }
        "vcs_display" => VcsDisplayName::from_settings(text).map(VcsDisplayName::settings_value),
        "cursor_shape" => CursorShapeName::from_settings(text).map(CursorShapeName::settings_value),
        "cursor_motion" => CursorMotion::from_settings(text).map(CursorMotion::settings_value),
        "ligatures" => Ligatures::from_settings(text).map(Ligatures::settings_value),
        "bell" => BellModeName::from_settings(text).map(BellModeName::settings_value),
        "new_tab_position" => {
            NewTabPositionName::from_settings(text).map(NewTabPositionName::settings_value)
        }
        "notification_duration" => {
            NotificationDuration::from_settings(text).map(NotificationDuration::settings_value)
        }
        _ => None,
    }
}

fn numbers_are_finite(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.is_finite(),
        Value::Array(items) => items.iter().all(numbers_are_finite),
        Value::Object(members) => members.iter().all(|(_, value)| numbers_are_finite(value)),
        _ => true,
    }
}

fn keybind_entries_are_canonical(value: &Value) -> bool {
    let Value::Array(entries) = value else {
        return false;
    };
    entries.iter().all(|entry| {
        let Value::Object(_) = entry else {
            return false;
        };
        let Some(combo) = entry.get("combo").and_then(Value::as_str) else {
            return false;
        };
        let Some(action) = entry.get("action").and_then(Value::as_str) else {
            return false;
        };
        !combo.trim().is_empty()
            && !action.trim().is_empty()
            && combo == combo.trim()
            && action == action.trim()
    })
}

fn external_segment_is_valid(key: &str, value: &Value) -> bool {
    if !numbers_are_finite(value) {
        return false;
    }
    match key {
        keys::KEYBIND_SEGMENT => keybind_entries_are_canonical(value),
        keys::CONPTY_INPUT_MODES_SEGMENT | keys::BACKGROUND_TASKS_SEGMENT => {
            matches!(value, Value::Object(_))
        }
        crate::agent_roots::AGENT_ROOTS_SEGMENT => {
            crate::agent_roots::agent_roots_from_segment(Some(value)).is_ok()
        }
        crate::agent_roots::BUILTIN_AGENT_ROOT_CAPABILITIES_SEGMENT => {
            matches!(value, Value::Object(_))
        }
        crate::agent_files::AGENT_FILES_SEGMENT => {
            crate::agent_files::AgentFilesConfig::from_segment(Some(value)).is_ok()
        }
        _ => false,
    }
}

/// 单个写入项是否满足所属值域：登记键须通过字段校验器（Null 表示清除），
/// 域外段须满足所属领域解码形态，且所有数值必须有限。
pub fn update_is_valid(key: &str, value: &Value) -> bool {
    if matches!(value, Value::Null) {
        return keys::is_external_segment(key) || keys::lookup(key).is_some();
    }
    if keys::is_external_segment(key) {
        return external_segment_is_valid(key, value);
    }
    let Some(def) = keys::lookup(key) else {
        return false;
    };
    numbers_are_finite(value) && (def.validator)(value)
}

/// 读-改-写语义:已有键替换、缺失键追加、未知键/未知段在对象树原位保留。
/// 逐键落到注册表归属段内(段级浅合并);域外段(`keybind`/
/// `conpty_input_modes`)按段整体替换;未登记键与不满足值域的更新跳过——
/// 白名单硬校验与 .bak/保存锁/原子写的硬机制归应用侧写通道,本函数保持纯函数。
pub fn apply_updates(tree: &Value, updates: &[(&str, Value)]) -> Value {
    let mut root = match tree {
        Value::Object(_) => tree.clone(),
        _ => Value::empty_object(),
    };
    for (key, value) in updates {
        if !update_is_valid(key, value) {
            continue;
        }
        if keys::is_external_segment(key) {
            // 域外段:结构与消费由所属领域锚定,写通道只做整段替换。
            root.set(key, value.clone());
            continue;
        }
        let Some(def) = keys::lookup(key) else {
            continue;
        };
        let segment = def.domain.segment();
        if !matches!(root.get(segment), Some(Value::Object(_))) {
            root.set(segment, Value::empty_object());
        }
        if let Some(section) = root.object_mut().and_then(|members| {
            members
                .iter_mut()
                .find(|(name, _)| name == segment)
                .map(|(_, value)| value)
        }) {
            section.set(key, value.clone());
        }
    }
    root
}

/// 终端/UI 调色板通用三元色。
pub type Rgb8 = [u8; 3];
/// 带显式 alpha 的 UI 语义槽位色。
pub type Rgba8 = [u8; 4];

/// session schema 引用的可持久化颜色(`TabSession.color` 消费)。
/// 值模型零序列化:落盘形态(三元数组)由应用侧适配层表达。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// 主题标识;`settings.json` 的 `theme` 键持久化 [`Self::prompt_name`]。
/// 目录即合同:可选内置主题 = 暗色子集 + Linear 默认。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum ThemeName {
    BreezeDark,
    MintDark,
    Nord,
    CatppuccinMocha,
    CatppuccinFrappe,
    CatppuccinMacchiato,
    GlassDark,
    /// slTerminal 自有默认主题(UI 重设计定稿方案的暗色值迁入)。
    #[default]
    Linear,
}

macro_rules! theme_prompt_names {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// 严格匹配持久化名;未知值(含退休/亮主题名)返回 None,由调用方回默认。
        pub fn from_prompt_name(name: &str) -> Option<Self> {
            match name {
                $( $name => Some(Self::$variant), )+
                _ => None,
            }
        }

        /// 持久化名 = 展示名。
        pub const fn prompt_name(self) -> &'static str {
            match self {
                $( Self::$variant => $name, )+
            }
        }
    };
}

impl ThemeName {
    theme_prompt_names! {
        BreezeDark => "BreezeDark",
        MintDark => "MintDark",
        Nord => "Nord",
        CatppuccinMocha => "CatppuccinMocha",
        CatppuccinFrappe => "CatppuccinFrappe",
        CatppuccinMacchiato => "CatppuccinMacchiato",
        GlassDark => "GlassDark",
        Linear => "Linear",
    }

    /// 主题对终端色表的全部影响。`exact: None` = 主题只声明背景,调用方
    /// 保留用户配置或宿主默认;当前目录全部成员都带完整色表。
    pub fn term_theme(self) -> TermTheme {
        match self {
            // Nord 色表逐字节照抄上游合同(Arctic Ice Studio 公开色板)。
            Self::Nord => TermTheme {
                background: [0x2e, 0x34, 0x40],
                exact: Some(ExactTermColors {
                    foreground: [0xf1, 0xf6, 0xff],
                    ansi: [
                        [0x3b, 0x42, 0x52],
                        [0xbf, 0x61, 0x6a],
                        [0xa3, 0xbe, 0x8c],
                        [0xeb, 0xcb, 0x8b],
                        [0x81, 0xa1, 0xc1],
                        [0xb4, 0x8e, 0xad],
                        [0x88, 0xc0, 0xd0],
                        [0xe5, 0xe9, 0xf0],
                        [0x4c, 0x56, 0x6a],
                        [0xbf, 0x61, 0x6a],
                        [0xa3, 0xbe, 0x8c],
                        [0xeb, 0xcb, 0x8b],
                        [0x81, 0xa1, 0xc1],
                        [0xb4, 0x8e, 0xad],
                        [0x8f, 0xbc, 0xbb],
                        [0xec, 0xef, 0xf4],
                    ],
                    cursor: Some([0xe5, 0xe9, 0xf0]),
                    cursor_text: Some([0x2e, 0x34, 0x40]),
                    cursor_stroke: Some([0x88, 0xc0, 0xd0]),
                    selection_foreground: Some([0x2e, 0x34, 0x40]),
                    selection_background: Some([0xe5, 0xe9, 0xf0]),
                }),
            },
            // Linear:终端段色表逐字节取自旧栈配色契约(附录 A 定稿值);
            // selection_background 是 rgba(accent, 0.28) 在终端底上的实色合成。
            Self::Linear => TermTheme {
                background: [0x0a, 0x0a, 0x0b],
                exact: Some(ExactTermColors {
                    foreground: [0xcf, 0xca, 0xc1],
                    ansi: [
                        [0x0a, 0x0a, 0x0b],
                        [0xd9, 0x70, 0x6b],
                        [0x93, 0xb5, 0x73],
                        [0xd6, 0xb2, 0x5e],
                        [0x7f, 0xa8, 0xe8],
                        [0xb4, 0x8c, 0xe0],
                        [0x6f, 0xbf, 0xc4],
                        [0xcf, 0xca, 0xc1],
                        [0x7d, 0x78, 0x71],
                        [0xe2, 0x87, 0x7f],
                        [0xa8, 0xc9, 0x8d],
                        [0xe3, 0xc6, 0x7f],
                        [0x9d, 0xbf, 0xee],
                        [0xc6, 0xa6, 0xe8],
                        [0x8d, 0xd0, 0xd4],
                        [0xf0, 0xed, 0xe8],
                    ],
                    cursor: Some([0x6e, 0x9f, 0xf2]),
                    cursor_text: Some([0x0a, 0x0a, 0x0b]),
                    cursor_stroke: Some([0x6e, 0x9f, 0xf2]),
                    selection_foreground: Some([0xf0, 0xed, 0xe8]),
                    selection_background: Some([38, 52, 76]),
                }),
            },
            fresh => themes::fresh_terminal(fresh),
        }
    }
}

/// 主题明确携带的终端色表。`None` 字段 = 主题未声明该值,调用方保留
/// 用户配置或宿主默认。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ExactTermColors {
    pub foreground: Rgb8,
    pub ansi: [Rgb8; 16],
    pub cursor: Option<Rgb8>,
    pub cursor_text: Option<Rgb8>,
    pub cursor_stroke: Option<Rgb8>,
    pub selection_foreground: Option<Rgb8>,
    pub selection_background: Option<Rgb8>,
}

/// 一个主题对终端色表的全部影响(仅暗色:无亮主题替换语义)。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TermTheme {
    pub background: Rgb8,
    pub exact: Option<ExactTermColors>,
}

// ---- 键域枚举族四件套:from_settings(宽容归一)/ settings_value(稳定写盘
// 值)/ 往返测试 / ALL+VALUES(GUI 枚举单源)。值域 = VALUES,别名不兼容——
// 零迁移原则下无历史拼写需要承接,新设置键一律按此形态落地。

settings_enum! {
    pub enum CursorShapeName {
        Block => "block",
        Beam => "beam",
        Underline => "underline",
        Hollow => "hollow",
    }
}

settings_enum! {
    #[derive(Default)]
    pub enum TabRevealName {
        #[default]
        Slide => "slide",
        Instant => "instant",
    }
}

settings_enum! {
    #[derive(Default)]
    pub enum DensityName {
        Compact => "compact",
        /// 规格默认档：紧凑、标准、宽松。
        #[default]
        Standard => "standard",
        Loose => "loose",
    }
}

settings_enum! {
    #[derive(Default)]
    pub enum NewTabPositionName {
        #[default]
        AfterCurrent => "after_current",
        End => "end",
    }
}

settings_enum! {
    #[derive(Default)]
    pub enum CellWidthModeName {
        #[default]
        Compact => "compact",
        Relaxed => "relaxed",
    }
}

settings_enum! {
    /// 侧栏版本控制视图的数据源:自动探测或只认 Git(SVN 档已裁)。
    #[derive(Default)]
    pub enum VcsDisplayName {
        #[default]
        Auto => "auto",
        Git => "git",
    }
}

settings_enum! {
    /// 终端 BEL(`^G`)的通知方式:关 / 闪烁 / 声音 / 两者。缺省两者——
    /// AI CLI 回合结束的可听提示默认开。
    #[derive(Default)]
    pub enum BellModeName {
        None => "none",
        Visual => "visual",
        Audible => "audible",
        #[default]
        Both => "both",
    }
}

impl BellModeName {
    pub fn visual(self) -> bool {
        matches!(self, Self::Visual | Self::Both)
    }

    pub fn audible(self) -> bool {
        matches!(self, Self::Audible | Self::Both)
    }
}

/// 新 UI 消费的运行时设置,单一权威大结构。`Option` 字段 None = 键未
/// 设置,调用方自选回退。
/// ConPTY 输入模式矩阵的设置段投影（域外段 `conpty_input_modes`）。
///
/// 字段语义与默认三态锚定在 `slterm_terminal`；本 crate 只按段形态做
/// 逐字段宽容读取，缺键与错类型回默认。设置页不暴露该段，只供终端启动链消费。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConptyInputModesSetting {
    pub inherit_cursor: bool,
    pub resize_quirk: bool,
    pub win32_input_mode: bool,
    pub passthrough_mode: bool,
}

impl Default for ConptyInputModesSetting {
    fn default() -> Self {
        Self {
            inherit_cursor: true,
            resize_quirk: true,
            win32_input_mode: true,
            passthrough_mode: false,
        }
    }
}

impl ConptyInputModesSetting {
    /// 域外段逐字段读取；缺段或非对象回默认三态。
    fn from_external(value: Option<&Value>) -> Self {
        let mut modes = Self::default();
        let Some(value) = value else {
            return modes;
        };
        if let Some(enabled) = value.get("inherit_cursor").and_then(Value::as_bool) {
            modes.inherit_cursor = enabled;
        }
        if let Some(enabled) = value.get("resize_quirk").and_then(Value::as_bool) {
            modes.resize_quirk = enabled;
        }
        if let Some(enabled) = value.get("win32_input_mode").and_then(Value::as_bool) {
            modes.win32_input_mode = enabled;
        }
        if let Some(enabled) = value.get("passthrough_mode").and_then(Value::as_bool) {
            modes.passthrough_mode = enabled;
        }
        modes
    }
}

#[derive(Clone)]
pub struct RuntimeSettings {
    pub language: LanguagePref,
    pub theme: ThemeName,
    pub font_family: Option<String>,
    pub font_family_cjk: Option<String>,
    /// 逻辑像素(设置页 spinner 与 Ctrl+滚轮持久化时已除 scale factor)。
    pub font_size_px: Option<f32>,
    /// 逻辑像素基准；实际字号 = 基准 × 界面缩放。
    pub editor_font_size_px: f32,
    /// 界面缩放百分比(整数 50–200)。
    pub ui_scale: f32,
    /// 默认开;Theme 档跟随主题 typography 声明。
    pub ligatures: Ligatures,
    pub cursor_shape: Option<CursorShapeName>,
    pub cursor_blink: Option<bool>,
    /// 平滑光标移动:显式 opt-in,默认关。
    pub cursor_motion: CursorMotion,
    pub copy_on_select: bool,
    /// 应用级 Document 自动保存；Editor、Markdown 与可编辑 Diff 共用。
    pub document_autosave: bool,
    /// Diff 共享编辑重算间隔（毫秒）；连续编辑按此窗口合并。
    pub diff_refresh_interval_ms: usize,
    /// 新建终端的历史容量上限;不动已打开会话。
    pub scrollback_lines: usize,
    /// 滚轮倍率;像素级触控板输入与此独立。
    pub scroll_speed: f32,
    pub focus_follows_mouse: Option<bool>,
    /// 非聚焦分屏压暗,默认开。
    pub dim_inactive_panes: bool,
    /// 裸 shell 风险粘贴确认:开 = 换行/提权命令/控制字符先确认。
    pub multiline_paste_confirm: bool,
    /// 活跃项目内的非聚焦终端是否可执行 OSC 52 写入；隐藏项目始终禁止。
    pub osc52_unfocused: bool,
    /// 标签页关闭按钮是否渲染:关 = 不渲染,仍可用中键关闭。
    pub tab_close_visible: bool,
    /// 新建本地终端是否写入 Windows 系统代理环境变量,默认关。
    pub terminal_proxy: bool,
    /// 新进程是否刷新注册表环境变量;关 = 继承启动进程环境。
    pub refresh_environment: bool,
    /// ConPTY 输入模式矩阵;缺段取终端默认三态。
    pub conpty_input_modes: ConptyInputModesSetting,
    /// 默认 shell 的原始 id 往返;解析归 `slterm_terminal` shell 检测层。
    pub shell: Option<String>,
    pub startup_directory: Option<String>,
    /// 全宽字形(CJK 等)bold run 用 Regular 字形(粗体提亮不加粗)。
    pub cjk_bold_regular: bool,
    pub tab_reveal: TabRevealName,
    pub density: DensityName,
    pub new_tab_position: NewTabPositionName,
    pub cell_width_mode: CellWidthModeName,
    /// 侧栏版本控制视图数据源(auto/git)。
    pub vcs_display: VcsDisplayName,
    /// 终端 BEL:关 / 闪烁 / 声音 / 两者(缺省两者)。
    pub bell: BellModeName,
    /// 应用内 AI 消息卡片;系统通知与终端/标签状态相互独立。
    pub ai_toasts: bool,
    /// 系统桌面通知总开关;只控制系统 toast,应用内错误仍显示。
    pub desktop_notifications: bool,
    /// 失焦时任务栏闪烁;与桌面通知独立判定。
    pub taskbar_flash: bool,
    /// 应用内卡片存活时长;Default = 不覆盖各类自带时长。
    pub notification_duration: NotificationDuration,
    /// 新会话欢迎屏 fastfetch(默认关:启动速度优先)。
    pub fetch: bool,
    /// 启动后检查 GitHub Releases;关闭时仍可手动检查。
    pub auto_check_updates: bool,
    /// 后台包下载开关;不授予安装权限。
    pub auto_download_updates: bool,
    pub keep_session: bool,
    pub restore_session: bool,
    pub resume_ai: bool,
    /// 常驻系统托盘图标。
    pub tray: bool,
    /// 托盘可用且启用时,首窗以隐藏形态启动。
    pub silent_start: bool,
    /// 开机启动;归壳层启动项消费。
    pub launch_at_login: bool,
    /// 终端背景覆盖色(设置页取色器写入,优先于主题背景)。
    pub background: Option<Rgb8>,
    /// 终端前景覆盖色;切主题时可由调用方清除以恢复主题内置前景。
    pub theme_foreground: Option<Rgb8>,
    pub panel_resize: bool,
}

impl RuntimeSettings {
    /// 逐键宽容解析:未知值回注册表默认、范围钳制、None = 未设置。
    pub fn from_raw(raw: &RawSettings) -> Self {
        Self {
            language: LanguagePref::from_settings(raw.value_or_default("language"))
                .unwrap_or_default(),
            theme: ThemeName::from_prompt_name(raw.value_or_default("theme")).unwrap_or_default(),
            font_family: raw.value("font_family").map(str::to_owned),
            font_family_cjk: raw.value("font_family_cjk").map(str::to_owned),
            font_size_px: raw.f32("font_size"),
            editor_font_size_px: raw
                .f32("editor_font_size")
                .map(|size| size.clamp(EDITOR_FONT_SIZE_MIN as f32, EDITOR_FONT_SIZE_MAX as f32))
                .unwrap_or(EDITOR_FONT_SIZE_DEFAULT),
            ui_scale: normalize_ui_scale(raw.f32_or_default("ui_scale")),
            ligatures: Ligatures::from_settings(raw.value_or_default("ligatures"))
                .unwrap_or_default(),
            cursor_shape: raw
                .value("cursor_shape")
                .and_then(CursorShapeName::from_settings),
            cursor_blink: raw.bool_on("cursor_blink"),
            cursor_motion: CursorMotion::from_settings(raw.value_or_default("cursor_motion"))
                .unwrap_or_default(),
            copy_on_select: raw.bool_or_default("copy_on_select"),
            document_autosave: raw.bool_or_default("document_autosave"),
            diff_refresh_interval_ms: raw
                .usize_or_default("diff_refresh_interval_ms")
                .clamp(MIN_DIFF_REFRESH_INTERVAL_MS, MAX_DIFF_REFRESH_INTERVAL_MS),
            scrollback_lines: raw.usize_or_default("scrollback_lines"),
            scroll_speed: normalize_scroll_speed(raw.f32_or_default("scroll_speed")),
            focus_follows_mouse: raw.bool_on("focus_follows_mouse"),
            dim_inactive_panes: raw.bool_or_default("dim_inactive_panes"),
            multiline_paste_confirm: raw.bool_or_default("multiline_paste_confirm"),
            osc52_unfocused: raw.bool_or_default("osc52_unfocused"),
            tab_close_visible: raw.bool_or_default("tab_close_visible"),
            terminal_proxy: raw.bool_or_default("terminal_proxy"),
            refresh_environment: raw.bool_or_default("refresh_environment"),
            conpty_input_modes: ConptyInputModesSetting::from_external(
                raw.external_value(keys::CONPTY_INPUT_MODES_SEGMENT),
            ),
            shell: raw.value("shell").map(str::to_owned),
            startup_directory: raw.value("startup_directory").map(str::to_owned),
            cjk_bold_regular: raw.bool_or_default("cjk_bold_regular"),
            tab_reveal: TabRevealName::from_settings(raw.value_or_default("tab_reveal"))
                .unwrap_or_default(),
            density: DensityName::from_settings(raw.value_or_default("density"))
                .unwrap_or_default(),
            new_tab_position: NewTabPositionName::from_settings(
                raw.value_or_default("new_tab_position"),
            )
            .unwrap_or_default(),
            cell_width_mode: CellWidthModeName::from_settings(
                raw.value_or_default("cell_width_mode"),
            )
            .unwrap_or_default(),
            vcs_display: VcsDisplayName::from_settings(raw.value_or_default("vcs_display"))
                .unwrap_or_default(),
            bell: BellModeName::from_settings(raw.value_or_default("bell")).unwrap_or_default(),
            ai_toasts: raw.bool_or_default("ai_toasts"),
            desktop_notifications: raw.bool_or_default("desktop_notifications"),
            taskbar_flash: raw.bool_or_default("taskbar_flash"),
            notification_duration: NotificationDuration::from_settings(
                raw.value_or_default("notification_duration"),
            )
            .unwrap_or_default(),
            fetch: raw.bool_or_default("fetch"),
            auto_check_updates: raw.bool_or_default("auto_check_updates"),
            auto_download_updates: raw.bool_or_default("auto_download_updates"),
            keep_session: raw.bool_or_default("keep_session"),
            restore_session: raw.bool_or_default("restore_session"),
            resume_ai: raw.bool_or_default("resume_ai"),
            tray: raw.bool_or_default("tray"),
            silent_start: raw.bool_or_default("silent_start"),
            launch_at_login: raw.bool_or_default("launch_at_login"),
            background: raw.value("background").and_then(parse_hex_rgb),
            theme_foreground: raw.value("theme_foreground").and_then(parse_hex_rgb),
            panel_resize: raw.bool_or_default("panel_resize"),
        }
    }
}

/// 解析 `#rgb` 或 `#rrggbb`;# 前缀可省,写盘统一六位小写。
/// 非 hex/长度错/含中文一律 None。
pub fn parse_hex_rgb(value: &str) -> Option<Rgb8> {
    let hex = value.trim();
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if !matches!(hex.len(), 3 | 6) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        return Some([r, g, b]);
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

#[cfg(test)]
mod core_purity_tests {}

#[cfg(test)]
mod runtime_settings_tests {
    use super::*;

    fn raw(text: &str) -> RawSettings {
        RawSettings::from_json_bytes(text.as_bytes())
    }

    #[test]
    fn wrong_typed_values_fall_back_per_key_without_poisoning_neighbors() {
        // 类型不符/越界 = 该项回默认,其余键不受影响;应用永不炸。
        let settings = RuntimeSettings::from_raw(&raw(r#"{
  "appearance": {
    "theme": 42,
    "font_size": "huge"
  },
  "interaction": {
    "bell": "loud",
    "cursor_blink": "yes"
  },
  "system": {
    "ai_toasts": "1"
  }
}"#));
        assert_eq!(settings.theme, ThemeName::Linear);
        assert_eq!(settings.font_size_px, None);
        assert_eq!(settings.bell, BellModeName::Both);
        assert_eq!(settings.cursor_blink, None, "字符串拼写不是合法布尔");
        assert!(settings.ai_toasts, "类型不符回默认开");
    }
}

#[cfg(test)]
mod enum_names_tests {
    use super::*;

    /// 枚举族四件套:from_settings 与 settings_value 互为逆运算,
    /// ALL 与 VALUES 同序对齐(GUI 枚举与写盘值单源)。
    macro_rules! assert_round_trip {
        ($ty:ty) => {{
            for (variant, value) in <$ty>::ALL.into_iter().zip(<$ty>::VALUES) {
                assert_eq!(variant.settings_value(), value);
                assert_eq!(<$ty>::from_settings(value), Some(variant));
                // 大小写与空白归一(设置文件可被手改)。
                assert_eq!(<$ty>::from_settings(&value.to_uppercase()), Some(variant));
            }
            assert_eq!(<$ty>::ALL.len(), <$ty>::VALUES.len());
        }};
    }

    #[test]
    fn every_key_domain_enum_round_trips_its_stable_values() {
        assert_round_trip!(CursorShapeName);
        assert_round_trip!(TabRevealName);
        assert_round_trip!(DensityName);
        assert_round_trip!(NewTabPositionName);
        assert_round_trip!(CellWidthModeName);
        assert_round_trip!(VcsDisplayName);
        assert_round_trip!(BellModeName);
        assert_round_trip!(CursorMotion);
        assert_round_trip!(Ligatures);
        assert_round_trip!(NotificationDuration);
        assert_round_trip!(AgentDisplayMode);
    }

    #[test]
    fn unknown_and_legacy_spellings_are_rejected() {
        // 值域 = VALUES 单源;历史别名/布尔拼写不兼容(零迁移)。
        assert_eq!(CursorShapeName::from_settings("bar"), None);
        assert_eq!(BellModeName::from_settings("off"), None);
        assert_eq!(BellModeName::from_settings("loud"), None);
        assert_eq!(VcsDisplayName::from_settings("svn"), None, "SVN 档已裁");
    }
}

#[cfg(test)]
mod hex_rgb_tests {}

#[cfg(test)]
mod term_theme_tests {}

#[cfg(test)]
mod persist_tests {}

#[cfg(test)]
mod write_validation_tests {
    use super::*;

    #[test]
    fn updates_reject_invalid_registered_values_and_external_shapes() {
        let raw = RawSettings::default().with_updates(&[
            ("copy_on_select", Value::String("true".into())),
            ("scroll_speed", Value::Number(f64::NAN)),
            ("theme", Value::String("Nord".into())),
            (
                keys::KEYBIND_SEGMENT,
                Value::Array(vec![Value::String("ctrl+x".into())]),
            ),
        ]);
        assert_eq!(
            raw.tree()
                .get("interaction")
                .and_then(|value| value.get("copy_on_select")),
            None
        );
        assert_eq!(raw.value("theme"), Some("Nord"));
        assert_eq!(raw.external_segment(keys::KEYBIND_SEGMENT), None);
        assert!(!update_is_valid(
            "copy_on_select",
            &Value::String("true".into())
        ));
        assert!(!update_is_valid("scroll_speed", &Value::Number(f64::NAN)));
        assert!(update_is_valid("scroll_speed", &Value::Number(1.0)));
        assert!(update_is_valid("copy_on_select", &Value::Null));
        assert!(update_is_valid(
            keys::BACKGROUND_TASKS_SEGMENT,
            &Value::Null
        ));
        assert!(update_is_valid(
            keys::CONPTY_INPUT_MODES_SEGMENT,
            &Value::Null
        ));
    }
}
