//! 设置页字段控件模型：注册表驱动、i18n 标签与选项值的单一映射。
//!
//! 字段目录与校验仍归 `slterm_settings::SettingsRegistry`；本表只增加页面
//! 归属、控件形态、显示范围与选项文案。键集合双向强等于注册表，缺控件或
//! 孤儿控件都由单元测试拦截。

use slterm_settings::SettingsKeyDef;
use slterm_settings::json::Value;
use slterm_settings::keys::SettingsValueType;

use crate::i18n::{Message, UiLanguage};
use crate::settings_state::SettingsPageId;

use super::command_registry::CommandId;
use super::keybind_config::KeybindConfig;

/// 一个选项的展示文案；`None` = 直接显示存储值（主题名、语言专名）。
pub(super) struct ChoiceOption {
    pub value: &'static str,
    pub label: Option<Message>,
}

const fn option(value: &'static str, label: Message) -> ChoiceOption {
    ChoiceOption {
        value,
        label: Some(label),
    }
}

const fn literal(value: &'static str) -> ChoiceOption {
    ChoiceOption { value, label: None }
}

/// 控件形态；数值范围是显示边界，注册表校验仍是最终闸门。
pub(super) enum SettingsControl {
    Toggle,
    Choice(&'static [ChoiceOption]),
    Stepper { min: f64, max: f64, step: f64 },
    Text,
    Color,
}

/// 页面内一个字段行。
pub(super) struct SettingsFieldUi {
    pub key: &'static str,
    pub page: SettingsPageId,
    pub section: Message,
    pub label: Message,
    pub description: Option<Message>,
    pub control: SettingsControl,
}

/// 界面缩放字段描述：列出缩放命令当前生效键位；全部解绑时使用无键位文案。
pub(super) fn ui_scale_description(language: UiLanguage, keybinds: &KeybindConfig) -> String {
    let shortcuts = [
        CommandId::ZoomUiIn,
        CommandId::ZoomUiOut,
        CommandId::ZoomUiReset,
    ]
    .into_iter()
    .filter_map(|id| keybinds.first_display_combo(id))
    .collect::<Vec<_>>()
    .join(" / ");
    if shortcuts.is_empty() {
        language
            .text(Message::SettingsAppearanceUiScaleDescriptionNoShortcut)
            .to_owned()
    } else {
        language.format(
            Message::SettingsAppearanceUiScaleDescription,
            &[("shortcuts", &shortcuts)],
        )
    }
}

/// 路径类文本字段的真实目标约束；注册表只校验类型与非空，语义在这里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathRule {
    /// 自定义 Shell：绝对路径且为 Windows 可执行文件。
    ShellExecutable,
    /// 启动目录：绝对路径且为真实目录。
    Directory,
    /// 背景图片：绝对路径且为真实文件。
    File,
}

/// 字段键 → 路径规则；非路径字段返回 `None`。
pub(super) fn path_rule(key: &str) -> Option<PathRule> {
    match key {
        "shell" => Some(PathRule::ShellExecutable),
        "startup_directory" => Some(PathRule::Directory),
        "background_image" => Some(PathRule::File),
        _ => None,
    }
}

/// 无需 I/O 的形状校验：绝对路径；Shell 还要求可执行扩展名。
/// 背景图允许空值表示「无壁纸」，其余路径字段仍必须非空。
pub(super) fn path_shape_ok(text: &str, rule: PathRule) -> bool {
    if text.trim().is_empty() {
        return matches!(rule, PathRule::File);
    }
    let path = std::path::Path::new(text);
    if !path.is_absolute() {
        return false;
    }
    match rule {
        PathRule::ShellExecutable => path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "exe" | "com" | "bat" | "cmd"
                )
            }),
        PathRule::Directory | PathRule::File => true,
    }
}

