//! Commit 视图测试辅助。

use super::*;

pub(super) fn open_commit(
    root: &Entity<AppRoot>,
    window: &mut VisualTestContext,
    cx: &TestAppContext,
) -> Entity<super::super::side_view::SideView> {
    window.simulate_keystrokes("ctrl-shift-g");
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
    root.read_with(cx, |root, _| {
        root.side_views
            .instance(SideViewId::Commit)
            .expect("Commit 必须已打开")
            .clone()
    })
}

pub(super) fn click_commit_confirmation(window: &mut VisualTestContext, selector: &'static str) {
    draw_frame(window);
    let bounds = window
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("确认面按钮必须渲染: {selector}"));
    window.simulate_click(bounds.center(), Modifiers::default());
    window.run_until_parked();
    draw_frame(window);
    window.run_until_parked();
}

pub(super) struct FakeRecycleBin {
    pub(super) dir: std::path::PathBuf,
    pub(super) fail: bool,
}

impl crate::app_shell::file_operation_service::RecycleBin for FakeRecycleBin {
    fn send_to_recycle_bin(&self, path: &std::path::Path) -> std::io::Result<()> {
        if self.fail {
            return Err(std::io::Error::other("回收站不可用"));
        }
        std::fs::create_dir_all(&self.dir)?;
        let name = path.file_name().unwrap();
        std::fs::rename(path, self.dir.join(name))
    }
}

pub(super) fn delete_repository(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let repository = temp_project_dir(temp, "repo");
    super::gitshow::git(&repository, &["init", "--quiet"]);
    super::gitshow::git(&repository, &["config", "core.autocrlf", "false"]);
    super::gitshow::git(&repository, &["config", "user.name", "slTerminal Test"]);
    super::gitshow::git(
        &repository,
        &["config", "user.email", "slterm-test@example.invalid"],
    );
    std::fs::write(repository.join("base.txt"), "base\n").unwrap();
    super::gitshow::git(&repository, &["add", "--", "base.txt"]);
    super::gitshow::git(&repository, &["commit", "--quiet", "-m", "base"]);
    repository
}

pub(super) fn clear_commit_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    crate::notify::reset_in_app_notices_for_test();
    root.update(cx, |root, cx| {
        root.in_app_notices.clear();
        cx.notify();
    });
}

pub(super) fn poll_commit_notices(root: &Entity<AppRoot>, cx: &mut TestAppContext) {
    root.update(cx, |root, cx| root.poll_in_app_notices(cx));
}

pub(super) fn has_commit_notice(
    root: &Entity<AppRoot>,
    cx: &TestAppContext,
    message: crate::i18n::Message,
) -> bool {
    let expected = cx.update(|cx| {
        cx.global::<crate::app_shell::config::Settings>()
            .language
            .text(message)
            .to_owned()
    });
    root.read_with(cx, |root, _| {
        root.in_app_notices
            .iter()
            .any(|notice| notice.text == expected)
    })
}
