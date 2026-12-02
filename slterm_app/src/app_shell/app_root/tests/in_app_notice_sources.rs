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