/// 真实目标校验；只允许在后台执行体调用。
pub(super) fn path_target_allowed(text: &str, rule: PathRule) -> bool {
    let Ok(metadata) = std::fs::metadata(text) else {
        return false;
    };
    match rule {
        PathRule::Directory => metadata.is_dir(),
        PathRule::ShellExecutable | PathRule::File => metadata.is_file(),
    }
}

/// 选项值 → 注册表类型对应的 JSON 值；数值型选项按字面量解析。
pub(super) fn typed_value(def: &SettingsKeyDef, option_value: &str) -> Value {
    match def.value_type {
        SettingsValueType::Boolean => Value::Bool(option_value == "true"),
        SettingsValueType::Integer => Value::from(
            option_value
                .parse::<usize>()
                .expect("控件选项必须是整数字面量"),
        ),
        SettingsValueType::Number => Value::Number(
            option_value
                .parse::<f64>()
                .expect("控件选项必须是数值字面量"),
        ),
        SettingsValueType::String => Value::String(option_value.to_owned()),
    }
}

const LANGUAGES: &[ChoiceOption] = &[
    option("system", Message::SettingsOptionsFollowSystem),
    option("zh-CN", Message::LanguageChineseSimplified),
    option("en-US", Message::LanguageEnglish),
];

const THEMES: &[ChoiceOption] = &[
    literal("Linear"),
    literal("BreezeDark"),
    literal("MintDark"),
    literal("Nord"),
    literal("CatppuccinMocha"),
    literal("CatppuccinFrappe"),
    literal("CatppuccinMacchiato"),
    literal("GlassDark"),
];

const BLUR_MODES: &[ChoiceOption] = &[
    option("none", Message::SettingsOptionsBlurNone),
    option("mica", Message::SettingsOptionsMica),
    option("mica-alt", Message::SettingsOptionsMicaAlt),
    option("aero", Message::SettingsOptionsAero),
    option("acrylic", Message::SettingsOptionsAcrylic),
];

const WALLPAPER_FITS: &[ChoiceOption] = &[
    option("fill", Message::SettingsAppearanceWallpaperFitFill),
    option("uniform", Message::SettingsAppearanceWallpaperFitUniform),
    option(
        "uniform_to_fill",
        Message::SettingsAppearanceWallpaperFitUniformToFill,
    ),
    option("none", Message::SettingsAppearanceWallpaperFitNone),
];

const WALLPAPER_ALIGNMENTS: &[ChoiceOption] = &[
    option("top-left", Message::SettingsAppearanceWallpaperAlignTopLeft),
    option("top", Message::SettingsAppearanceWallpaperAlignTop),
    option(
        "top-right",
        Message::SettingsAppearanceWallpaperAlignTopRight,
    ),
    option("left", Message::SettingsAppearanceWallpaperAlignLeft),
    option("center", Message::SettingsAppearanceWallpaperAlignCenter),
    option("right", Message::SettingsAppearanceWallpaperAlignRight),
    option(
        "bottom-left",
        Message::SettingsAppearanceWallpaperAlignBottomLeft,
    ),
    option("bottom", Message::SettingsAppearanceWallpaperAlignBottom),
    option(
        "bottom-right",
        Message::SettingsAppearanceWallpaperAlignBottomRight,
    ),
];

const LIGATURE_MODES: &[ChoiceOption] = &[
    option("on", Message::SettingsOptionsLigaturesOn),
    option("off", Message::SettingsOptionsLigaturesOff),
    option("theme", Message::SettingsOptionsFollowTheme),
];

const SCROLLBACK_LINES: &[ChoiceOption] = &[
    literal("1000"),
    literal("2000"),
    literal("5000"),
    literal("10000"),
    literal("20000"),
    literal("50000"),
    literal("100000"),
];

const BELL_MODES: &[ChoiceOption] = &[
    option("none", Message::SettingsOptionsBellOff),
    option("visual", Message::SettingsOptionsVisual),
    option("audible", Message::SettingsOptionsSound),
    option("both", Message::SettingsOptionsVisualSound),
];

