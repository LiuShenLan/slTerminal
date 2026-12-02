//! Hook 应用失败类别的展示映射；封闭类别到 typed 文案的唯一投影点。

use crate::i18n::Message;

pub(super) fn hook_failure_message(
    failure: crate::ai_hook::integrations::HookApplyFailure,
) -> Message {
    use crate::ai_hook::integrations::HookApplyFailure;
    match failure {
        HookApplyFailure::PermissionDenied => Message::SettingsAgentsHookFailurePermission,
        HookApplyFailure::LockBusy => Message::SettingsAgentsHookFailureLock,
        HookApplyFailure::ConfigCorrupt => Message::SettingsAgentsHookFailureConfig,
        HookApplyFailure::ConfigDirUnavailable => Message::SettingsAgentsHookFailureDir,
        HookApplyFailure::VerificationFailed => Message::SettingsAgentsHookFailureVerify,
        HookApplyFailure::Other => Message::SettingsAgentsHookFailureOther,
    }
}
