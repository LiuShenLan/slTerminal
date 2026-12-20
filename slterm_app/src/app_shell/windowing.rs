//! 开窗链：窗口选项、AppRoot 初始项目与首帧曝光。
//!
//! 单窗单实例；本模块不读取旧 session 或自行恢复布局。

pub(super) mod startup_geometry;

use std::sync::mpsc;

use gpui::{App, AppContext as _, Bounds, Size, WindowBounds, WindowOptions};

use super::ui_scale;
use gpui_component::{Root, TitleBar};

use super::SltermShellEvent;
use super::app_root::{AppRoot, AppRootServices};
use crate::brand;
use crate::platform::startup::first_frame;
use crate::platform::windows_integration::WindowsIntegration;
use slterm_path::CanonicalPath;
use slterm_workspace::PanelIdAllocator;

/// 把首选尺寸放进显示器可见区(居中);无显示器信息时交给调用方的
/// `Bounds::centered` 兜底。纯函数,回放用例直接断言。
fn fit_to_display(
    preferred: Size<gpui::Pixels>,
    visible: Option<Bounds<gpui::Pixels>>,
) -> Option<Bounds<gpui::Pixels>> {
    let visible = visible?;
    let fitted = preferred.min(&visible.size);
    Some(Bounds::new(
        gpui::point(
            visible.origin.x + (visible.size.width - fitted.width) / 2.0,
            visible.origin.y + (visible.size.height - fitted.height) / 2.0,
        ),
        fitted,
    ))
}

/// 启动窗口边界：优先恢复本机几何并夹回可见工作区，否则按终端网格定形。
fn startup_window_bounds(
    cx: &App,
    geometry: Option<crate::windowing::geometry::WindowGeometry>,
) -> WindowBounds {
    if let Some(geometry) = geometry {
        let visible = cx
            .displays()
            .iter()
            .map(|display| display.visible_bounds())
            .collect::<Vec<_>>();
        let primary = cx.primary_display().map(|display| display.visible_bounds());
        if let Some(bounds) =
            geometry.restored_bounds_with_min(&visible, primary, ui_scale::min_window_size())
        {
            return bounds;
        }
    }
    let fallback =
        startup_geometry::preferred_size(cx).unwrap_or_else(|| startup_geometry::fallback_size(cx));
    let preferred = fallback.max(&ui_scale::min_window_size());
    let bounds = fit_to_display(
        preferred,
        cx.primary_display().map(|display| display.visible_bounds()),
    )
    .unwrap_or_else(|| Bounds::centered(None, preferred, cx));
    WindowBounds::Windowed(bounds)
}

/// 窗口定形唯一函数：恢复几何经同一夹回规则后进入平台窗口。
pub(crate) fn workspace_window_options(
    cx: &App,
    focus: bool,
    geometry: Option<crate::windowing::geometry::WindowGeometry>,
) -> WindowOptions {
    let bounds = startup_window_bounds(cx, geometry);
    // 有效下限 = 缩放后下限与恢复后可用尺寸取小；工作区小于下限时以工作区为准。
    let effective_min = ui_scale::min_window_size().min(&bounds.get_bounds().size);
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(effective_min),
        titlebar: Some(TitleBar::title_bar_options()),
        app_id: Some(brand::WINDOWS_APP_ID.to_owned()),
        // 固定暗色不透明窗口：无背景材质、透明度与壁纸配置。
        window_background: gpui::WindowBackgroundAppearance::Opaque,
        focus,
        ..Default::default()
    }
}

/// 静默启动的窗口形态:不显示、不抢焦点。
///
/// 隐藏窗口不进入 present-then-show 链——该链只为「即将曝光」的窗口
/// 防首帧黑窗;托盘「显示」时 GPUI `activate_window` 消费首窗 placement
/// 完成曝光与前台化(facade 同路径)。
fn apply_start_hidden(options: &mut WindowOptions, start_hidden: bool) {
    if start_hidden {
        options.show = false;
        options.focus = false;
    }
}

fn should_open_initial_project(
    regular_start: bool,
    has_restored_projects: bool,
    recovery_failed: bool,
) -> bool {
    if regular_start {
        !recovery_failed && !has_restored_projects
    } else {
        true
    }
}

/// 前台只投递开放请求；发现记录的文件 I/O 由全局关闭工作线程执行。
fn request_instance_endpoint_open(client: super::global_close::GlobalCloseClient) {
    match client.open_instance_endpoint() {
        Ok(_) => {}
        Err(error) => log::warn!("single instance endpoint open request failed: {error:?}"),
    }
}

