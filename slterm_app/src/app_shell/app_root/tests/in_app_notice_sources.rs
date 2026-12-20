//! 应用内通知来源与任务栏错误态的联动。

use super::*;
use crate::notify::{AlertSeverity, InAppNotice};
use crate::taskbar::{ProcessErrorSource, TaskProgress, TaskbarSignal};

/// 关闭带来源的通知只清除该来源，其他错误来源仍保留。
#[gpui::test]
fn dismissing_a_notice_clears_only_its_process_error_source(cx: &mut TestAppContext) {
    let (root, _window, _state) = open_root(cx);
    crate::notify::reset_windows_integration_for_test();
    crate::notify::apply_taskbar_signal(
        TaskbarSignal::ProcessErrorRaised(ProcessErrorSource::CloseFailure),
        None,
    );
    crate::notify::apply_taskbar_signal(
        TaskbarSignal::ProcessErrorRaised(ProcessErrorSource::HookUninstall),
        None,
    );
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::Error(None)
    );
    root.update(cx, |root, _| {
        root.in_app_notices.push(InAppNotice {
            id: 1,
            text: "关闭失败".to_owned(),
            severity: AlertSeverity::Error,
            source: Some(ProcessErrorSource::CloseFailure),
            action: None,
        });
        root.in_app_notices.push(InAppNotice {
            id: 2,
            text: "卸载待完成".to_owned(),
            severity: AlertSeverity::Error,
            source: Some(ProcessErrorSource::HookUninstall),
            action: None,
        });
    });

    root.update(cx, |root, cx| root.dismiss_in_app_notice(1, cx));
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::Error(None),
        "其他来源仍存在时不得清除错误态"
    );
    root.update(cx, |root, cx| root.dismiss_in_app_notice(2, cx));
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::None,
        "最后一个来源关闭后错误态必须清除"
    );
}

/// 通知超过旧上限不得静默淘汰；同文不同来源分别保留并各自清除任务栏来源。
#[gpui::test]
fn notices_are_retained_until_explicit_dismiss_and_deduplicate_by_source(cx: &mut TestAppContext) {
    let (root, _window, _state) = open_root(cx);
    crate::notify::reset_in_app_notices_for_test();
    crate::notify::reset_windows_integration_for_test();
    cx.update(|cx| {
        for source in [
            ProcessErrorSource::CloseFailure,
            ProcessErrorSource::HookUninstall,
        ] {
            crate::notify::deliver_process_alert(
                &crate::notify::Notification::TypedProcessAlert {
                    text: "same-source-text".to_owned(),
                    severity: AlertSeverity::Error,
                    source,
                },
                cx,
            );
        }
        for index in 0..8 {
            crate::notify::deliver_process_alert(
                &crate::notify::Notification::ProcessAlert {
                    text: format!("extra-warning-{index}"),
                    severity: AlertSeverity::Warning,
                },
                cx,
            );
        }
    });
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
    let ids = root.read_with(cx, |root, _| {
        assert_eq!(root.in_app_notices.len(), 10, "任何通知不得被静默淘汰");
        assert_eq!(
            root.in_app_notices
                .iter()
                .filter(|notice| notice.text == "same-source-text")
                .count(),
            2,
            "同文不同来源必须分别保留"
        );
        [
            ProcessErrorSource::CloseFailure,
            ProcessErrorSource::HookUninstall,
        ]
        .map(|source| {
            root.in_app_notices
                .iter()
                .find(|notice| notice.source == Some(source))
                .map(|notice| notice.id)
                .expect("每个来源的错误通知必须保留")
        })
    });
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::Error(None)
    );
    root.update(cx, |root, cx| root.dismiss_in_app_notice(ids[0], cx));
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::Error(None),
        "关闭一个来源后另一来源错误仍在"
    );
    root.update(cx, |root, cx| root.dismiss_in_app_notice(ids[1], cx));
    assert_eq!(
        crate::notify::taskbar_progress_for_test(),
        TaskProgress::None,
        "关闭最后一个来源错误后任务栏清除"
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.in_app_notices.len(), 8, "其他通知仍等待用户显式关闭");
    });
}
