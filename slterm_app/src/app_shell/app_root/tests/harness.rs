//! 共享窗口测试脚手架：真实窗口根、历史视图入口与左键命中。

use super::*;

/// 注入目录选择端口并保留真实项目路径解析：重定位生产入口专用。
pub(super) fn open_root_with_windows(
    cx: &mut TestAppContext,
    persistence: AppRootPersistence,
    windows: std::sync::Arc<dyn crate::platform::windows_integration::WindowsIntegration>,
) -> (Entity<AppRoot>, VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::notify::reset_in_app_notices_for_test();
        cx.set_global(crate::app_shell::config::Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
        crate::app_shell::app_root::keymap::register(cx);
        crate::app_shell::text_view::init(cx);
    });
    let mut slot = None;
    let window = cx.open_window(
        cx.update(|cx| gpui::Bounds::maximized(None, cx).size),
        |window, cx| {
            let root = cx.new(|cx| {
                let mut root = AppRoot::with_launcher(
                    PanelIdAllocator::new(1),
                    path("C:/Program Files/PowerShell/7/pwsh.exe"),
                    Box::new(FakeLauncher {
                        state: Rc::new(RefCell::new(LauncherState::default())),
                    }),
                    persistence,
                    None,
                    AppRootPorts {
                        windows,
                        hooks_exit: None,
                    },
                    slterm_settings::RawSettings::default(),
                    cx,
                );
                root.replace_agent_global_dirs_for_test(Vec::new());
                root.project_paths =
                    Arc::new(crate::platform::project_paths::SystemProjectPathResolver);
                root
            });
            let close_root = root.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                close_root
                    .update(cx, |root, cx| {
                        matches!(
                            root.request_close(window, cx),
                            CloseRequestResult::Completed
                        )
                    })
                    .unwrap_or(true)
            });
            root.update(cx, |root, cx| {
                root.observe_focus(window, cx);
                root.restore_active_project(window, cx);
            });
            slot = Some(root.clone());
            Root::new(root, window, cx)
        },
    );
    let window = VisualTestContext::from_window(window.into(), cx);
    (slot.unwrap(), window)
}

pub(super) fn open_agent_history(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.update(|window, cx| {
        let _ = root.update(cx, |root, cx| {
            root.activate_side_view(SideViewId::AgentHistory, window, cx)
        });
    });
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::AgentHistory)
            .cloned()
            .unwrap()
    })
}

/// 隔离对话框按真实左键命中控件，覆盖按钮路由而不是直达处理器。
pub(super) fn click_selector(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少界面元素 {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    draw_frame(window);
}

pub(super) fn group_selector(id: &str) -> &'static str {
    Box::leak(format!("app-root-group-{id}").into_boxed_str())
}

pub(super) fn terminal_selector(id: &str) -> &'static str {
    Box::leak(format!("app-root-terminal-{id}").into_boxed_str())
}
