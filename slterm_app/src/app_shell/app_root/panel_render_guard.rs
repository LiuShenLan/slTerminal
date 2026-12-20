//! 面板错误边界：隔离单个面板渲染 panic，保留其余壳与窗口事件循环。

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use gpui::{
    AnyElement, AnyView, App, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, View, Window, div,
};
use gpui_component::ActiveTheme as _;

use crate::app_shell::config::Settings;
use crate::i18n::{Message, UiLanguage};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PanelRenderState {
    Ok,
    Failed,
    #[cfg(all(test, feature = "gpui-test-support"))]
    PanicRequested,
}

/// 单个 PanelHost 的渲染故障状态；一旦 panic 永久保持失败态，直到面板内容被替换。
#[derive(Clone)]
pub(crate) struct PanelRenderGuard {
    state: Rc<Cell<PanelRenderState>>,
}

impl PanelRenderGuard {
    pub(crate) fn new() -> Self {
        Self {
            state: Rc::new(Cell::new(PanelRenderState::Ok)),
        }
    }

    pub(crate) fn reset(&self) {
        self.state.set(PanelRenderState::Ok);
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.state.get() == PanelRenderState::Failed
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn request_panic_for_test(&self) {
        self.state.set(PanelRenderState::PanicRequested);
    }

    fn should_inject_panic(&self) -> bool {
        match self.state.get() {
            #[cfg(all(test, feature = "gpui-test-support"))]
            PanelRenderState::PanicRequested => {
                self.state.set(PanelRenderState::Failed);
                true
            }
            _ => false,
        }
    }

    fn mark_failed(&self) {
        self.state.set(PanelRenderState::Failed);
    }
}

/// 以原实体的 `EntityId` 保持 GPUI 响应式边界，在 render 入口捕获 panic。
pub(crate) struct GuardedPanelView {
    inner: AnyView,
    guard: PanelRenderGuard,
}

impl GuardedPanelView {
    pub(crate) fn new(inner: AnyView, guard: PanelRenderGuard) -> Self {
        Self { inner, guard }
    }
}

impl View for GuardedPanelView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.inner.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.guard.is_failed() {
            return panel_render_failed(cx);
        }
        let inner = self.inner;
        let guard = self.guard.clone();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            if guard.should_inject_panic() {
                panic!("injected panel render failure");
            }
            inner.render(window, cx).into_any_element()
        }));
        match outcome {
            Ok(element) => element,
            Err(_) => {
                guard.mark_failed();
                log::error!("面板渲染发生 panic，已隔离为错误占位");
                panel_render_failed(cx)
            }
        }
    }
}

fn panel_render_failed(cx: &App) -> AnyElement {
    let language = cx
        .try_global::<Settings>()
        .map(|settings| settings.language)
        .unwrap_or(UiLanguage::EnUs);
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().background)
        .text_color(cx.theme().danger)
        .debug_selector(|| "panel-render-failed".to_owned())
        .child(language.text(Message::PanelRenderFailed))
        .into_any_element()
}

/// AppRoot 侧面板事件／动作回调的错误边界：捕获 panic 并返回 None，只记录脱敏诊断。
pub(crate) fn guard_panel_callback<R>(
    context: &'static str,
    callback: impl FnOnce() -> R,
) -> Option<R> {
    match catch_unwind(AssertUnwindSafe(callback)) {
        Ok(value) => Some(value),
        Err(_) => {
            log::error!("{context}: 面板回调发生 panic，已隔离");
            None
        }
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests {
    use super::guard_panel_callback;

    #[test]
    fn guard_panel_callback_catches_panic_and_returns_value() {
        assert_eq!(guard_panel_callback("test", || 7_u32), Some(7));
        assert_eq!(
            guard_panel_callback::<()>("test", || panic!("injected callback panic")),
            None
        );
    }
}
