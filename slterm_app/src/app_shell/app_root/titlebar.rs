//! 自绘窗口标题栏：项目级标题、拖拽区与原生最小化/最大化/关闭命中区。

use crate::app_shell::ui_scale as ui;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    WindowControlArea, div,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _};

use super::AppRoot;
use crate::brand;
use crate::i18n::Message;

/// 标题栏高度；内容区与窗口几何按此让位。
pub(crate) const TITLE_BAR_HEIGHT: f32 = 36.0;
const WINDOW_BUTTON_WIDTH: f32 = 38.0;
const WINDOW_BUTTON_HEIGHT: f32 = 26.0;

/// 窗口三钮命令；测试只记录，原生 Windows 由系统 NC 消息完成。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleBarCommand {
    Minimize,
    MaximizeToggle,
    Close,
}

/// 标题文本只到项目级；无项目时只显示品牌。
pub(super) fn titlebar_text(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("{} — {project}", brand::NAME),
        None => brand::NAME.to_owned(),
    }
}

impl AppRoot {
    /// 标题栏每帧读取最大化态，系统路径触发的还原/最大化同一帧反映。
    pub(super) fn render_titlebar(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let project = self
            .snapshot
            .registry()
            .active()
            .and_then(|id| self.snapshot.registry().project(id))
            .map(|project| project.display_name());
        let title = titlebar_text(project);
        // 有项目时提供完整标题 tooltip：中间标题至少被品牌前缀占据宽度。
        let title_tooltip = project.map(|_| title.clone());
        let maximized = window.is_maximized();
        let native_controls = cfg!(windows);
        let draw_controls = !cfg!(windows) || cfg!(all(test, feature = "gpui-test-support"));
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let minimize_label = language.text(Message::WindowMinimize).to_string();
        let maximize_label = if maximized {
            language.text(Message::WindowRestore)
        } else {
            language.text(Message::WindowMaximize)
        }
        .to_string();
        let close_label = language.text(Message::WindowClose).to_string();
        let max_icon = if maximized {
            IconName::WindowRestore
        } else {
            IconName::WindowMaximize
        };

        div()
            .id("titlebar")
            .debug_selector(|| "titlebar".to_owned())
            .h(crate::app_shell::ui_scale::px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .bg(cx.theme().title_bar)
            .border_b_1()
            .border_color(cx.theme().title_bar_border)
            .text_size(ui::px(12.0))
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .h_full()
                    .pl(ui::px(12.0))
                    .pr(ui::px(10.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(ui::px(8.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        gpui::img("icons/app-icon.png")
                            .w(ui::px(16.0))
                            .h(ui::px(16.0))
                            .rounded(ui::px(4.0))
                            .flex_none(),
                    )
                    .child(brand::NAME),
            )
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .debug_selector(|| "titlebar-drag".to_owned())
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, window, cx| {
                            this.request_titlebar_system_menu(window, cx);
                        }),
                    )
                    .child(
                        div()
                            .id("titlebar-title")
                            .debug_selector(|| "titlebar-title".to_owned())
                            .min_w_0()
                            .truncate()
                            .when_some(title_tooltip, |element, tooltip| {
                                element.tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(tooltip.clone())
                                        .build(window, cx)
                                })
                            })
                            .child(title),
                    ),
            )
            .child(
                div()
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(ui::px(2.0))
                    .pr(ui::px(8.0))
                    .child(title_bar_button(
                        TitleBarCommand::Minimize,
                        "titlebar-min",
                        &minimize_label,
                        WindowControlArea::Min,
                        IconName::WindowMinimize,
                        false,
                        native_controls,
                        draw_controls,
                        cx,
                    ))
                    .child(title_bar_button(
                        TitleBarCommand::MaximizeToggle,
                        "titlebar-max",
                        &maximize_label,
                        WindowControlArea::Max,
                        max_icon,
                        false,
                        native_controls,
                        draw_controls,
                        cx,
                    ))
                    .child(title_bar_button(
                        TitleBarCommand::Close,
                        "titlebar-close",
                        &close_label,
                        WindowControlArea::Close,
                        IconName::WindowClose,
                        true,
                        native_controls,
                        draw_controls,
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn request_titlebar_system_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        #[cfg(all(test, feature = "gpui-test-support"))]
        {
            let _ = window;
            self.titlebar_system_menu_requests += 1;
            cx.notify();
        }
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        {
            let _ = (window, cx);
            if let Some(hwnd) = crate::windowing::focus::published_hwnd() {
                crate::platform::window_menu::show_at_cursor(hwnd);
            }
        }
    }

    fn apply_titlebar_command(
        &mut self,
        command: TitleBarCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        #[cfg(all(test, feature = "gpui-test-support"))]
        {
            let _ = window;
            self.titlebar_commands.push(command);
            cx.notify();
        }
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        {
            match command {
                TitleBarCommand::Minimize => window.minimize_window(),
                // Windows 生产只走原生控制区；其他平台由 GPUI 最大化。
                TitleBarCommand::MaximizeToggle => window.zoom_window(),
                TitleBarCommand::Close => {
                    let _ = self.request_close(window, cx);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn title_bar_button(
    command: TitleBarCommand,
    id: &'static str,
    label: &str,
    area: WindowControlArea,
    icon: IconName,
    is_close: bool,
    native_controls: bool,
    draw_controls: bool,
    cx: &mut Context<'_, AppRoot>,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = if is_close {
        cx.theme().danger
    } else {
        cx.theme().secondary_hover
    };
    let hover_fg = if is_close {
        cx.theme().danger_foreground
    } else {
        cx.theme().foreground
    };
    let idle_fg = cx.theme().muted_foreground;
    div()
        .id(SharedString::from(id))
        .debug_selector(move || id.to_owned())
        .w(ui::px(WINDOW_BUTTON_WIDTH))
        .h(ui::px(WINDOW_BUTTON_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(ui::px(4.0))
        .cursor_pointer()
        .text_color(idle_fg)
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .when(native_controls, |button| button.window_control_area(area))
        .when(draw_controls, |button| {
            button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.apply_titlebar_command(command, window, cx);
            }))
        })
        .child(Icon::new(icon).small())
        .aria_label(label.to_owned())
}