/// 启动链调一次的开窗入口：只消费进入 GPUI 前冻结的 Shell 与项目根。
/// 首个窗口的完整启动参数：开窗只消费这一份冻结输入。
pub(crate) struct InitialWindowSpec {
    pub(crate) shell_rx: mpsc::Receiver<SltermShellEvent>,
    /// 系统会话结束守卫与壳事件泵共用同一有界通道。
    pub(crate) shell_events: mpsc::SyncSender<SltermShellEvent>,
    pub(crate) initial_root: CanonicalPath,
    pub(crate) shell: CanonicalPath,
    pub(crate) services: AppRootServices,
    pub(crate) window_geometry: Option<crate::windowing::geometry::WindowGeometry>,
    pub(crate) start_hidden: bool,
    pub(crate) regular_start: bool,
}

/// 任一窗口（主窗、诊断窗）的图标设置；不依赖已发布的主窗 HWND。
pub(crate) fn apply_window_icon(window: &gpui::Window, windows: &dyn WindowsIntegration) {
    if let Err(error) = windows.set_window_icon(crate::windowing::focus::window_hwnd_for(window)) {
        log::warn!("窗口图标设置失败: {error}");
    }
}

pub(crate) fn open_initial_window(cx: &mut App, initial: InitialWindowSpec) {
    let InitialWindowSpec {
        shell_rx,
        shell_events,
        initial_root,
        shell,
        services,
        window_geometry,
        start_hidden,
        regular_start,
    } = initial;
    let mut options = workspace_window_options(cx, !start_hidden, window_geometry);
    apply_start_hidden(&mut options, start_hidden);
    // 首帧黑窗/半构窗口不曝光:先同步画一帧再 activate(first_frame 因果链)。
    // 静默窗口不曝光,defer_show 自然返回 false,不进 present-then-show。
    let deferred_show = first_frame::defer_show(&mut options);
    let instance_endpoint_client = services.global_close.clone();
    let windows_for_icon = services.windows.clone();
    let result = cx.open_window(options, move |window, cx| {
        window.set_window_title(brand::NAME);
        // HWND 发布单点:任务栏闪烁/进度经 facade 查询；票据随 AppRoot 销毁撤销。
        let window_hwnd_ticket = crate::windowing::focus::publish_window(window);
        apply_window_icon(window, windows_for_icon.as_ref());
        // 系统关机/注销取消本次会话结束并投递统一关闭链；保存完成后进程退出。
        if let Some(hwnd) = crate::windowing::focus::published_hwnd() {
            let session_events = shell_events.clone();
            if let Err(error) =
                crate::platform::session_end::install_session_end_guard(hwnd, move || {
                    crate::app_shell::try_send_shell_event(
                        &session_events,
                        SltermShellEvent::SessionEndRequested,
                        "session-end",
                    );
                })
            {
                log::warn!("系统会话结束守卫安装失败: {error}");
            }
            // 运行期缩放没有 GPUI 最小尺寸接口；由窗口消息子类持有动态下限。
            if let Err(error) = crate::platform::window_min_size::install(
                hwnd,
                crate::app_shell::ui_scale::min_window_size(),
            ) {
                log::warn!("窗口最小尺寸守卫安装失败: {error}");
            }
        }
        let root = cx.new(|cx| {
            AppRoot::new(
                PanelIdAllocator::new(1),
                shell,
                services,
                window_hwnd_ticket,
                cx,
            )
        });
        let close_root = root.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close_root
                .update(cx, |root, cx| {
                    matches!(
                        root.request_close(window, cx),
                        super::app_root::CloseRequestResult::Completed
                    )
                })
                .unwrap_or(true)
        });
        root.update(cx, |root, cx| {
            root.observe_focus(window, cx);
            root.observe_window_geometry(window, cx);
            root.restore_active_project(window, cx);
            let should_open_initial = should_open_initial_project(
                regular_start,
                !root.snapshot().registry().projects().is_empty(),
                root.project_snapshot_recovery_failed(),
            );
            if should_open_initial {
                root.open_initial_project(initial_root, window, cx);
            }
            if let Ok(executable) = std::env::current_exe()
                && let Some(directory) = executable.parent()
                && let Err(error) = root.open_build_directory_notice_at(directory, window, cx)
            {
                log::warn!("应用目录项目提示打开失败: {error:?}");
            }
            root.start_shell_event_pump(shell_rx, window.window_handle(), cx);
        });
        cx.new(|cx| Root::new(root, window, cx))
    });
    match result {
        Ok(handle) => {
            if deferred_show {
                first_frame::present_then_show(handle.into(), cx, move || {
                    request_instance_endpoint_open(instance_endpoint_client);
                });
            } else {
                // 静默窗口已装配事件泵但不曝光；无需等待首帧即可接收移交。
                request_instance_endpoint_open(instance_endpoint_client);
            }
        }
        Err(error) => {
            log::error!("failed to open main window: {error}");
            super::try_write_stderr(format_args!("failed to open main window: {error}"));
        }
    }
}

