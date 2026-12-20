//! 命令完成通知：失败必报、短成功静默、长成功清除任务栏错误。

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::gpui_terminal::view::{CommandCompletion, TerminalViewEvent};
use crate::platform::windows_integration::FakeWindowsIntegration;
use crate::taskbar::TaskProgress;

fn emit_completion(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    panel: PanelId,
    exit_code: Option<i32>,
    duration: Duration,
    program: &str,
) {
    let completion = CommandCompletion {
        exit_code,
        duration,
        program: Some(program.to_owned()),
    };
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.on_terminal_event(
                panel,
                &TerminalViewEvent::CommandFinished(completion.clone()),
                window,
                cx,
            );
        });
    });
}

/// 命令完成事件进入唯一通知漏斗：非零退出点亮错误，短成功零投递。
#[gpui::test]
fn command_failures_notify_and_short_successes_stay_silent(cx: &mut TestAppContext) {
    crate::notify::reset_windows_integration_for_test();
    let windows = Arc::new(FakeWindowsIntegration::default());
    crate::notify::install_windows_integration(windows.clone());
    let (root, mut window, _) = open_root(cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    let panel = new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);

    emit_completion(
        &root,
        &mut window,
        panel,
        Some(0),
        Duration::from_millis(50),
        "cargo",
    );
    assert!(
        windows.take_taskbar_progress().is_empty(),
        "短成功命令不得投递任何任务栏信号"
    );

    emit_completion(
        &root,
        &mut window,
        panel,
        Some(1),
        Duration::from_millis(50),
        "cargo",
    );
    assert_eq!(
        windows.take_taskbar_progress(),
        vec![TaskProgress::Error(None)],
        "非零退出即使是短命令也必须报错"
    );

    emit_completion(
        &root,
        &mut window,
        panel,
        Some(0),
        Duration::from_secs(60),
        "cargo",
    );
    assert_eq!(
        windows.take_taskbar_progress(),
        vec![TaskProgress::None],
        "长成功命令必须清除错误态"
    );

    crate::notify::reset_windows_integration_for_test();
}
