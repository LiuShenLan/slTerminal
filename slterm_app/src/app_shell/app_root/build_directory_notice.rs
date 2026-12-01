//! 构建输出目录项目的启动提示：只识别根与显示名都指向应用目录的项目。

use crate::app_shell::ui_scale as ui;
use std::path::Path;

use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_path::CanonicalPath;
use slterm_workspace::ProjectId;

use super::super::same_directory;
use super::focus_manager::FocusRegistration;
use super::{AppRoot, commands::AppRootError};
use crate::i18n::Message;

/// 应用目录项目的启动提示；只保存待决定的项目身份与模态焦点。
pub(super) struct BuildDirectoryNotice {
    project_id: ProjectId,
    display_name: String,
    focus_handle: FocusHandle,
    registration: FocusRegistration,
}

/// 根与应用目录相同且显示名仍是目录末段时，视为自动创建的构建目录项目。
pub(super) fn looks_like_application_directory_project(
    root: &CanonicalPath,
    display_name: &str,
    executable_dir: &Path,
) -> bool {
    let Some(folder) = root.as_path().file_name() else {
        return false;
    };
    let folder = folder.to_string_lossy();
    display_name.to_lowercase() == folder.to_lowercase()
        && same_directory(root.as_path(), executable_dir)
}

impl AppRoot {
    /// 扫描已恢复项目并打开一次应用目录项目确认；无匹配时不产生副作用。
    pub(crate) fn open_build_directory_notice_at(
        &mut self,
        executable_dir: &Path,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        if self.build_directory_notice.is_some() {
            return Ok(());
        }
        let Some(project) = self
            .snapshot
            .registry()
            .projects()
            .iter()
            .find(|project| {
                looks_like_application_directory_project(
                    project.root(),
                    project.display_name(),
                    executable_dir,
                )
            })
            .cloned()
        else {
            return Ok(());
        };
        let focus_handle = cx.focus_handle();
        let parent = self.focus_manager.workspace_token();
        let registration = self
            .focus_manager
            .register(&focus_handle, parent, None, true)?;
        if let Err(error) =
            self.focus_manager
                .open_modal(parent, parent, registration.token(), window, cx)
        {
            let _ = self.focus_manager.unregister(registration.token());
            return Err(error.into());
        }
        self.build_directory_notice = Some(BuildDirectoryNotice {
            project_id: project.id(),
            display_name: project.display_name().to_owned(),
            focus_handle,
            registration,
        });
        cx.notify();
        Ok(())
    }

    /// 保留项目只关闭提示；不把应用目录项目变成第二份持久事实。
    pub(crate) fn keep_build_directory_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(notice) = self.build_directory_notice.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(notice.registration.token());
        cx.notify();
        close?;
        unregister?;
        Ok(())
    }

    /// 移除项目复用既有项目关闭链；提示先收合，脏文档决定面可正常接管。
    pub(crate) fn remove_build_directory_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), AppRootError> {
        let Some(notice) = self.build_directory_notice.take() else {
            return Ok(());
        };
        let close = self.focus_manager.close_modal(window, cx);
        let unregister = self.focus_manager.unregister(notice.registration.token());
        cx.notify();
        close?;
        unregister?;
        // 应用目录提示中的「移除」已包含二次确认语义。
        self.remove_project_confirmed(notice.project_id, window, cx)
    }

    /// 启动提示面：遮罩拦截背景命中，Escape 等同保留。
    pub(crate) fn render_build_directory_notice(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let notice = self.build_directory_notice.as_ref()?;
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let detail = language.format(
            Message::NavBuildDirectoryDetail,
            &[("name", &notice.display_name)],
        );
        let dialog = div()
            .debug_selector(|| "build-directory-notice".to_owned())
            .track_focus(&notice.focus_handle)
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Err(error) = root.keep_build_directory_project(window, cx)
                {
                    log::warn!("应用目录项目提示取消失败: {error:?}");
                }
            }))
            .w(ui::px(460.0))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .text_sm()
                    .child(language.text(Message::NavBuildDirectoryTitle)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div()
                            .id("build-directory-keep")
                            .debug_selector(|| "build-directory-keep".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::NavBuildDirectoryKeep))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) =
                                        root.keep_build_directory_project(window, cx)
                                    {
                                        log::warn!("应用目录项目提示保留失败: {error:?}");
                                    }
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("build-directory-remove")
                            .debug_selector(|| "build-directory-remove".to_owned())
                            .cursor_pointer()
                            .px_2()
                            .child(language.text(Message::NavBuildDirectoryRemove))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, window, cx| {
                                    if let Err(error) =
                                        root.remove_build_directory_project(window, cx)
                                    {
                                        log::warn!("应用目录项目移除失败: {error:?}");
                                    }
                                }),
                            ),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(cx.theme().background.opacity(0.7))
                .child(
                    div()
                        .absolute()
                        .top(ui::px(120.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(dialog),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slterm_path::CanonicalPath;

    #[test]
    fn application_directory_project_requires_root_and_display_name_match() {
        let temp = tempfile::tempdir().unwrap();
        let release = temp.path().join("target/release");
        let other = temp.path().join("work/project");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let release_root = CanonicalPath::new(release.clone()).unwrap();
        let other_root = CanonicalPath::new(other.clone()).unwrap();

        assert!(looks_like_application_directory_project(
            &release_root,
            "release",
            &release
        ));
        assert!(looks_like_application_directory_project(
            &release_root,
            "Release",
            &release
        ));
        assert!(!looks_like_application_directory_project(
            &release_root,
            "custom",
            &release
        ));
        assert!(!looks_like_application_directory_project(
            &other_root,
            "project",
            &release
        ));
    }
}
