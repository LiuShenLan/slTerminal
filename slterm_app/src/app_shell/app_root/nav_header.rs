//! 导航过滤：过滤输入、查询收敛与 typed 空态；只作用于展示与命中。

use crate::app_shell::theme::SidebarColors as _;
use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, InputState};
use slterm_workspace::SideViewId;

use super::command_registry::CommandId;
use super::keybind_config::current_keybinds;
use super::side_view::SideView;
use crate::i18n::Message;

/// 头部过滤框实体；订阅随导航实例释放。
pub(super) struct NavFilterState {
    pub(super) input: gpui::Entity<InputState>,
    _change: Subscription,
}

/// 过滤匹配：项目名大小写不敏感包含；空查询匹配全部。
pub(super) fn nav_row_matches(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query)
}

fn nav_header_button(
    id: &'static str,
    label: String,
    glyph: &'static str,
    disabled: bool,
    cx: &mut Context<'_, SideView>,
    on_click: impl Fn(&mut SideView, &mut Window, &mut Context<'_, SideView>) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(ui::px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .aria_label(label)
        .when(disabled, |button| button.opacity(0.45))
        .when(!disabled, |button| {
            button.hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| on_click(view, window, cx)),
        )
        .child(glyph)
        .into_any_element()
}

fn nav_empty_action(
    id: &'static str,
    label: &'static str,
    aria: Option<&'static str>,
    disabled: bool,
    cx: &mut Context<'_, SideView>,
    on_click: impl Fn(&mut SideView, &mut Window, &mut Context<'_, SideView>) + 'static,
) -> AnyElement {
    let mut button = div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().foreground)
        .cursor_pointer()
        .when(disabled, |button| button.opacity(0.45))
        .when(!disabled, |button| {
            button.hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| on_click(view, window, cx)),
        )
        .child(label);
    if let Some(aria) = aria {
        button = button.aria_label(aria);
    }
    button.into_any_element()
}

pub(super) fn nav_filter_empty_state(
    language: crate::i18n::UiLanguage,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    super::sidebar_ui::empty_state_container(cx)
        .id("nav-filter-empty")
        .debug_selector(|| "nav-filter-empty".to_owned())
        .child(super::sidebar_ui::empty_state_icon_element(
            SideViewId::Nav,
            cx,
        ))
        .child(language.text(Message::SidebarNavFilterEmpty))
        .child(nav_empty_action(
            "nav-filter-clear",
            language.text(Message::NavFilterClear),
            Some(language.text(Message::NavFilterClear)),
            false,
            cx,
            |view, window, cx| view.nav_clear_filter(window, cx),
        ))
        .into_any_element()
}

impl SideView {
    /// 清除导航过滤：输入框与查询同步复位，不关闭视图。
    pub(super) fn nav_clear_filter(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let input = self
            .nav
            .as_ref()
            .and_then(|runtime| runtime.filter.as_ref())
            .map(|filter| filter.input.clone());
        if let Some(input) = input {
            input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
        }
        self.nav_set_filter(String::new(), cx);
    }
}

impl SideView {
    /// 导航刷新：F5 与头部按钮共用同一入口，只复核运行态不重建视图。
    pub(super) fn nav_refresh(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.defer_root_action(window, cx, |root, window, cx| {
            root.refresh_navigation_runtime(window, cx);
        });
    }

    /// 过滤输入框只在导航实例存活期间创建一次；变化只改展示查询。
    pub(super) fn ensure_nav_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(runtime) = self.nav.as_ref() else {
            return;
        };
        if runtime.filter.is_some() {
            return;
        }
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let placeholder = language
            .text(Message::SidebarNavFilterPlaceholder)
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let change = cx.subscribe_in(&input, window, |view, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                view.nav_set_filter(input.read(cx).value().to_string(), cx);
            }
        });
        if let Some(runtime) = self.nav.as_mut() {
            runtime.filter = Some(NavFilterState {
                input,
                _change: change,
            });
        }
    }

    /// 过滤只更新展示查询；隐藏选中的重命名草稿并请求活动行 reveal。
    pub(super) fn nav_set_filter(&mut self, query: String, cx: &mut Context<'_, Self>) {
        let hide_rename = {
            let Some(runtime) = self.nav.as_mut() else {
                return;
            };
            if runtime.filter_query == query {
                return;
            }
            runtime.filter_query = query;
            runtime.scroll_active = true;
            let normalized = runtime.filter_query.trim().to_lowercase();
            let rename_visible = runtime.rename.as_ref().is_some_and(|rename| {
                runtime.projects.iter().any(|row| {
                    row.id == rename.project_id && nav_row_matches(&row.display_name, &normalized)
                })
            });
            !rename_visible
        };
        if hide_rename {
            self.nav_cancel_rename(cx);
        } else {
            cx.notify();
        }
        self.nav_prune_focus(cx);
    }
}

/// 导航刷新按钮：与 F5 同入口，只复核运行投影。
pub(super) fn nav_refresh_button(label: String, cx: &mut Context<'_, SideView>) -> AnyElement {
    nav_header_button(
        "nav-refresh",
        label,
        "⟳",
        false,
        cx,
        |view, window, cx| {
            view.nav_refresh(window, cx);
        },
    )
}

pub(super) fn nav_add_button(
    label: String,
    adding: bool,
    _window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    nav_header_button(
        "nav-add-project",
        label,
        "+",
        adding,
        cx,
        |view, window, cx| {
            if view.nav.as_ref().is_some_and(|runtime| runtime.adding) {
                return;
            }
            view.nav_start_add(window, cx);
        },
    )
}

pub(super) fn nav_empty_state(
    language: crate::i18n::UiLanguage,
    adding: bool,
    _window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let hint = current_keybinds(cx)
        .first_display_combo(CommandId::AddProject)
        .map(|combo| language.format(Message::SidebarNavAddProjectHint, &[("shortcut", &combo)]));
    super::sidebar_ui::empty_state_container(cx)
        .id("nav-empty")
        .debug_selector(|| "nav-empty".to_owned())
        .child(super::sidebar_ui::empty_state_icon_element(
            SideViewId::Nav,
            cx,
        ))
        .child(language.text(Message::SidebarNavEmptyProjects))
        .child(nav_empty_action(
            "nav-empty-add",
            language.text(Message::SidebarNavAddProject),
            None,
            adding,
            cx,
            |view, window, cx| {
                if view.nav.as_ref().is_some_and(|runtime| runtime.adding) {
                    return;
                }
                view.nav_start_add(window, cx);
            },
        ))
        .when_some(hint, |container, hint| {
            container.child(
                div()
                    .debug_selector(|| "nav-empty-hint".to_owned())
                    .text_xs()
                    .child(hint),
            )
        })
        .into_any_element()
}
