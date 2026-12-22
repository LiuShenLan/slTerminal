//! 项目移除测试辅助。

use super::*;

pub(super) fn remove_project(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    project: &str,
) -> Result<CommandOutcome, AppRootError> {
    let result = root_update(window, root, |root, window, cx| {
        root.execute_command(
            CommandId::RemoveProject,
            CommandSource::Application,
            CommandTarget::Project(project_id(project)),
            None,
            window,
            cx,
        )
    });
    if result.is_ok() {
        root_update(window, root, |root, window, cx| {
            root.accept_nav_remove_confirm(window, cx)
        })?;
    }
    result
}