const ACCEPT_KEYS: &[ChoiceOption] = &[
    option("right", Message::SettingsOptionsRightArrow),
    option("tab", Message::SettingsOptionsTab),
    option("both", Message::SettingsOptionsTabOrRight),
];

const COMPLETION_STYLES: &[ChoiceOption] = &[
    option("inline", Message::SettingsOptionsInline),
    option("popup", Message::SettingsOptionsPopup),
    option("hybrid", Message::SettingsOptionsHybrid),
];

const NOTIFICATION_DURATIONS: &[ChoiceOption] = &[
    option("default", Message::SettingsOptionsDurationDefault),
    option("short", Message::SettingsOptionsDurationShort),
    option("long", Message::SettingsOptionsDurationLong),
];

const fn field(
    key: &'static str,
    page: SettingsPageId,
    section: Message,
    label: Message,
    description: Option<Message>,
    control: SettingsControl,
) -> SettingsFieldUi {
    SettingsFieldUi {
        key,
        page,
        section,
        label,
        description,
        control,
    }
}

use SettingsControl::{Choice, Color, Stepper, Text, Toggle};

/// 全部页面字段；顺序即渲染顺序，同页相邻同 section 形成一个分组。
pub(super) static FIELDS: &[SettingsFieldUi] = &[
    // ---- Appearance：显示 / 字体 / 卡片几何 ----
    field(
        "theme",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceTheme,
        Some(Message::SettingsAppearanceThemeDescription),
        Choice(THEMES),
    ),
    field(
        "opacity",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceOpacity,
        Some(Message::SettingsAppearanceOpacityDescription),
        Stepper {
            min: 0.05,
            max: 1.0,
            step: 0.05,
        },
    ),
    field(
        "blur",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceBlur,
        None,
        Choice(BLUR_MODES),
    ),
    field(
        "background",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceBackgroundColor,
        None,
        Color,
    ),
    field(
        "theme_foreground",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceThemeForeground,
        None,
        Color,
    ),
    field(
        "background_image",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceWallpaperPath,
        Some(Message::SettingsAppearanceWallpaperPathDescription),
        Text,
    ),
    field(
        "background_image_opacity",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceWallpaperOpacity,
        Some(Message::SettingsAppearanceWallpaperOpacityDescription),
        Stepper {
            min: 0.0,
            max: 1.0,
            step: 0.05,
        },
    ),
    field(
        "background_image_fit",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceWallpaperFit,
        None,
        Choice(WALLPAPER_FITS),
    ),
    field(
        "background_image_alignment",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceWallpaperAlignment,
        None,
        Choice(WALLPAPER_ALIGNMENTS),
    ),
    field(
        "background_image_cover_chrome",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceWallpaperCoverChrome,
        Some(Message::SettingsAppearanceWallpaperCoverChromeDescription),
        Toggle,
    ),
    field(
        "font_family",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceFonts,
        Message::SettingsAppearanceFontFamily,
        Some(Message::SettingsAppearanceFontFamilyDescription),
        Text,
    ),
    field(
        "font_size",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceFonts,
        Message::SettingsAppearanceFontSize,
        Some(Message::SettingsAppearanceFontSizeDescription),
        Stepper {
            min: slterm_settings::EDITOR_FONT_SIZE_MIN,
            max: slterm_settings::EDITOR_FONT_SIZE_MAX,
            step: slterm_settings::EDITOR_FONT_SIZE_STEP,
        },
    ),
    field(
        "editor_font_size",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceFonts,
        Message::SettingsAppearanceEditorFontSize,
        Some(Message::SettingsAppearanceEditorFontSizeDescription),
        Stepper {
            min: slterm_settings::EDITOR_FONT_SIZE_MIN,
            max: slterm_settings::EDITOR_FONT_SIZE_MAX,
            step: slterm_settings::EDITOR_FONT_SIZE_STEP,
        },
    ),
    field(
        "ui_scale",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceDisplay,
        Message::SettingsAppearanceUiScale,
        Some(Message::SettingsAppearanceUiScaleDescription),
        Stepper {
            min: slterm_settings::UI_SCALE_MIN,
            max: slterm_settings::UI_SCALE_MAX,
            step: slterm_settings::UI_SCALE_STEP,
        },
    ),
    field(
        "ligatures",
        SettingsPageId::Appearance,
        Message::SettingsAppearanceFonts,
        Message::SettingsAppearanceLigatures,
        Some(Message::SettingsAppearanceLigaturesDescription),
        Choice(LIGATURE_MODES),
    ),
    field(
        "learn_commands",
        SettingsPageId::Terminal,
        Message::SettingsProfilesLearning,
        Message::SettingsProfilesLearnCommands,
        Some(Message::SettingsProfilesLearnCommandsDescription),
        Toggle,
    ),
    field(
        "learn_directories",
        SettingsPageId::Terminal,
        Message::SettingsProfilesLearning,
        Message::SettingsProfilesLearnDirectories,
        Some(Message::SettingsProfilesLearnDirectoriesDescription),
        Toggle,
    ),
    // ---- Scrolling ----
    field(
        "scrollback_lines",
        SettingsPageId::Terminal,
        Message::SettingsSidebarScrolling,
        Message::SettingsAppearanceScrollback,
        Some(Message::SettingsAppearanceScrollbackDescription),
        Choice(SCROLLBACK_LINES),
    ),
    field(
        "scroll_speed",
        SettingsPageId::Terminal,
        Message::SettingsSidebarScrolling,
        Message::SettingsAppearanceScrollSpeed,
        Some(Message::SettingsAppearanceScrollSpeedDescription),
        Stepper {
            min: 0.25,
            max: 4.0,
            step: 0.25,
        },
    ),
    // ---- Interaction：输入 / 光标 / 标签 ----
    field(
        "copy_on_select",
        SettingsPageId::Terminal,
        Message::SettingsInteractionMouse,
        Message::SettingsInteractionCopyOnSelect,
        None,
        Toggle,
    ),
    field(
        "multiline_paste_confirm",
        SettingsPageId::Terminal,
        Message::SettingsInteractionMouse,
        Message::SettingsInteractionPasteConfirm,
        Some(Message::SettingsInteractionPasteConfirmDescription),
        Toggle,
    ),
    field(
        "document_autosave",
        SettingsPageId::Terminal,
        Message::SettingsInteractionMouse,
        Message::SettingsInteractionDocumentAutosave,
        None,
        Toggle,
    ),
    field(
        "diff_refresh_interval_ms",
        SettingsPageId::Terminal,
        Message::SettingsInteractionMouse,
        Message::SettingsInteractionDiffRefresh,
        Some(Message::SettingsInteractionDiffRefreshDescription),
        Stepper {
            min: 100.0,
            max: 2_000.0,
            step: 100.0,
        },
    ),
    field(
        "osc52_unfocused",
        SettingsPageId::Terminal,
        Message::SettingsInteractionMouse,
        Message::SettingsInteractionOsc52Unfocused,
        None,
        Toggle,
    ),
    field(
        "cursor_blink",
        SettingsPageId::Terminal,
        Message::SettingsInteractionCursor,
        Message::SettingsInteractionCursorBlink,
        None,
        Toggle,
    ),
    field(
        "ghost",
        SettingsPageId::Terminal,
        Message::SettingsInteractionTabs,
        Message::SettingsProfilesGhost,
        None,
        Toggle,
    ),
    field(
        "completion_style",
        SettingsPageId::Terminal,
        Message::SettingsInteractionTabs,
        Message::SettingsProfilesCompletionStyle,
        None,
        Choice(COMPLETION_STYLES),
    ),
    field(
        "accept",
        SettingsPageId::Terminal,
        Message::SettingsInteractionTabs,
        Message::SettingsProfilesAccept,
        None,
        Choice(ACCEPT_KEYS),
    ),
    field(
        "bell",
        SettingsPageId::Terminal,
        Message::SettingsInteractionTabs,
        Message::SettingsProfilesBell,
        None,
        Choice(BELL_MODES),
    ),
    // ---- Session ----
    field(
        "shell",
        SettingsPageId::Terminal,
        Message::SettingsAdvancedSession,
        Message::SettingsAdvancedShell,
        None,
        Text,
    ),
    field(
        "startup_directory",
        SettingsPageId::Terminal,
        Message::SettingsAdvancedSession,
        Message::SettingsProfilesStartupDirectory,
        Some(Message::SettingsProfilesStartupDirectoryDescription),
        Text,
    ),
    field(
        "resume_ai",
        SettingsPageId::Terminal,
        Message::SettingsAdvancedSession,
        Message::SettingsAdvancedResumeAi,
        None,
        Toggle,
    ),
    field(
        "silent_start",
        SettingsPageId::Terminal,
        Message::SettingsProfilesStartup,
        Message::SettingsAdvancedSilentStart,
        Some(Message::SettingsAdvancedSilentStartTrayHint),
        Toggle,
    ),
    field(
        "launch_at_login",
        SettingsPageId::Terminal,
        Message::SettingsProfilesStartup,
        Message::SettingsAdvancedLaunchAtLogin,
        None,
        Toggle,
    ),
    // ---- System ----
    field(
        "language",
        SettingsPageId::Application,
        Message::SettingsLocalizationGroup,
        Message::SettingsLocalizationLanguage,
        Some(Message::SettingsLocalizationDescription),
        Choice(LANGUAGES),
    ),
    field(
        "terminal_proxy",
        SettingsPageId::Application,
        Message::SettingsAdvancedEnvironment,
        Message::SettingsAdvancedProxy,
        Some(Message::SettingsAdvancedProxyDescription),
        Toggle,
    ),
    field(
        "refresh_environment",
        SettingsPageId::Application,
        Message::SettingsAdvancedEnvironment,
        Message::SettingsProfilesRefreshEnvironment,
        Some(Message::SettingsProfilesRefreshEnvironmentDescription),
        Toggle,
    ),
    field(
        "tray",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsAdvancedTray,
        None,
        Toggle,
    ),
    field(
        "auto_check_updates",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsAdvancedCheckUpdates,
        None,
        Toggle,
    ),
    field(
        "auto_download_updates",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsAdvancedDownloadUpdates,
        Some(Message::SettingsAdvancedDownloadUpdatesDescription),
        Toggle,
    ),
    field(
        "desktop_notifications",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsProfilesDesktopNotifications,
        Some(Message::SettingsProfilesDesktopNotificationsDescription),
        Toggle,
    ),
    field(
        "taskbar_flash",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsProfilesTaskbarFlash,
        Some(Message::SettingsProfilesTaskbarFlashDescription),
        Toggle,
    ),
    field(
        "notification_duration",
        SettingsPageId::Application,
        Message::SettingsAdvancedUpdates,
        Message::SettingsProfilesNotificationDuration,
        Some(Message::SettingsProfilesNotificationDurationDescription),
        Choice(NOTIFICATION_DURATIONS),
    ),
];

