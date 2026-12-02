//! 命令失败反馈：键盘、菜单与指针入口共用同一 typed 通知。

use super::*;
use crate::i18n::Message;

fn failure_text(cx: &TestAppContext, message: Message) -> String {
    cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    })
}

fn clear_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

fn notice_count(root: &Entity<AppRoot>, cx: &TestAppContext, text: &str) -> usize {
    root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .filter(|notice| notice.text == text)
            .count()
    })
}

fn execute_split(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    source: CommandSource,
) -> Result<CommandOutcome, AppRootError> {
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::SplitDown,
                source,
                CommandTarget::Focused,
                Some(CommandParameters::Split {
                    ratio: 0.5,
                    viewport: LogicalSize::new(10.0, 10.0),
                    shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
                }),
                window,
                cx,
            )
        })
    })
}

fn execute_new_terminal(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    source: CommandSource,
) -> Result<CommandOutcome, AppRootError> {
    window.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.execute_command(
                CommandId::NewTerminal,
                source,
                CommandTarget::Focused,
                Some(CommandParameters::NewTerminal {
                    shell: path("C:/Program Files/PowerShell/7/pwsh.exe"),
                    project_root: None,
                    cwd: None,
                }),
                window,
                cx,
            )
        })
    })
}

#[gpui::test]
fn split_failures_from_interactive_sources_share_one_typed_notice(cx: &mut TestAppContext) {
    let (root, mut window, _state) = open_root(cx);
    clear_notices(&root, cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let text = failure_text(cx, Message::TerminalCommandFailureLayout);
    let before = root.read_with(cx, |root, _| root.snapshot().clone());
    let panels_before = root.read_with(cx, |root, cx| root.panel_count(project_id(PROJECT_A), cx));

    for source in [
        CommandSource::Keyboard,
        CommandSource::Menu,
        CommandSource::Pointer,
    ] {
        clear_notices(&root, cx);
        let result = execute_split(&root, &mut window, source);
        assert!(result.is_err(), "{source:?} 拆分必须失败");
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
        assert_eq!(
            notice_count(&root, cx, &text),
            1,
            "{source:?} 入口必须产生同一文案通知"
        );
        root.read_with(cx, |root, cx| {
            assert_eq!(root.snapshot(), &before, "失败不得改变布局或焦点");
            assert_eq!(
                root.panel_count(project_id(PROJECT_A), cx),
                panels_before,
                "失败不得新增面板"
            );
        });
    }

    clear_notices(&root, cx);
    assert!(execute_split(&root, &mut window, CommandSource::Application).is_err());
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    assert_eq!(
        notice_count(&root, cx, &text),
        0,
        "应用内部调用不进入交互提示"
    );
}

#[gpui::test]
fn terminal_launch_failure_notifies_but_success_stays_quiet(cx: &mut TestAppContext) {
    let (root, mut window, state) = open_root(cx);
    clear_notices(&root, cx);
    add_project(&root, &mut window, PROJECT_A, "D:/work/a");
    new_terminal(&root, &mut window, PROJECT_A, GROUP_A, TERMINAL_A);
    let text = failure_text(cx, Message::TerminalCommandFailureTerminal);

    for source in [CommandSource::Keyboard, CommandSource::Menu] {
        clear_notices(&root, cx);
        state.borrow_mut().fail_next = true;
        assert!(
            execute_new_terminal(&root, &mut window, source).is_err(),
            "{source:?} 启动必须失败"
        );
        root.update(cx, |root, cx| root.poll_in_app_notices(cx));
        assert_eq!(
            notice_count(&root, cx, &text),
            1,
            "{source:?} 启动失败必须产生 typed 通知"
        );
    }

    clear_notices(&root, cx);
    assert!(execute_new_terminal(&root, &mut window, CommandSource::Keyboard).is_ok());
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    assert_eq!(notice_count(&root, cx, &text), 0, "成功路径不得提示失败");
}