#[cfg(test)]
mod windowing_tests {
    use super::*;
    #[cfg(feature = "gpui-test-support")]
    use gpui::TestAppContext;
    use gpui::{px, size};

    /// 首选尺寸大于显示器时收进可见区。
    #[test]
    fn preferred_window_size_fits_the_display() {
        let display = Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(1000.0), px(600.0)));
        let bounds = fit_to_display(size(px(4000.0), px(3000.0)), Some(display)).unwrap();
        assert_eq!(bounds.size, display.size, "超屏尺寸收到显示器内");
    }

    /// 无显示器 DPI 回退也必须按终端网格与界面缩放定形，不退回 100% 常量。
    #[cfg(feature = "gpui-test-support")]
    #[gpui::test]
    fn fallback_size_scales_with_ui_scale_and_terminal_grid(cx: &mut TestAppContext) {
        crate::app_shell::ui_scale::apply_percent(100.0);
        let mut settings = crate::app_shell::config::Settings::default();
        cx.update(|cx| cx.set_global(settings.clone()));
        let base = cx.update(|cx| startup_geometry::fallback_size(cx));

        crate::app_shell::ui_scale::apply_percent(150.0);
        settings.ui_scale = 150.0;
        cx.update(|cx| cx.set_global(settings));
        let scaled = cx.update(|cx| startup_geometry::fallback_size(cx));

        assert!(
            scaled.width.as_f32() > base.width.as_f32() * 1.25
                && scaled.height.as_f32() > base.height.as_f32() * 1.25,
            "回退尺寸必须随界面缩放与有效字号同比放大: base={base:?}, scaled={scaled:?}"
        );
        assert!(scaled.width >= crate::app_shell::ui_scale::min_window_size().width);
        assert_ne!(scaled.width, gpui::px(1080.0));
        cx.update(|cx| {
            crate::app_shell::ui_scale::apply_percent(100.0);
            cx.set_global(crate::app_shell::config::Settings::default());
        });
    }

    /// 恢复几何必须夹到缩放后的下限，平台最小尺寸不得被旧恢复尺寸压低。
    #[cfg(feature = "gpui-test-support")]
    #[gpui::test]
    fn restored_geometry_clamps_to_the_scaled_minimum(cx: &mut TestAppContext) {
        crate::app_shell::ui_scale::apply_percent(200.0);
        let display = cx
            .update(|cx| cx.primary_display().map(|display| display.visible_bounds()))
            .expect("虚拟窗口必须存在主显示器");
        let geometry = crate::windowing::geometry::WindowGeometry::from_window(
            WindowBounds::Windowed(Bounds::new(
                gpui::point(px(10.0), px(10.0)),
                size(px(700.0), px(500.0)),
            )),
            Some(display),
        );
        let bounds = cx.update(|cx| startup_window_bounds(cx, Some(geometry)));
        let expected = ui_scale::min_window_size().min(&display.size);
        assert_eq!(
            bounds.get_bounds().size,
            expected,
            "恢复几何必须扩张到缩放后下限并按工作区夹取"
        );

        let options = cx.update(|cx| workspace_window_options(cx, false, Some(geometry)));
        assert_eq!(
            options.window_min_size,
            Some(expected),
            "平台最小尺寸必须等于缩放后的有效下限"
        );
        crate::app_shell::ui_scale::apply_percent(100.0);
    }

    /// 常规启动恢复既有项目，不额外打开 cwd；显式目录仍进入既有打开链。
    #[test]
    fn regular_start_does_not_open_cwd_over_restored_projects() {
        assert!(!should_open_initial_project(true, true, false));
        assert!(should_open_initial_project(true, false, false));
        assert!(should_open_initial_project(false, true, false));
        assert!(should_open_initial_project(false, false, false));
        assert!(!should_open_initial_project(true, false, true));
        assert!(should_open_initial_project(false, false, true));
    }

    /// 静默启动只改 `show`/`focus` 两轴,且不进入 present-then-show 链;
    /// 常规启动保持可视 + 聚焦形态(首帧纪律不变)。
    ///
    /// 这里把背景外观设为非默认值作为哨兵,验证 `apply_start_hidden`
    /// 只改 `show`/`focus`,不回写窗口其他选项。
    #[test]
    fn start_hidden_hides_the_window_and_skips_first_frame_present() {
        let mut hidden = WindowOptions {
            show: true,
            focus: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        apply_start_hidden(&mut hidden, true);
        assert!(!hidden.show, "静默启动不得显示窗口");
        assert!(!hidden.focus, "静默启动不得抢焦点");
        assert_eq!(
            hidden.window_background,
            gpui::WindowBackgroundAppearance::Transparent,
            "背景外观不得被静默启动改写"
        );
        assert!(
            !first_frame::defer_show(&mut hidden),
            "未曝光窗口不进入 present-then-show"
        );

        let mut visible = WindowOptions {
            show: true,
            focus: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        apply_start_hidden(&mut visible, false);
        assert!(visible.show && visible.focus, "常规启动形态不变");
        assert_eq!(
            visible.window_background,
            gpui::WindowBackgroundAppearance::Transparent
        );
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod input_lifecycle_tests {
    use std::{cell::Cell, ops::Range, rc::Rc};

    use gpui::{
        App, Bounds, Context, Entity, FocusHandle, InputHandler, IntoElement, ParentElement as _,
        Pixels, Point, Render, Styled as _, TestAppContext, UTF16Selection, Window, canvas, div,
    };

    struct InputView {
        focus_handle: FocusHandle,
        live_handlers: Rc<Cell<usize>>,
    }

    struct TrackedInputHandler {
        // 与 ElementInputHandler 相同，持有视图强句柄。
        _view: Entity<InputView>,
        live_handlers: Rc<Cell<usize>>,
    }

    impl Drop for TrackedInputHandler {
        fn drop(&mut self) {
            self.live_handlers
                .set(self.live_handlers.get().checked_sub(1).unwrap());
        }
    }

    impl Render for InputView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
            let focus_handle = self.focus_handle.clone();
            let live_handlers = self.live_handlers.clone();
            let view = cx.entity().clone();
            div().size_full().child(canvas(
                |_, _, _| {},
                move |_, _, window, cx| {
                    assert!(focus_handle.is_focused(window), "测试必须先聚焦输入视图");
                    live_handlers.set(live_handlers.get() + 1);
                    window.handle_input(
                        &focus_handle,
                        TrackedInputHandler {
                            _view: view.clone(),
                            live_handlers: live_handlers.clone(),
                        },
                        cx,
                    );
                },
            ))
        }
    }

    impl InputHandler for TrackedInputHandler {
        fn selected_text_range(
            &mut self,
            _ignore_disabled_input: bool,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Option<UTF16Selection> {
            None
        }

        fn marked_text_range(
            &mut self,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Option<Range<usize>> {
            None
        }

        fn text_for_range(
            &mut self,
            _range: Range<usize>,
            _adjusted_range: &mut Option<Range<usize>>,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Option<String> {
            None
        }

        fn replace_text_in_range(
            &mut self,
            _range: Option<Range<usize>>,
            _text: &str,
            _window: &mut Window,
            _cx: &mut App,
        ) {
        }

        fn replace_and_mark_text_in_range(
            &mut self,
            _range: Option<Range<usize>>,
            _text: &str,
            _selected_range: Option<Range<usize>>,
            _window: &mut Window,
            _cx: &mut App,
        ) {
        }

        fn unmark_text(&mut self, _window: &mut Window, _cx: &mut App) {}

        fn bounds_for_range(
            &mut self,
            _range: Range<usize>,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Option<Bounds<Pixels>> {
            None
        }

        fn character_index_for_point(
            &mut self,
            _point: Point<Pixels>,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Option<usize> {
            None
        }
    }

    /// 关窗标记返回时必须已释放输入处理器；不能等整个 Window 或平台
    /// 原生窗口稍后析构，否则真实 Windows 退出会先把强句柄报成泄漏。
    #[cfg(feature = "gpui-test-support")]
    #[gpui::test]
    fn remove_window_releases_focused_input_handler(cx: &mut TestAppContext) {
        let live_handlers = Rc::new(Cell::new(0));
        let window = cx.add_window(|window, cx| {
            let focus_handle = cx.focus_handle();
            window.focus(&focus_handle, cx);
            InputView {
                focus_handle,
                live_handlers: live_handlers.clone(),
            }
        });
        let weak = window.root(cx).unwrap().downgrade();
        cx.run_until_parked();
        assert!(live_handlers.get() > 0, "测试未注册输入处理器");

        window
            .update(cx, |_, window, _| {
                window.remove_window();
                assert_eq!(
                    live_handlers.get(),
                    0,
                    "remove_window 返回时仍持有输入处理器"
                );
            })
            .unwrap();

        weak.assert_released();
    }
}
