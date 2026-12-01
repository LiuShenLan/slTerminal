//! 编辑器光标闪烁：聚焦监听、530ms 相位与输入复位。

use std::time::Duration;

use gpui::{Context, Window};

use super::DocumentTextView;

impl DocumentTextView {
    /// 首次渲染注册聚焦/失焦监听；共享焦点替换后重新注册。
    pub(super) fn ensure_cursor_focus_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.cursor_focus_subscriptions.is_empty() {
            return;
        }
        let focus = self.focus.clone();
        let focus_in = cx.on_focus(&focus, window, |view, _window, cx| {
            view.reset_cursor_blink(cx);
        });
        let focus_out = cx.on_focus_out(&focus, window, |view, _event, _window, cx| {
            view.stop_cursor_blink(cx);
        });
        self.cursor_focus_subscriptions = vec![focus_in, focus_out];
    }

    /// 只有可编辑、真实聚焦且窗口活跃时才运行闪烁定时器。
    pub(super) fn sync_cursor_blink(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let should_blink =
            !self.read_only && self.focus.is_focused(window) && window.is_window_active();
        if should_blink && self.cursor_blink_task.is_none() {
            self.reset_cursor_blink(cx);
        } else if !should_blink && (self.cursor_blink_visible || self.cursor_blink_task.is_some()) {
            self.stop_cursor_blink(cx);
        }
    }

    pub(super) fn reset_cursor_blink(&mut self, cx: &mut Context<'_, Self>) {
        self.cursor_blink_visible = true;
        self.cursor_blink_generation = self
            .cursor_blink_generation
            .checked_add(1)
            .expect("光标闪烁代次不得耗尽");
        let generation = self.cursor_blink_generation;
        self.cursor_blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let keep_running = this
                    .update(cx, |view, cx| {
                        if view.cursor_blink_generation != generation {
                            return false;
                        }
                        view.cursor_blink_visible = !view.cursor_blink_visible;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        }));
    }

    fn stop_cursor_blink(&mut self, cx: &mut Context<'_, Self>) {
        self.cursor_blink_visible = false;
        self.cursor_blink_generation = self
            .cursor_blink_generation
            .checked_add(1)
            .expect("光标闪烁代次不得耗尽");
        self.cursor_blink_task = None;
        cx.notify();
    }
}
