//! 无项目设置浮层与二级对话框的层序测试。

use super::settings_pages::{focus_workspace, open_settings};
use super::*;

/// 浮层内打开的二级对话框必须在浮层之上并可交互。
#[gpui::test]
fn settings_overlay_keeps_secondary_dialogs_above_itself(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_some()),
        "无项目必须创建应用级设置浮层"
    );
    let page = window.debug_bounds("settings-page-appearance").unwrap();
    window.simulate_click(page.center(), Modifiers::default());
    draw_frame(&mut window);
    let open = window.debug_bounds("settings-open-theme-library").unwrap();
    window.simulate_click(open.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("theme-library-dialog").is_some(),
        "主题库对话框必须渲染"
    );
    assert!(
        window.debug_bounds("app-settings-overlay").is_some(),
        "打开二级对话框不得销毁浮层"
    );

    let close = window.debug_bounds("theme-library-close").unwrap();
    window.simulate_click(close.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("theme-library-dialog").is_none(),
        "二级对话框关闭按钮必须收到点击，不得被浮层遮挡"
    );
    assert!(
        root.read_with(cx, |root, _| root.settings_overlay.is_some()),
        "关闭二级对话框后浮层必须保留"
    );
}

/// 应用内通知必须显示在设置浮层之上并可关闭。
#[gpui::test]
fn settings_overlay_does_not_block_in_app_notices(cx: &mut TestAppContext) {
    use crate::notify::{AlertSeverity, InAppNotice};

    let (root, mut window, _state) = open_root(cx);
    focus_workspace(&root, &mut window);
    open_settings(&mut window);
    root.update(cx, |root, _| {
        root.in_app_notices.push(InAppNotice {
            id: 1,
            text: "测试通知".to_owned(),
            severity: AlertSeverity::Warning,
            source: None,
            action: None,
        });
    });
    draw_frame(&mut window);
    assert!(
        window.debug_bounds("in-app-notice").is_some(),
        "通知必须渲染"
    );
    assert!(
        window.debug_bounds("in-app-notice-dismiss").is_some(),
        "通知关闭按钮必须在浮层之上"
    );
    let dismiss = window.debug_bounds("in-app-notice-dismiss").unwrap();
    window.simulate_click(dismiss.center(), Modifiers::default());
    draw_frame(&mut window);
    assert!(
        root.read_with(cx, |root, _| root.in_app_notices.is_empty()),
        "浮层期间通知关闭按钮必须可点击"
    );
}
