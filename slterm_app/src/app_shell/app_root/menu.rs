//! 应用级弹出菜单条目模型与唯一 `PopupMenu` 构建器。
//!
//! 视图只提交条目；可用态、禁用原因、捷径文案、勾选、危险色、分隔符与点击回调
//! 挂接统一在此收敛。启用项不携带原因，禁用项不得携带点击回调。

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Entity, FocusHandle, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use super::command_registry::CommandId;
use super::keybind_config::KeybindConfig;
use super::menu_shortcuts::shortcut_label;
use crate::i18n::{Message, UiLanguage};

/// 条目主文案：静态文案使用 typed i18n，动态文案允许受控 `SharedString`。
#[derive(Clone, Debug)]
pub(super) enum MenuLabel {
    Message(Message),
    Text(SharedString),
}

impl MenuLabel {
    fn resolve(
        &self,
        language: UiLanguage,
        keybinds: &KeybindConfig,
        shortcut: Option<CommandId>,
    ) -> SharedString {
        match self {
            Self::Message(message) => shortcut.map_or_else(
                || SharedString::from(language.text(*message)),
                |command| shortcut_label(language, *message, keybinds, command),
            ),
            Self::Text(text) => {
                debug_assert!(shortcut.is_none(), "动态菜单文案不得携带命令快捷键");
                text.clone()
            }
        }
    }
}

impl From<Message> for MenuLabel {
    fn from(message: Message) -> Self {
        Self::Message(message)
    }
}

impl From<SharedString> for MenuLabel {
    fn from(text: SharedString) -> Self {
        Self::Text(text)
    }
}

impl From<String> for MenuLabel {
    fn from(text: String) -> Self {
        Self::Text(SharedString::from(text))
    }
}

/// 条目的封闭可用态：启用不携带原因，禁用必须给出原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuAvailability {
    Available,
    Unavailable(Message),
}

pub(super) type MenuAction = Box<dyn Fn(&mut Window, &mut App)>;
type MenuBeforeAction = Rc<dyn Fn(&mut Window, &mut App)>;

enum MenuEntryKind {
    Action {
        label: MenuLabel,
        debug: SharedString,
        on_click: MenuAction,
    },
    Unavailable {
        label: MenuLabel,
        debug: SharedString,
        reason: Message,
    },
    Separator,
}

/// 共享菜单条目：视图只声明文案、调试选择器、可用态与动作。
pub(super) struct MenuEntry {
    kind: MenuEntryKind,
    danger: bool,
    checked: bool,
    shortcut: Option<CommandId>,
}

impl MenuEntry {
    /// 始终可用的动作条目。
    pub(super) fn new(
        label: impl Into<MenuLabel>,
        debug: impl Into<SharedString>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            kind: MenuEntryKind::Action {
                label: label.into(),
                debug: debug.into(),
                on_click: Box::new(on_click),
            },
            danger: false,
            checked: false,
            shortcut: None,
        }
    }

    /// 由策略结果决定可用态；不可用时丢弃回调且不挂接点击。
    pub(super) fn with_availability(
        availability: MenuAvailability,
        label: impl Into<MenuLabel>,
        debug: impl Into<SharedString>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        match availability {
            MenuAvailability::Available => Self::new(label, debug, on_click),
            MenuAvailability::Unavailable(reason) => Self::unavailable(label, debug, reason),
        }
    }

    /// 静态禁用条目：只携带原因，不持有回调。
    pub(super) fn unavailable(
        label: impl Into<MenuLabel>,
        debug: impl Into<SharedString>,
        reason: Message,
    ) -> Self {
        Self {
            kind: MenuEntryKind::Unavailable {
                label: label.into(),
                debug: debug.into(),
                reason,
            },
            danger: false,
            checked: false,
            shortcut: None,
        }
    }

    pub(super) fn separator() -> Self {
        Self {
            kind: MenuEntryKind::Separator,
            danger: false,
            checked: false,
            shortcut: None,
        }
    }

    pub(super) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(super) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub(super) fn shortcut(mut self, command: CommandId) -> Self {
        self.shortcut = Some(command);
        self
    }

    fn into_popup_item(
        self,
        language: UiLanguage,
        keybinds: &KeybindConfig,
        before_action: Option<MenuBeforeAction>,
    ) -> Option<PopupMenuItem> {
        let Self {
            kind,
            danger,
            checked,
            shortcut,
        } = self;
        match kind {
            MenuEntryKind::Separator => None,
            MenuEntryKind::Action {
                label,
                debug,
                on_click,
            } => {
                let text = label.resolve(language, keybinds, shortcut);
                let handler = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    if let Some(before_action) = before_action.as_ref() {
                        before_action(window, cx);
                    }
                    on_click(window, cx);
                };
                Some(
                    PopupMenuItem::element(render_entry(text, debug, None, danger))
                        .checked(checked)
                        .on_click(handler),
                )
            }
            MenuEntryKind::Unavailable {
                label,
                debug,
                reason,
            } => {
                let text = label.resolve(language, keybinds, shortcut);
                let reason = SharedString::from(language.text(reason));
                Some(
                    PopupMenuItem::element(render_entry(text, debug, Some(reason), false))
                        .checked(checked)
                        .disabled(true),
                )
            }
        }
    }
}

fn render_entry(
    text: SharedString,
    debug: SharedString,
    reason: Option<SharedString>,
    danger: bool,
) -> impl Fn(&mut Window, &mut App) -> AnyElement + 'static {
    move |_, cx| {
        let theme = cx.theme();
        let aria = text.to_string();
        let debug_selector = debug.clone();
        let mut item = div()
            .id(debug.clone())
            .aria_label(aria)
            .debug_selector(move || debug_selector.to_string())
            .flex()
            .flex_col()
            .gap_0p5();
        if danger {
            item = item.text_color(theme.danger);
        }
        item = item.child(div().child(text.clone()));
        if let Some(reason) = reason.as_ref() {
            let reason_id = format!("{debug}-reason");
            item = item.child(
                div()
                    .debug_selector(move || reason_id)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(reason.clone()),
            );
        }
        item.into_any_element()
    }
}

/// 菜单表面选项：滚动、动作上下文与动作前收合由菜单所有者声明。
#[derive(Default)]
pub(super) struct MenuSurface {
    scrollable: bool,
    action_context: Option<FocusHandle>,
    before_action: Option<MenuBeforeAction>,
}

impl MenuSurface {
    pub(super) fn scrollable(mut self) -> Self {
        self.scrollable = true;
        self
    }

    pub(super) fn action_context(mut self, handle: Option<FocusHandle>) -> Self {
        self.action_context = handle;
        self
    }

    pub(super) fn before_action(
        mut self,
        action: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.before_action = Some(Rc::new(action));
        self
    }
}

/// 全部应用内 `PopupMenu` 的唯一构造入口。
pub(super) fn build_popup_menu(
    window: &mut Window,
    cx: &mut App,
    language: UiLanguage,
    keybinds: &KeybindConfig,
    surface: MenuSurface,
    entries: Vec<MenuEntry>,
) -> Entity<PopupMenu> {
    let MenuSurface {
        scrollable,
        action_context,
        before_action,
    } = surface;
    PopupMenu::build(window, cx, |mut menu, _, _| {
        if scrollable {
            menu = menu.scrollable(true);
        }
        if let Some(context) = action_context {
            menu = menu.action_context(context);
        }
        for entry in entries {
            if let Some(item) = entry.into_popup_item(language, keybinds, before_action.clone()) {
                menu = menu.item(item);
            } else {
                menu = menu.separator();
            }
        }
        menu
    })
}