/// 页面字段迭代器；顺序即静态表顺序。
pub(super) fn fields_for_page(
    page: SettingsPageId,
) -> impl Iterator<Item = &'static SettingsFieldUi> {
    FIELDS.iter().filter(move |field| field.page == page)
}

/// 全部字段当前值快照；调用方在 AppRoot 方法内直接读取 store，避免重入 lease。
pub(super) fn initial_field_values(
    raw: &slterm_settings::RawSettings,
) -> std::collections::BTreeMap<&'static str, Option<Value>> {
    let registry = slterm_settings::SettingsRegistry::new();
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

#[cfg(test)]
mod settings_control_tests {
    use std::collections::BTreeSet;

    use slterm_settings::SettingsRegistry;
    use slterm_settings::keys::{SettingsDomain, SettingsValueType};

    use super::{FIELDS, LANGUAGES, PathRule, SettingsControl, path_shape_ok};
    use crate::i18n::LanguagePreference;
    use crate::settings_state::SettingsPageId;

    fn displayed_keys() -> BTreeSet<&'static str> {
        let mut keys = BTreeSet::new();
        for page in [
            SettingsPageId::Appearance,
            SettingsPageId::Terminal,
            SettingsPageId::Application,
        ] {
            for field in super::fields_for_page(page) {
                assert!(
                    keys.insert(field.key),
                    "字段 {} 在多个页面重复出现",
                    field.key
                );
            }
        }
        keys
    }

    /// 宿主管理或已退休的键：不进标量字段行，但注册表仍保留旧值。
    /// 光标形状固定竖线、平滑移动不在行为真值内，旧键不再暴露。
    const EDITOR_MANAGED: [&str; 2] = ["cursor_shape", "cursor_motion"];

    /// 旧上游无消费点键：注册表保留旧值以兼容导入，设置页不再暴露。
    /// 界面字体与界面字号没有真实消费方；`restore_session` 与 `fetch` 的
    /// 会话／欢迎屏行为在本产品不存在，一并退休。
    const RETIRED: [&str; 15] = [
        "density",
        "cell_width_mode",
        "tab_reveal",
        "tab_close_visible",
        "cjk_bold_regular",
        "vcs_display",
        "font_family_cjk",
        "panel_resize",
        "new_tab_position",
        "focus_follows_mouse",
        "dim_inactive_panes",
        "keep_session",
        "restore_session",
        "fetch",
        "ai_toasts",
    ];

    /// 已从注册表彻底退休的界面字体/缩放与自定义主题键；导入按已知退役丢弃。
    const UNREGISTERED_RETIRED: [&str; 4] = [
        "ctrl_wheel_font_zoom",
        "ui_font_family",
        "ui_font_size",
        "custom_theme",
    ];

    /// 最终排除项与无消费点旧键不得出现在真实字段表。
    #[test]
    fn retired_and_excluded_fields_are_absent_from_the_settings_table() {
        const EXCLUDED: [&str; 5] = [
            "cursor_shape",
            "pane_card_radius",
            "pane_card_gutter",
            "pane_card_shadow",
            "pane_card_divider",
        ];
        for field in FIELDS {
            assert!(
                !EXCLUDED.contains(&field.key),
                "排除项 {} 不得出现在设置页字段表",
                field.key
            );
            assert!(
                !RETIRED.contains(&field.key),
                "无消费点旧键 {} 不得出现在设置页字段表",
                field.key
            );
        }
        let registry = SettingsRegistry::new();
        for key in RETIRED {
            assert!(
                registry.lookup(key).is_some(),
                "{key} 必须仍在注册表以兼容旧值"
            );
        }
        for key in UNREGISTERED_RETIRED {
            assert!(
                registry.lookup(key).is_none(),
                "{key} 已从注册表退休，不得重新登记"
            );
            assert!(
                slterm_settings::keys::is_retired(key),
                "{key} 必须登记为已知退役"
            );
        }
    }

    #[test]
    fn every_setting_field_in_displayed_domains_has_exactly_one_control() {
        let registry = SettingsRegistry::new();
        let expected: BTreeSet<&str> = registry
            .fields()
            .iter()
            .filter(|def| {
                matches!(
                    def.domain,
                    SettingsDomain::Appearance
                        | SettingsDomain::Scrolling
                        | SettingsDomain::Interaction
                        | SettingsDomain::Session
                        | SettingsDomain::System
                ) && !EDITOR_MANAGED.contains(&def.key)
                    && !RETIRED.contains(&def.key)
            })
            .map(|def| def.key)
            .collect();
        for key in EDITOR_MANAGED {
            assert!(registry.lookup(key).is_some(), "{key} 不在注册表");
        }
        assert_eq!(displayed_keys(), expected);
        assert_eq!(FIELDS.len(), expected.len());
    }

    #[test]
    fn choice_and_stepper_values_are_accepted_by_the_registry() {
        let registry = SettingsRegistry::new();
        for field in FIELDS {
            let def = registry
                .lookup(field.key)
                .unwrap_or_else(|| panic!("字段 {} 未在注册表登记", field.key));
            match &field.control {
                SettingsControl::Toggle => {
                    assert_eq!(def.value_type, SettingsValueType::Boolean, "{}", field.key)
                }
                SettingsControl::Text | SettingsControl::Color => {
                    assert_eq!(def.value_type, SettingsValueType::String, "{}", field.key)
                }
                SettingsControl::Choice(options) => {
                    assert!(!options.is_empty(), "{} 没有选项", field.key);
                    for option in *options {
                        let value = super::typed_value(def, option.value);
                        assert!(
                            registry.validate(field.key, &value) == Some(true),
                            "{} 的选项 {:?} 未通过校验",
                            field.key,
                            option.value
                        );
                    }
                }
                SettingsControl::Stepper { min, max, step } => {
                    assert!(min < max && *step > 0.0, "{} 的范围无效", field.key);
                    for value in [*min, *max] {
                        assert!(
                            registry
                                .validate(field.key, &slterm_settings::json::Value::Number(value))
                                == Some(true),
                            "{} 的边界 {value} 未通过校验",
                            field.key
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_label_and_section_is_translated_in_both_languages() {
        for language in [
            LanguagePreference::EnUs.resolved(),
            LanguagePreference::ZhCn.resolved(),
        ] {
            for field in FIELDS {
                assert!(!language.text(field.label).is_empty(), "{:?}", field.label);
                assert!(
                    !language.text(field.section).is_empty(),
                    "{:?}",
                    field.section
                );
                if let Some(description) = field.description {
                    assert!(!language.text(description).is_empty(), "{description:?}");
                }
                if let SettingsControl::Choice(options) = &field.control {
                    for option in *options {
                        if let Some(label) = option.label {
                            assert!(!language.text(label).is_empty(), "{label:?}");
                        } else {
                            assert!(!option.value.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn language_choices_use_native_names_not_storage_codes() {
        let labels = LANGUAGES
            .iter()
            .map(|option| {
                option
                    .label
                    .map(|message| LanguagePreference::EnUs.resolved().text(message))
                    .unwrap_or(option.value)
            })
            .collect::<Vec<_>>();
        assert_eq!(labels, ["Follow system", "简体中文", "English"]);
    }

    /// 背景图空值表示「无壁纸」；Shell 与启动目录仍必须非空绝对路径。
    #[test]
    fn blank_wallpaper_path_is_allowed_but_other_path_fields_are_not() {
        assert!(path_shape_ok("", PathRule::File));
        assert!(path_shape_ok("   ", PathRule::File));
        assert!(!path_shape_ok("", PathRule::ShellExecutable));
        assert!(!path_shape_ok("", PathRule::Directory));
    }

    #[test]
    fn theme_choices_match_the_builtin_catalog() {
        let field = FIELDS
            .iter()
            .find(|field| field.key == "theme")
            .expect("主题字段必须存在");
        let SettingsControl::Choice(options) = &field.control else {
            panic!("主题字段必须是选择控件");
        };
        let values: Vec<&str> = options.iter().map(|option| option.value).collect();
        assert_eq!(values, slterm_settings::ThemeName::BUILTIN_NAMES.to_vec());
    }
}
