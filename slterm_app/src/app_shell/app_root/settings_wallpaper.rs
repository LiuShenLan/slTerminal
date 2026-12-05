//! 外观页壁纸选择、清除与预览。
//!
//! 文件选择与解码只在后台执行；预览回执按路径代次丢弃，迟到结果不得
//! 覆盖新选择。持久化仍走唯一设置字段入口，不新增第二份配置。

use std::path::PathBuf;

use crate::app_shell::ui_scale as ui;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    Window, div,
};
use gpui_component::ActiveTheme as _;
use slterm_settings::json::Value;

use super::AppRoot;
use super::settings_overlay::SettingsView;
use super::task_service::{CancellationToken, TaskId};
use crate::app_shell::wallpaper::{self, WallpaperPreview, WallpaperPreviewError};
use crate::i18n::Message;

/// 预览视图状态；路径变化推进代次，迟到回执直接丢弃。
#[derive(Default)]
pub(super) struct WallpaperPreviewState {
    path: Option<PathBuf>,
    generation: u64,
    loading: bool,
    preview: Option<WallpaperPreview>,
    error: Option<WallpaperPreviewError>,
    /// 保活在途预览任务；替换或清除即取消。
    _task: Option<gpui::Task<()>>,
}

impl SettingsView {
    /// 运行值路径变化时重载预览；同一路径不重复解码。
    pub(super) fn sync_wallpaper_preview(&mut self, cx: &mut Context<'_, Self>) {
        let desired = cx
            .try_global::<crate::app_shell::config::Settings>()
            .and_then(|settings| settings.background_image.clone());
        if self.wallpaper_preview.path == desired {
            return;
        }
        self.wallpaper_preview.generation = self.wallpaper_preview.generation.wrapping_add(1);
        let generation = self.wallpaper_preview.generation;
        self.wallpaper_preview.path = desired.clone();
        self.wallpaper_preview.preview = None;
        self.wallpaper_preview.error = None;
        self.wallpaper_preview.loading = desired.is_some();
        self.wallpaper_preview._task = None;
        let Some(path) = desired else {
            return;
        };
        let load = wallpaper::load_preview_async(path, cx);
        let task = cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |view, cx| {
                if view.wallpaper_preview.generation != generation {
                    return;
                }
                view.wallpaper_preview.loading = false;
                match result {
                    Ok(preview) => view.wallpaper_preview.preview = Some(preview),
                    Err(error) => view.wallpaper_preview.error = Some(error),
                }
                cx.notify();
            });
        });
        self.wallpaper_preview._task = Some(task);
    }

    /// 清除 = 写入空路径；运行值归一为「无壁纸」。
    pub(super) fn clear_wallpaper(&mut self, cx: &mut Context<'_, Self>) {
        self.commit_field("background_image", Value::String(String::new()), cx);
    }

    /// 预览面：加载中占位、失败封闭文案、成功按 fit/alignment/透明度绘制。
    pub(super) fn render_wallpaper_preview(&self, cx: &Context<'_, Self>) -> AnyElement {
        let language = cx.global::<crate::app_shell::config::Settings>().language;
        let settings = cx.global::<crate::app_shell::config::Settings>();
        let width = ui::px(240.0);
        let height = ui::px(135.0);
        let content: AnyElement = if self.wallpaper_preview.loading {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(language.text(Message::SettingsAppearanceWallpaperPreviewLoading))
                .into_any_element()
        } else if let Some(error) = self.wallpaper_preview.error {
            div()
                .text_xs()
                .text_color(cx.theme().danger)
                .debug_selector(|| "settings-wallpaper-preview-error".to_owned())
                .child(language.text(wallpaper::preview_error_message(error)))
                .into_any_element()
        } else if let Some(preview) = &self.wallpaper_preview.preview {
            let (x, y, rect_w, rect_h) = wallpaper::preview_rect(
                f32::from(width),
                f32::from(height),
                preview.width,
                preview.height,
                settings.background_image_fit.as_deref(),
                settings.background_image_alignment.as_deref(),
            );
            div()
                .relative()
                .w(width)
                .h(height)
                .overflow_hidden()
                .opacity(settings.background_image_opacity.clamp(0.0, 1.0))
                .child(
                    gpui::img(preview.image.clone())
                        .absolute()
                        .left(ui::px(x))
                        .top(ui::px(y))
                        .w(ui::px(rect_w))
                        .h(ui::px(rect_h)),
                )
                .into_any_element()
        } else {
            div()
                .w(width)
                .h(height)
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .debug_selector(|| "settings-wallpaper-preview-empty".to_owned())
                .child(language.text(Message::SettingsAppearanceWallpaperPreviewEmpty))
                .into_any_element()
        };
        div()
            .debug_selector(|| "settings-wallpaper-preview".to_owned())
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(language.text(Message::SettingsAppearanceWallpaperPreview)),
            )
            .child(
                div()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(content),
            )
            .into_any_element()
    }
}

impl AppRoot {
    /// 原生文件选择：阻塞对话框只在后台执行体打开，回前台经统一字段入口写入。
    pub(super) fn pick_wallpaper_image(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        let task = TaskId::WallpaperPick;
        if self.tasks.is_registered(task) {
            return;
        }
        let windows = self.windows.clone();
        let owner = crate::windowing::focus::window_hwnd(cx);
        let start = cx
            .try_global::<crate::app_shell::config::Settings>()
            .and_then(|settings| settings.background_image.clone())
            .and_then(|path| {
                std::path::Path::new(&path)
                    .parent()
                    .map(std::path::Path::to_path_buf)
            });
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        let registration = self
            .tasks
            .register_with(task, CancellationToken::new(), move || {
                let picked =
                    executor.spawn(async move { windows.pick_open_file(owner, start.as_deref()) });
                cx.spawn(async move |this, cx| {
                    let picked = picked.await;
                    let _ = window_handle.update(cx, |_, _, cx| {
                        let _ = this.update(cx, |root, cx| {
                            root.tasks.complete(task);
                            root.finish_wallpaper_pick(picked, cx);
                        });
                    });
                })
            });
        if registration.is_err() {
            log::debug!("壁纸选择任务未登记");
        }
    }

    fn finish_wallpaper_pick(
        &mut self,
        picked: std::io::Result<Option<PathBuf>>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.ensure_not_closing().is_err() {
            return;
        }
        match picked {
            Ok(Some(path)) => {
                let value = Value::String(path.to_string_lossy().into_owned());
                self.apply_settings_field("background_image", value, cx);
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("壁纸文件选择失败: {error}");
                super::events::notify_wallpaper_pick_failed(cx);
            }
        }
    }
}
