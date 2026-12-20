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
        .child(
            div()
                .id("nav-filter-clear")
                .debug_selector(|| "nav-filter-clear".to_owned())
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().foreground)
                .aria_label(language.text(Message::NavFilterClear))
                .hover(|element| element.bg(cx.theme().sidebar_hover_bg()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| view.nav_clear_filter(window, cx)),
                )
                .child(language.text(Message::NavFilterClear)),
        )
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
        let Some(root_handle) = self.root_handle.clone() else {
            return;
        };
        let window_handle = window.window_handle();
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = root_handle.update(cx, |root, cx| {
                    root.refresh_navigation_runtime(window, cx);
                });
            });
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

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_filter_input(&self) -> Option<gpui::Entity<InputState>> {
        self.nav
            .as_ref()
            .and_then(|runtime| runtime.filter.as_ref())
            .map(|filter| filter.input.clone())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_filter_query(&self) -> Option<&str> {
        self.nav
            .as_ref()
            .map(|runtime| runtime.filter_query.as_str())
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(super) fn nav_scroll_handle(&self) -> Option<gpui::ScrollHandle> {
        self.nav.as_ref().map(|runtime| runtime.scroll.clone())
    }
}

/// 导航刷新按钮：与 F5 同入口，只复核运行投影。
pub(super) fn nav_refresh_button(label: String, cx: &mut Context<'_, SideView>) -> AnyElement {
    div()
        .id("nav-refresh")
        .debug_selector(|| "nav-refresh".to_owned())
        .size(ui::px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .aria_label(label)
        .hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, window, cx| view.nav_refresh(window, cx)),
        )
        .child("⟳")
        .into_any_element()
}

pub(super) fn nav_add_button(
    label: String,
    adding: bool,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let _ = window;
    div()
        .id("nav-add-project")
        .debug_selector(|| "nav-add-project".to_owned())
        .size(ui::px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .aria_label(label)
        .when(adding, |button| button.opacity(0.45))
        .when(!adding, |button| {
            button.hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _, window, cx| {
                if view.nav.as_ref().is_some_and(|runtime| runtime.adding) {
                    return;
                }
                view.nav_start_add(window, cx);
            }),
        )
        .child("+")
        .into_any_element()
}

pub(super) fn nav_empty_state(
    language: crate::i18n::UiLanguage,
    adding: bool,
    window: &mut Window,
    cx: &mut Context<'_, SideView>,
) -> AnyElement {
    let _ = window;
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
        .child(
            div()
                .id("nav-empty-add")
                .debug_selector(|| "nav-empty-add".to_owned())
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().foreground)
                .cursor_pointer()
                .when(adding, |button| button.opacity(0.45))
                .when(!adding, |button| {
                    button.hover(|button| button.bg(cx.theme().sidebar_hover_bg()))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        if view.nav.as_ref().is_some_and(|runtime| runtime.adding) {
                            return;
                        }
                        view.nav_start_add(window, cx);
                    }),
                )
                .child(language.text(Message::SidebarNavAddProject)),
        )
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
