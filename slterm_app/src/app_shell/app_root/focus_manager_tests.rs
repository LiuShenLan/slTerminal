use gpui::{IntoElement, Render, TestAppContext, div};

use super::*;

gpui::actions!(focus_manager_test, [FocusToolbar]);

const PROJECT_A: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a";
const PROJECT_B: &str = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b";

struct Dummy;

impl Render for Dummy {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<'_, Self>) -> impl IntoElement {
        div()
    }
}

fn project(text: &str) -> ProjectId {
    text.parse().unwrap()
}

/// 项目激活纯预检只校验目标，不同步或修改实际焦点。
#[gpui::test]
fn focus_project_activation_precheck_validates_without_focus_side_effects(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let panel = cx.focus_handle();
        let other = cx.focus_handle();
        let mut manager = FocusManager::new(&workspace);
        let panel_registration = manager
            .register(
                &panel,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let panel_token = panel_registration.token();
        let other_registration = manager
            .register(
                &other,
                manager.workspace_token(),
                Some(project(PROJECT_B)),
                true,
            )
            .unwrap();
        let other_token = other_registration.token();

        assert_eq!(
            manager.ensure_project_activation_allowed(project(PROJECT_A), panel_token),
            Ok(())
        );
        assert!(window.focused(cx).is_none());
        assert_eq!(
            manager.ensure_project_activation_allowed(project(PROJECT_A), other_token),
            Err(FocusError::ScopeMismatch)
        );
        manager.unregister(other_token).unwrap();
        assert_eq!(
            manager.ensure_project_activation_allowed(project(PROJECT_B), other_token),
            Err(FocusError::UnknownToken)
        );

        manager
            .activate_project(project(PROJECT_A), panel_token, window, cx)
            .unwrap();
        let modal = cx.focus_handle();
        let modal_registration = manager
            .register(&modal, manager.workspace_token(), None, true)
            .unwrap();
        manager
            .open_modal(
                panel_token,
                panel_token,
                modal_registration.token(),
                window,
                cx,
            )
            .unwrap();
        let focused_before = window.focused(cx);
        assert_eq!(
            manager.ensure_project_activation_allowed(project(PROJECT_A), panel_token),
            Err(FocusError::ModalActive)
        );
        assert_eq!(window.focused(cx), focused_before);
    });
}

/// 模态子树内可以移动焦点，模态外项目节点仍被拒绝。
#[gpui::test]
fn focus_modal_allows_descendants_and_blocks_outside(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let panel = cx.focus_handle();
        let modal = cx.focus_handle();
        let safe_action = cx.focus_handle();
        let mut manager = FocusManager::new(&workspace);
        let panel_registration = manager
            .register(
                &panel,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let panel_token = panel_registration.token();
        let modal_registration = manager
            .register(&modal, manager.workspace_token(), None, true)
            .unwrap();
        let modal_token = modal_registration.token();
        let safe_action_registration = manager
            .register(&safe_action, modal_token, None, true)
            .unwrap();
        let safe_action_token = safe_action_registration.token();
        manager
            .activate_project(project(PROJECT_A), panel_token, window, cx)
            .unwrap();
        manager
            .open_modal(panel_token, panel_token, modal_token, window, cx)
            .unwrap();

        assert_eq!(manager.request_focus(safe_action_token, window, cx), Ok(()));
        assert!(safe_action.is_focused(window));
        assert_eq!(
            manager.request_focus(panel_token, window, cx),
            Err(FocusError::ModalActive)
        );
        assert!(safe_action.is_focused(window));
        assert_eq!(manager.close_modal(window, cx).unwrap(), panel_token);
        assert!(panel.is_focused(window));
    });
}

/// 实例代次只增不减；注销后旧 token 不得寻址新实例，耗尽时禁止回绕。
#[gpui::test]
fn focus_token_generation_never_reuses_or_wraps(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let first = cx.focus_handle();
        let second = cx.focus_handle();
        let mut manager = FocusManager::new(&workspace);
        let first_registration = manager
            .register(
                &first,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let first_token = first_registration.token();
        manager.unregister(first_token).unwrap();
        let second_registration = manager
            .register(
                &second,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let second_token = second_registration.token();
        assert!(second_token.generation > first_token.generation);
        manager
            .activate_project(project(PROJECT_A), second_token, window, cx)
            .unwrap();

        assert_eq!(
            manager.request_focus(first_token, window, cx),
            Err(FocusError::UnknownToken)
        );
        assert!(second.is_focused(window));
        manager.next_generation = u64::MAX;
        let third = cx.focus_handle();
        assert_eq!(
            manager
                .register(
                    &third,
                    manager.workspace_token(),
                    Some(project(PROJECT_A)),
                    true,
                )
                .unwrap_err(),
            FocusError::GenerationExhausted
        );
        assert!(second.is_focused(window));
    });
}
